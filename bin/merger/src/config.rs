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

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{
    env, fs,
    net::SocketAddr,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct Config {
    pub pulsar_url: String,
    pub pulsar_subscription: String,
    pub pulsar_max_redeliver_count: usize,
    pub pulsar_dead_letter_topic: String,
    pub redis_url: String,
    pub redis_key_prefix: String,
    pub redis_ttl_seconds: u64,
    pub questdb_connect: String,
    pub questdb_sf_dir: PathBuf,
    pub health_addr: SocketAddr,
    pub log_level: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    pulsar_url: String,
    pulsar_subscription: String,
    pulsar_max_redeliver_count: usize,
    pulsar_dead_letter_topic: String,
    redis_url: String,
    redis_key_prefix: String,
    redis_ttl_seconds: u64,
    questdb_connect: String,
    questdb_sf_dir: String,
    health_addr: String,
    log_level: String,
}

impl Config {
    pub fn from_file() -> Result<Self> {
        let config_path = match env::var_os("MERGER_CONFIG_PATH") {
            Some(path) if path.is_empty() => bail!("MERGER_CONFIG_PATH cannot be empty"),
            Some(path) => PathBuf::from(path),
            None => Path::new(env!("CARGO_MANIFEST_DIR")).join("config.dev.yaml"),
        };

        Self::from_path(&config_path)
    }

    fn from_path(config_path: &Path) -> Result<Self> {
        let contents = fs::read_to_string(config_path)
            .with_context(|| format!("Failed to read {}", config_path.display()))?;
        Self::parse(&contents).with_context(|| format!("Invalid {}", config_path.display()))
    }

    fn parse(contents: &str) -> Result<Self> {
        let file: FileConfig = serde_yaml_ng::from_str(contents).context("Failed to parse YAML")?;
        Self::from_config(file)
    }

    fn from_config(file: FileConfig) -> Result<Self> {
        let questdb_sf_dir = PathBuf::from(file.questdb_sf_dir.trim());
        let questdb_sf_dir = if questdb_sf_dir.is_absolute() {
            questdb_sf_dir
        } else {
            Path::new(env!("CARGO_MANIFEST_DIR")).join(questdb_sf_dir)
        };
        let health_addr: SocketAddr = file
            .health_addr
            .trim()
            .parse()
            .context("health_addr must be an IP address and port")?;
        if health_addr.port() == 0 {
            bail!("health_addr must use a non-zero port");
        }

        let config = Self {
            pulsar_url: file.pulsar_url.trim().to_string(),
            pulsar_subscription: file.pulsar_subscription.trim().to_string(),
            pulsar_max_redeliver_count: file.pulsar_max_redeliver_count,
            pulsar_dead_letter_topic: file.pulsar_dead_letter_topic.trim().to_string(),
            redis_url: file.redis_url.trim().to_string(),
            redis_key_prefix: file.redis_key_prefix.trim().to_string(),
            redis_ttl_seconds: file.redis_ttl_seconds,
            questdb_connect: file.questdb_connect.trim().to_string(),
            questdb_sf_dir,
            health_addr,
            log_level: file.log_level.trim().to_string(),
        };

        if config.pulsar_url.is_empty() {
            bail!("pulsar_url cannot be empty");
        }
        if config.pulsar_subscription.trim().is_empty() {
            bail!("pulsar_subscription cannot be empty");
        }
        if config.pulsar_dead_letter_topic.trim().is_empty() {
            bail!("pulsar_dead_letter_topic cannot be empty");
        }
        if config.pulsar_max_redeliver_count == 0 {
            bail!("pulsar_max_redeliver_count must be greater than zero");
        }
        if config.redis_ttl_seconds == 0 {
            bail!("redis_ttl_seconds must be greater than zero");
        }
        if config.redis_key_prefix.trim().is_empty() {
            bail!("redis_key_prefix cannot be empty");
        }
        if config.redis_url.is_empty() {
            bail!("redis_url cannot be empty");
        }
        let questdb_connect = config.questdb_connect.trim();
        if !(questdb_connect.starts_with("ws::") || questdb_connect.starts_with("wss::"))
            || questdb_connect.contains('\n')
        {
            bail!("questdb_connect must be a QuestDB ws:: or wss:: connection string");
        }
        for option in questdb_connect
            .split(';')
            .filter_map(|part| part.split_once('='))
        {
            let option_name = option
                .0
                .trim()
                .rsplit("::")
                .next()
                .unwrap_or(option.0.trim());
            if matches!(
                option_name.to_ascii_lowercase().as_str(),
                "sf_dir"
                    | "sf_durability"
                    | "request_durable_ack"
                    | "sender_pool_min"
                    | "sender_pool_max"
            ) {
                bail!(
                    "questdb_connect cannot override merger-managed option {}",
                    option_name
                );
            }
        }
        if config.questdb_sf_dir.as_os_str().is_empty()
            || config.questdb_sf_dir.to_string_lossy().contains(';')
        {
            bail!("questdb_sf_dir must be a non-empty path without semicolons");
        }
        if config.log_level.is_empty() {
            bail!("log_level cannot be empty");
        }

        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn parses_development_yaml() {
        let config = Config::parse(include_str!("../config.dev.yaml")).unwrap();

        assert_eq!(config.pulsar_url, "pulsar://localhost:6650");
        assert_eq!(config.pulsar_subscription, "tick-persistence");
        assert_eq!(config.redis_url, "redis://localhost:6379/0");
        assert_eq!(config.redis_key_prefix, "merger:tick:v1");
        assert_eq!(config.questdb_connect, "ws::addr=localhost:9000");
        assert_eq!(config.health_addr.to_string(), "127.0.0.1:8081");
        assert_eq!(config.log_level, "debug");
    }

    #[test]
    fn parses_kubernetes_development_yaml() {
        let config =
            Config::parse(include_str!("../../../infra/k8s/dev/merger-config.yaml")).unwrap();

        assert_eq!(config.pulsar_url, "pulsar://pulsar:6650");
        assert_eq!(config.pulsar_subscription, "tick-persistence-k8s-dev");
        assert_eq!(config.redis_url, "redis://redis:6379/0");
        assert_eq!(config.questdb_connect, "ws::addr=questdb:9000");
        assert_eq!(config.health_addr.to_string(), "0.0.0.0:8081");
    }

    #[test]
    fn parses_kubernetes_production_template() {
        let config = Config::parse(include_str!(
            "../../../infra/k8s/prod/merger-config.example.yaml"
        ))
        .unwrap();

        assert_eq!(config.pulsar_url, "pulsar+ssl://pulsar.example.net:6651");
        assert_eq!(
            config.questdb_sf_dir,
            std::path::PathBuf::from("/var/lib/merger/questdb-sf")
        );
    }

    #[test]
    fn rejects_unknown_yaml_fields() {
        let yaml = include_str!("../config.dev.yaml")
            .replace("log_level: debug", "log_level: debug\nunexpected: true");

        assert!(Config::parse(&yaml).is_err());
    }

    #[test]
    fn rejects_questdb_options_managed_by_merger() {
        let yaml = include_str!("../config.dev.yaml").replace(
            "questdb_connect: ws::addr=localhost:9000",
            "questdb_connect: 'ws::addr=localhost:9000;sf_dir=/tmp/other'",
        );

        let error = Config::parse(&yaml).unwrap_err();
        assert!(error.to_string().contains("merger-managed option sf_dir"));
    }
}
