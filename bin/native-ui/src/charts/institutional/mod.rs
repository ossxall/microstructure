mod audio;
mod indicators;
mod render;

use std::sync::Arc;

use crate::{
    charts::ChartIndicatorData,
    market::{BarFields, ChartDataRequest, ChartSnapshot},
};

pub(crate) use audio::InstitutionalAudioController;
pub(super) use render::show;

pub(super) const TITLE: &str = "TRADES INSTITUCIONALES · LIVE";
pub(super) const MENU_LABEL: &str = "Trades institucionales";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggressorSide {
    Buy,
    Sell,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InstitutionalTrade {
    /// Stable identity used to prevent replaying a sound on Bar revisions.
    pub id: String,
    pub timestamp_ms: u64,
    pub price: f64,
    pub quantity: f64,
    pub notional: f64,
    pub side: AggressorSide,
}

#[derive(Clone, Debug, Default)]
pub struct InstitutionalTradesData {
    pub trades: Arc<[InstitutionalTrade]>,
}

pub(super) fn data_request(history_limit: u64) -> ChartDataRequest {
    ChartDataRequest {
        history_limit: history_limit.max(1),
        live: true,
        fields: BarFields {
            raw_ticks: true,
            ..Default::default()
        },
    }
}

pub(super) fn calculate_indicators(snapshot: &ChartSnapshot) -> ChartIndicatorData {
    ChartIndicatorData::InstitutionalTrades(indicators::calculate(snapshot))
}
