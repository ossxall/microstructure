// BLACKER - microstructure
// Copyright (C) 2026 Juan José Caballero Rey
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation version 3 of the License.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program. If not, see <https://www.gnu.org/licenses/>.

use aggregator::bar_store::{series_store_path, timeframe_store_path};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const MIN_QUESTDB_MAX_BUF_SIZE_BYTES: usize = 32 * 1024 * 1024;
const MIN_QUESTDB_SF_MAX_SEGMENT_BYTES: u64 = 32 * 1024 * 1024;
const DEFAULT_QUESTDB_MAX_BUF_SIZE_BYTES: usize = 128 * 1024 * 1024;
const DEFAULT_QUESTDB_SF_MAX_SEGMENT_BYTES: u64 = 128 * 1024 * 1024;
const DEFAULT_BAR_STORE_SEGMENT_BYTES: u64 = 256 * 1024 * 1024;
const DEFAULT_LIVE_POLL_INTERVAL_MS: u64 = 1_000;

#[derive(Debug, Clone)]
pub struct Config {
    pub pulsar_url: String,
    pub pulsar_namespace: String,
    pub source: String,
    pub symbol: String,
    pub timeframe: String,
    pub timeframe_ms: u64,
    pub questdb_connect: String,
    pub questdb_sf_dir: PathBuf,
    pub questdb_max_buf_size_bytes: usize,
    pub questdb_sf_max_segment_bytes: u64,
    pub bar_store_dir: PathBuf,
    pub legacy_bar_store_dir: PathBuf,
    pub bar_store_segment_bytes: u64,
    pub id_registry_path: PathBuf,
    pub poll_interval_seconds: u64,
    pub live_poll_interval_ms: u64,
    pub allowed_lateness_seconds: u64,
    pub reprocess_minutes: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    #[serde(default = "default_pulsar_url")]
    pulsar_url: String,
    #[serde(default = "default_pulsar_namespace")]
    pulsar_namespace: String,
    source: String,
    symbol: String,
    #[serde(default = "default_timeframe")]
    timeframe: String,
    #[serde(default = "default_questdb_connect")]
    questdb_connect: String,
    #[serde(default = "default_questdb_sf_dir")]
    questdb_sf_dir: String,
    #[serde(default = "default_questdb_max_buf_size_bytes")]
    questdb_max_buf_size_bytes: usize,
    #[serde(default = "default_questdb_sf_max_segment_bytes")]
    questdb_sf_max_segment_bytes: u64,
    #[serde(default = "default_bar_store_dir")]
    bar_store_dir: String,
    #[serde(default = "default_bar_store_segment_bytes")]
    bar_store_segment_bytes: u64,
    #[serde(default = "default_id_registry_path")]
    id_registry_path: String,
    #[serde(default = "default_poll_interval_seconds")]
    poll_interval_seconds: u64,
    #[serde(default = "default_live_poll_interval_ms")]
    live_poll_interval_ms: u64,
    #[serde(default = "default_allowed_lateness_seconds")]
    allowed_lateness_seconds: u64,
    #[serde(default = "default_reprocess_minutes")]
    reprocess_minutes: u64,
}

impl Config {
    pub fn from_file() -> Result<Self> {
        let config_path = match env::var_os("AGGREGATOR_CONFIG_PATH") {
            Some(path) if path.is_empty() => bail!("AGGREGATOR_CONFIG_PATH cannot be empty"),
            Some(path) => PathBuf::from(path),
            None => Path::new(env!("CARGO_MANIFEST_DIR")).join("config.dev.yaml"),
        };
        Self::from_path(&config_path)
    }

    fn from_path(config_path: &Path) -> Result<Self> {
        let contents = fs::read_to_string(config_path)
            .with_context(|| format!("Failed to read {}", config_path.display()))?;
        let file: FileConfig = serde_yaml_ng::from_str(&contents)
            .with_context(|| format!("Invalid {}", config_path.display()))?;
        Self::from_config(file).with_context(|| format!("Invalid {}", config_path.display()))
    }

