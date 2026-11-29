use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{collections::HashSet, env, fs, net::SocketAddr, path::Path};

const MAX_SYMBOLS: usize = 1_024;
const MAX_SYMBOL_LENGTH: usize = 32;

#[derive(Debug, Clone)]
pub struct Config {
    pub environment: String,
    pub source: String,
    pub symbols: Vec<String>,
    pub pulsar_url: String,
    pub health_addr: SocketAddr,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    environment: String,
    source: String,
    symbols: Vec<String>,
    pulsar_url: String,
    health_addr: String,
}

impl Config {
    pub fn from_file() -> Result<Self> {
        match env::var("INGESTOR_CONFIG_PATH") {
            Ok(path) => {
                let path = path.trim();
                ensure!(!path.is_empty(), "INGESTOR_CONFIG_PATH cannot be empty");
                return Self::from_path(Path::new(path), None);
            }
            Err(env::VarError::NotPresent) => {}
            Err(env::VarError::NotUnicode(_)) => {
                bail!("INGESTOR_CONFIG_PATH must be valid UTF-8")
            }
        }

        let app_env = match env::var("APP_ENV") {
            Ok(value) => value,
            Err(env::VarError::NotPresent) => "dev".to_string(),
            Err(env::VarError::NotUnicode(_)) => bail!("APP_ENV must be valid UTF-8"),
        };
        Self::from_file_for(&app_env)
    }

    fn from_file_for(app_env: &str) -> Result<Self> {
        let app_env = app_env.trim().to_ascii_lowercase();
        let (config_file, expected_environment) = match app_env.as_str() {
            "dev" => ("config.dev.yaml", "development"),
            _ => bail!("APP_ENV must be 'dev', got {app_env:?}"),
        };
        let config_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(config_file);
        Self::from_path(&config_path, Some(expected_environment))
    }

    fn from_path(config_path: &Path, expected_environment: Option<&str>) -> Result<Self> {
        let contents = fs::read_to_string(config_path)
            .with_context(|| format!("Failed to read {}", config_path.display()))?;
        let mut config =
            Self::parse(&contents).with_context(|| format!("Invalid {}", config_path.display()))?;
        if let Some(expected_environment) = expected_environment {
            ensure!(
                config.environment == expected_environment,
                "{} requires environment: {expected_environment}",
                config_path.display()
            );
        }
        let health_port = match env::var("INGESTOR_HEALTH_PORT") {
            Ok(port) => Some(port),
            Err(env::VarError::NotPresent) => None,
            Err(env::VarError::NotUnicode(_)) => {
                bail!("INGESTOR_HEALTH_PORT must be valid UTF-8")
            }
        };
        apply_health_port_override(&mut config, health_port.as_deref())?;
        Ok(config)
    }

    fn parse(contents: &str) -> Result<Self> {
        let file: FileConfig = serde_yaml_ng::from_str(contents).context("Failed to parse YAML")?;
        let environment = file.environment.trim().to_ascii_lowercase();
        if !matches!(environment.as_str(), "development" | "production") {
            bail!("environment must be 'development' or 'production', got {environment:?}");
        }

        let source = file.source.trim().to_ascii_lowercase();
        if !matches!(source.as_str(), "binance" | "dydx" | "hyperliquid") {
            bail!("Unsupported source: {source}");
        }

        let mut symbols = Vec::with_capacity(file.symbols.len());
        for raw_symbol in file.symbols {
            let raw_symbol = raw_symbol.trim();
            if raw_symbol.is_empty() {
                bail!("symbols cannot contain empty entries");
            }
            symbols.push(if source == "hyperliquid" {
                raw_symbol.to_string()
            } else {
                raw_symbol.to_ascii_uppercase()
            });
        }
        if symbols.is_empty() {
            bail!("symbols must contain at least one market");
        }
        validate_symbols(&source, &symbols)?;

        let pulsar_url = file.pulsar_url.trim().to_string();
        validate_pulsar_url(&pulsar_url, &environment)?;

        let health_addr = file
            .health_addr
            .parse::<SocketAddr>()
            .context("health_addr must be an IP address and port, e.g. 0.0.0.0:8081")?;
        if health_addr.port() == 0 {
            bail!("health_addr must use a non-zero port");
        }

        Ok(Self {
            environment,
            source,
            symbols,
            pulsar_url,
            health_addr,
        })
    }
}

