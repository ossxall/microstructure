use aggregator::bar_store::BarStore;
use anyhow::Result;
use pulsar::{Pulsar, TokioExecutor};
use questdb::QuestDb;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, RwLock},
};

#[derive(Clone)]
pub struct AppState {
    pub questdb: Arc<QuestDb>,
    pub pulsar: Arc<Pulsar<TokioExecutor>>,
    pub pulsar_namespace: String,
    pub bar_store_base: PathBuf,
    pub bar_store_segment_bytes: u64,
    pub bar_stores: Arc<RwLock<BTreeMap<(String, String, String), Arc<BarStore>>>>,
    pub legacy_bar_stores: Arc<BTreeMap<String, Arc<BarStore>>>,
}

impl AppState {
    pub fn new(
        questdb: Arc<QuestDb>,
        pulsar: Arc<Pulsar<TokioExecutor>>,
        pulsar_namespace: String,
        bar_store_base: PathBuf,
        bar_store_segment_bytes: u64,
        legacy_bar_stores: BTreeMap<String, Arc<BarStore>>,
    ) -> Self {
        Self {
            questdb,
            pulsar,
            pulsar_namespace,
            bar_store_base,
            bar_store_segment_bytes,
            bar_stores: Arc::new(RwLock::new(BTreeMap::new())),
            legacy_bar_stores: Arc::new(legacy_bar_stores),
        }
    }

    pub fn bar_stores_for_series(
        &self,
        timeframe: &str,
        source: &str,
        symbol: &str,
    ) -> Result<Vec<Arc<BarStore>>> {
        let key = (
            timeframe.to_string(),
            source.to_string(),
            symbol.to_string(),
        );
        if let Some(store) = self
            .bar_stores
            .read()
            .map_err(|_| anyhow::anyhow!("Bar store cache lock is poisoned"))?
            .get(&key)
            .cloned()
        {
            return Ok(self.stores_with_legacy(timeframe, store));
        }

        let directory = aggregator::bar_store::series_store_path(
            &self.bar_store_base,
            timeframe,
            source,
            symbol,
        )?;
        let store = Arc::new(BarStore::open_read_only(
            directory,
            self.bar_store_segment_bytes,
        )?);
        let mut stores = self
            .bar_stores
            .write()
            .map_err(|_| anyhow::anyhow!("Bar store cache lock is poisoned"))?;
        let store = Arc::clone(stores.entry(key).or_insert_with(|| Arc::clone(&store)));
        Ok(self.stores_with_legacy(timeframe, store))
    }

    fn stores_with_legacy(&self, timeframe: &str, store: Arc<BarStore>) -> Vec<Arc<BarStore>> {
        let mut stores = Vec::with_capacity(2);
        if let Some(legacy) = self
            .legacy_bar_stores
            .get(timeframe)
            .filter(|legacy| legacy.len() > 0)
        {
            stores.push(Arc::clone(legacy));
        }
        stores.push(store);
        stores
    }
}