    fn from_config(file: FileConfig) -> Result<Self> {
        let timeframe = file.timeframe.trim().to_string();
        let timeframe_ms = timeframe_duration_ms(&timeframe).ok_or_else(|| {
            anyhow!(
                "timeframe={} is not supported; use one of 1m, 5m, 15m, 30m, 1h, 4h, or 1d",
                timeframe
            )
        })?;
        let source = file.source.trim().to_string();
        let symbol = file.symbol.trim().to_string();
        let bar_store_base = resolve_path(&file.bar_store_dir);
        let registry_base = resolve_path(&file.id_registry_path);
        let questdb_sf_dir = series_store_path(
            &resolve_path(&file.questdb_sf_dir),
            &timeframe,
            &source,
            &symbol,
        )?;
        let bar_store_dir = series_store_path(&bar_store_base, &timeframe, &source, &symbol)?;
        let legacy_bar_store_dir = timeframe_store_path(&bar_store_base, &timeframe);
        let id_registry_path = registry_path(registry_base, &timeframe);
        let config = Self {
            pulsar_url: file.pulsar_url.trim().to_string(),
            pulsar_namespace: file.pulsar_namespace.trim().to_string(),
            source,
            symbol,
            timeframe,
            timeframe_ms,
            questdb_connect: file.questdb_connect.trim().to_string(),
            questdb_sf_dir,
            questdb_max_buf_size_bytes: file.questdb_max_buf_size_bytes,
            questdb_sf_max_segment_bytes: file.questdb_sf_max_segment_bytes,
            bar_store_dir,
            legacy_bar_store_dir,
            bar_store_segment_bytes: file.bar_store_segment_bytes,
            id_registry_path,
            poll_interval_seconds: file.poll_interval_seconds,
            live_poll_interval_ms: file.live_poll_interval_ms,
            allowed_lateness_seconds: file.allowed_lateness_seconds,
            reprocess_minutes: file.reprocess_minutes,
        };

        if config.pulsar_url.trim().is_empty() {
            bail!("pulsar_url cannot be empty");
        }
        if config.pulsar_namespace.trim().is_empty() {
            bail!("pulsar_namespace cannot be empty");
        }
        if !is_topic_segment(&config.source) {
            bail!("source must be a non-empty topic segment");
        }
        if !is_topic_segment(&config.symbol) {
            bail!("symbol must be a non-empty topic segment");
        }
        if config.poll_interval_seconds == 0 {
            bail!("poll_interval_seconds must be greater than zero");
        }
        if config.live_poll_interval_ms == 0 {
            bail!("live_poll_interval_ms must be greater than zero");
        }
        if config.reprocess_minutes == 0 {
            bail!("reprocess_minutes must be greater than zero");
        }
        if config.questdb_sf_dir.as_os_str().is_empty()
            || config.questdb_sf_dir.to_string_lossy().contains(';')
        {
            bail!("questdb_sf_dir must be a non-empty path without semicolons");
        }
        if config.questdb_max_buf_size_bytes < MIN_QUESTDB_MAX_BUF_SIZE_BYTES {
            bail!("questdb_max_buf_size_bytes must be at least 33554432 (32 MiB)");
        }
        if config.questdb_sf_max_segment_bytes < MIN_QUESTDB_SF_MAX_SEGMENT_BYTES {
            bail!("questdb_sf_max_segment_bytes must be at least 33554432 (32 MiB)");
        }
        ensure!(
            u64::try_from(config.questdb_max_buf_size_bytes)?
                >= config.questdb_sf_max_segment_bytes,
            "questdb_max_buf_size_bytes must be greater than or equal to \
             questdb_sf_max_segment_bytes"
        );
        if config.id_registry_path.as_os_str().is_empty() {
            bail!("id_registry_path cannot be empty");
        }
        if config.bar_store_dir.as_os_str().is_empty() {
            bail!("bar_store_dir cannot be empty");
        }
        if config.bar_store_segment_bytes == 0 {
            bail!("bar_store_segment_bytes must be greater than zero");
        }
        if config.id_registry_path.to_string_lossy().contains(';') {
            bail!("id_registry_path cannot contain semicolons");
        }

        let questdb_connect = config.questdb_connect.trim();
        if !(questdb_connect.starts_with("ws::") || questdb_connect.starts_with("wss::"))
            || questdb_connect.contains('\n')
        {
            bail!("questdb_connect must be a QuestDB ws:: or wss:: connection string");
        }
        for (name, _) in questdb_connect
            .split(';')
            .filter_map(|part| part.split_once('='))
        {
            let option_name = name.trim().rsplit("::").next().unwrap_or(name.trim());
            if matches!(
                option_name.to_ascii_lowercase().as_str(),
                "sf_dir"
                    | "sf_durability"
                    | "sf_max_segment_bytes"
                    | "request_durable_ack"
                    | "sender_pool_min"
                    | "sender_pool_max"
                    | "max_buf_size"
            ) {
                bail!("questdb_connect cannot override aggregator-managed option {option_name}");
            }
        }

        Ok(config)
    }
}

fn default_pulsar_url() -> String {
    "pulsar://localhost:6650".to_string()
}

fn default_pulsar_namespace() -> String {
    "persistent://public/default".to_string()
}

fn default_timeframe() -> String {
    "1m".to_string()
}

fn default_questdb_connect() -> String {
    "ws::addr=localhost:9000".to_string()
}

fn default_questdb_sf_dir() -> String {
    "./data/questdb-sf".to_string()
}

fn default_questdb_max_buf_size_bytes() -> usize {
    DEFAULT_QUESTDB_MAX_BUF_SIZE_BYTES
}

fn default_questdb_sf_max_segment_bytes() -> u64 {
    DEFAULT_QUESTDB_SF_MAX_SEGMENT_BYTES
}

fn default_bar_store_dir() -> String {
    "./data/bars".to_string()
}

fn default_bar_store_segment_bytes() -> u64 {
    DEFAULT_BAR_STORE_SEGMENT_BYTES
}

fn default_id_registry_path() -> String {
    "./data/ids.json".to_string()
}