fn apply_health_port_override(config: &mut Config, port: Option<&str>) -> Result<()> {
    let Some(port) = port else {
        return Ok(());
    };
    let port = port
        .parse::<u16>()
        .context("INGESTOR_HEALTH_PORT must be an integer from 1 to 65535")?;
    ensure!(port != 0, "INGESTOR_HEALTH_PORT must be greater than zero");
    config.health_addr.set_port(port);
    Ok(())
}

fn validate_symbols(source: &str, symbols: &[String]) -> Result<()> {
    if symbols.len() > MAX_SYMBOLS {
        bail!("symbols may contain at most {MAX_SYMBOLS} entries");
    }

    let mut unique = HashSet::with_capacity(symbols.len());
    for symbol in symbols {
        let valid_characters = match source {
            "binance" => symbol
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()),
            "dydx" => symbol
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'-'),
            "hyperliquid" => symbol.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'@' | b'.')
            }),
            _ => false,
        };
        let valid_dydx_shape = source != "dydx"
            || (!symbol.contains("--")
                && symbol
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && symbol
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric));

        if symbol.len() > MAX_SYMBOL_LENGTH
            || symbol.is_empty()
            || !valid_characters
            || !valid_dydx_shape
        {
            let format = match source {
                "binance" => "uppercase ASCII letters and digits",
                "dydx" => {
                    "uppercase ASCII letters, digits, and single hyphens with alphanumeric ends"
                }
                "hyperliquid" => "ASCII letters, digits, and the characters - _ : @ .",
                _ => "a supported source-specific format",
            };
            bail!(
                "Invalid {source} symbol {symbol:?}: use {format} (maximum {MAX_SYMBOL_LENGTH} bytes)"
            );
        }
        if !unique.insert(symbol) {
            bail!("Duplicate symbol in symbols: {symbol}");
        }
    }

    Ok(())
}