fn default_poll_interval_seconds() -> u64 {
    60
}

fn default_live_poll_interval_ms() -> u64 {
    DEFAULT_LIVE_POLL_INTERVAL_MS
}

fn default_allowed_lateness_seconds() -> u64 {
    5
}

fn default_reprocess_minutes() -> u64 {
    5
}

fn timeframe_duration_ms(timeframe: &str) -> Option<u64> {
    match timeframe {
        "1m" => Some(60_000),
        "5m" => Some(5 * 60_000),
        "15m" => Some(15 * 60_000),
        "30m" => Some(30 * 60_000),
        "1h" => Some(60 * 60_000),
        "4h" => Some(4 * 60 * 60_000),
        "1d" => Some(24 * 60 * 60_000),
        _ => None,
    }
}

fn resolve_path(value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
    }
}

fn registry_path(path: PathBuf, timeframe: &str) -> PathBuf {
    if timeframe == "1m" {
        return path;
    }
    let Some(file_name) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return path;
    };
    let timeframe_name = match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) => format!("{file_name}-{timeframe}.{extension}"),
        None => format!("{file_name}-{timeframe}"),
    };
    path.with_file_name(timeframe_name)
}

fn is_topic_segment(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::{Config, is_topic_segment, registry_path, timeframe_duration_ms};
    use std::path::{Path, PathBuf};

    #[test]
    fn supports_the_timeframes_exposed_by_the_market_server() {
        assert_eq!(timeframe_duration_ms("1m"), Some(60_000));
        assert_eq!(timeframe_duration_ms("5m"), Some(300_000));
        assert_eq!(timeframe_duration_ms("15m"), Some(900_000));
        assert_eq!(timeframe_duration_ms("30m"), Some(1_800_000));
        assert_eq!(timeframe_duration_ms("1h"), Some(3_600_000));
        assert_eq!(timeframe_duration_ms("4h"), Some(14_400_000));
        assert_eq!(timeframe_duration_ms("1d"), Some(86_400_000));
        assert_eq!(timeframe_duration_ms("2m"), None);
    }

    #[test]
    fn registry_paths_are_shared_by_series_within_each_timeframe() {
        assert_eq!(
            registry_path(PathBuf::from("/data/ids.json"), "1m"),
            PathBuf::from("/data/ids.json")
        );
    }

    #[test]
    fn owner_values_must_be_safe_topic_and_store_path_segments() {
        assert!(is_topic_segment("binance"));
        assert!(is_topic_segment("BTC-USD_1"));
        assert!(!is_topic_segment(""));
        assert!(!is_topic_segment("../BTC"));
        assert!(!is_topic_segment("BTC/USD"));
    }

    #[test]
    fn registry_paths_are_isolated_by_timeframe() {
        assert_eq!(
            registry_path(PathBuf::from("/data/ids.json"), "5m"),
            PathBuf::from("/data/ids-5m.json")
        );
    }

    #[test]
    fn parses_yaml_and_applies_defaults() {
        let config = Config::from_config(
            serde_yaml_ng::from_str(
                r#"
source: binance
symbol: BTCUSDT
timeframe: 5m
"#,
            )
            .unwrap(),
        )
        .unwrap();

        assert_eq!(config.pulsar_url, "pulsar://localhost:6650");
        assert_eq!(config.pulsar_namespace, "persistent://public/default");
        assert_eq!(config.source, "binance");
        assert_eq!(config.symbol, "BTCUSDT");
        assert_eq!(config.timeframe, "5m");
        assert_eq!(config.timeframe_ms, 300_000);
        assert_eq!(config.poll_interval_seconds, 60);
        assert_eq!(config.live_poll_interval_ms, 1_000);
    }

    #[test]
    fn rejects_missing_owner_values_and_unknown_yaml_fields() {
        let missing_symbol = r#"
pulsar_url: pulsar://localhost:6650
source: binance
"#;
        assert!(serde_yaml_ng::from_str::<super::FileConfig>(missing_symbol).is_err());

        let unknown_field = r#"
pulsar_url: pulsar://localhost:6650
source: binance
symbol: BTCUSDT
unused: true
"#;
        assert!(serde_yaml_ng::from_str::<super::FileConfig>(unknown_field).is_err());
    }

    #[test]
    fn checked_in_local_and_kubernetes_configs_are_valid() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        Config::from_path(&manifest_dir.join("config.dev.yaml")).unwrap();

        let overlays = manifest_dir.join("../../infra/k8s");
        let configs = [
            ("dev", "aggregator-binance-btcusdt-1m.yaml"),
            ("dev", "aggregator-binance-adausdt-1m.yaml"),
            ("dev", "aggregator-dydx-btc-usd-1m.yaml"),
            ("prod", "aggregator-binance-btcusdt-1m.yaml"),
            ("prod", "aggregator-binance-adausdt-1m.yaml"),
            ("prod", "aggregator-dydx-btc-usd-1m.yaml"),
        ];
        for (overlay, file) in configs {
            Config::from_path(&overlays.join(overlay).join(file)).unwrap();
        }
    }
}