fn validate_pulsar_url(url: &str, environment: &str) -> Result<()> {
    let parsed = url::Url::parse(url).context("pulsar_url is not a valid URL")?;
    if !matches!(parsed.scheme(), "pulsar" | "pulsar+ssl") {
        bail!("pulsar_url must use the pulsar:// or pulsar+ssl:// scheme");
    }
    if parsed.host_str().is_none() {
        bail!("pulsar_url must include a broker host");
    }
    if !matches!(parsed.path(), "" | "/") {
        bail!("pulsar_url cannot contain a path");
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        bail!("pulsar_url cannot contain credentials, query parameters, or a fragment");
    }

    if environment == "production" && parsed.scheme() != "pulsar+ssl" {
        bail!("Production requires pulsar_url to use pulsar+ssl://");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Config, apply_health_port_override, validate_pulsar_url, validate_symbols};
    use std::path::Path;

    #[test]
    fn validates_symbols_for_each_source_protocol() {
        assert!(validate_symbols("binance", &["BTCUSDT".to_string()]).is_ok());
        assert!(validate_symbols("binance", &["BTC-USD".to_string()]).is_err());
        assert!(validate_symbols("dydx", &["BTC-USD".to_string()]).is_ok());
        assert!(validate_symbols("hyperliquid", &["BTC".to_string()]).is_ok());
        assert!(validate_symbols("hyperliquid", &["xyz:NVDA".to_string()]).is_ok());
        assert!(validate_symbols("hyperliquid", &["@107".to_string()]).is_ok());
        assert!(validate_symbols("hyperliquid", &["BTC/USDC".to_string()]).is_err());
        assert!(validate_symbols("dydx", &["-BTC".to_string()]).is_err());
        assert!(validate_symbols("dydx", &["BTC--USD".to_string()]).is_err());
        assert!(validate_symbols("binance", &["BTC/USDT".to_string()]).is_err());
        assert!(validate_symbols("binance", &["".to_string()]).is_err());
        assert!(
            validate_symbols("binance", &["BTCUSDT".to_string(), "BTCUSDT".to_string()]).is_err()
        );
    }

    #[test]
    fn config_yaml_parses_and_normalizes_values() {
        let config = Config::parse(
            r#"
environment: development
source: BINANCE
symbols: [btcusdt, adausdt]
pulsar_url: " pulsar://localhost:6650 "
health_addr: "127.0.0.1:8081"
"#,
        )
        .unwrap();

        assert_eq!(config.environment, "development");
        assert_eq!(config.source, "binance");
        assert_eq!(config.symbols, ["BTCUSDT", "ADAUSDT"]);
        assert_eq!(config.pulsar_url, "pulsar://localhost:6650");
        assert_eq!(config.health_addr.to_string(), "127.0.0.1:8081");
    }

    #[test]
    fn hyperliquid_config_preserves_coin_case() {
        let config = Config::parse(
            r#"
environment: development
source: hyperliquid
symbols: [BTC, xyz:NVDA, "@107"]
pulsar_url: pulsar://localhost:6650
health_addr: "127.0.0.1:8081"
"#,
        )
        .unwrap();

        assert_eq!(config.symbols, ["BTC", "xyz:NVDA", "@107"]);
    }

    #[test]
    fn local_config_file_is_valid() {
        let dev = Config::from_file_for("dev").unwrap();
        assert_eq!(dev.environment, "development");
        assert!(Config::from_file_for("prod").is_err());
        assert!(Config::from_file_for("staging").is_err());
        assert!(Config::from_file_for("development").is_err());
    }

    #[test]
    fn explicit_config_path_accepts_production_config() {
        let config_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../infra/k8s/prod/ingestor-binance.yaml");
        let config = Config::from_path(&config_path, None).unwrap();
        assert_eq!(config.environment, "production");

        let hyperliquid_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../infra/k8s/prod/ingestor-hyperliquid.yaml");
        let hyperliquid = Config::from_path(&hyperliquid_path, None).unwrap();
        assert_eq!(hyperliquid.source, "hyperliquid");
        assert_eq!(hyperliquid.symbols, ["BTC", "ETH"]);
    }

    #[test]
    fn health_port_override_preserves_the_configured_bind_ip() {
        let mut config = Config::parse(
            r#"
environment: development
source: binance
symbols: [BTCUSDT]
pulsar_url: pulsar://localhost:6650
health_addr: "127.0.0.1:8081"
"#,
        )
        .unwrap();

        apply_health_port_override(&mut config, Some("9090")).unwrap();
        assert_eq!(config.health_addr.to_string(), "127.0.0.1:9090");
        assert!(apply_health_port_override(&mut config, Some("0")).is_err());
        assert!(apply_health_port_override(&mut config, Some("not-a-port")).is_err());
    }

    #[test]
    fn production_yaml_requires_tls_without_auth_secrets() {
        let valid = r#"
environment: production
source: dydx
symbols: [BTC-USD]
pulsar_url: pulsar+ssl://broker:6651
health_addr: "0.0.0.0:8081"
"#;
        assert!(Config::parse(valid).is_ok());

        let plaintext = valid.replace("pulsar+ssl://", "pulsar://");
        assert!(Config::parse(&plaintext).is_err());
    }

    #[test]
    fn config_rejects_missing_symbols_and_unknown_keys() {
        let empty_symbols = r#"
environment: development
source: binance
symbols: []
pulsar_url: pulsar://localhost:6650
health_addr: "127.0.0.1:8081"
"#;
        assert!(Config::parse(empty_symbols).is_err());

        let with_unknown_key = r#"
environment: development
source: binance
symbols: [BTCUSDT]
pulsar_url: pulsar://localhost:6650
health_addr: "127.0.0.1:8081"
unused: true
"#;
        assert!(Config::parse(with_unknown_key).is_err());
    }

    #[test]
    fn validates_pulsar_urls_for_environment() {
        assert!(validate_pulsar_url("pulsar://localhost:6650", "development").is_ok());
        assert!(validate_pulsar_url("pulsar://broker:6650", "production").is_err());
        assert!(validate_pulsar_url("pulsar+ssl://broker:6651", "production").is_ok());
    }
}
