use crate::models::{Tick, decimal_to_scaled_u64};
use anyhow::Result;
use serde::Deserialize;
use std::{error::Error, fmt};
use tracing::warn;

#[derive(Debug)]
pub struct BinanceServerError {
    message: String,
}

impl BinanceServerError {
    fn new(message: &str) -> Self {
        Self {
            message: message.chars().take(512).collect(),
        }
    }
}

impl fmt::Display for BinanceServerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Binance server error: {}", self.message)
    }
}

impl Error for BinanceServerError {}

/**
Binance wsconection logs example:

Connected to wss://fstream.binance.com/ws
{
  "method": "SUBSCRIBE",
  "params": [
    "btcusdt@trade"
  ],
  "id": 1
}
{
  "result": null,
  "id": 1
}
{
  "e": "trade",
  "E": 1795385689969,
  "T": 1795385689969,
  "s": "BTCUSDT",
  "t": 8321796699,
  "p": "60900.70",
  "q": "0.001",
  "X": "MARKET",
  "m": true,
  "st": 1
}

}
*/

#[derive(Debug, Deserialize)]
struct BinanceTrade {
    #[serde(rename = "T")]
    trade_time: u64,

    #[serde(rename = "s")]
    symbol: String,

    #[serde(rename = "t")]
    trade_id: u64,

    #[serde(rename = "p")]
    price: String,

    #[serde(rename = "q")]
    qty: String,

    #[serde(rename = "m")]
    is_buyer_maker: bool,
}

/// Parses Binance Futures @trade messages into Tick.
///
/// Subscription ACKs and other non-trade messages return an empty vector.
pub fn parse_binance_trade(text: &str) -> Result<Vec<Tick>> {
    let value: serde_json::Value = serde_json::from_str(text)?;

    if let Some(error) = value.get("error") {
        return Err(BinanceServerError::new(&error.to_string()).into());
    }

    if value.get("code").is_some() && value.get("msg").is_some() {
        return Err(BinanceServerError::new(&value.to_string()).into());
    }

    // ACK del SUBSCRIBE
    if value.get("result").is_some() {
        return Ok(Vec::new());
    }

    // Ignorar cualquier cosa que no sea un trade
    if value.get("e").and_then(|v| v.as_str()) != Some("trade") {
        return Ok(Vec::new());
    }

    let trade: BinanceTrade = serde_json::from_value(value)?;
    if trade.symbol.is_empty()
        || trade.symbol.len() > 32
        || !trade
            .symbol
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        warn!("Ignoring Binance trade with an invalid symbol");
        return Ok(Vec::new());
    }

    let price = match decimal_to_scaled_u64(&trade.price) {
        Ok(value) => value,
        Err(error) => {
            warn!(%error, "Ignoring Binance trade with invalid price or precision");
            return Ok(Vec::new());
        }
    };
    let qty = match decimal_to_scaled_u64(&trade.qty) {
        Ok(value) => value,
        Err(error) => {
            warn!(%error, "Ignoring Binance trade with invalid quantity or precision");
            return Ok(Vec::new());
        }
    };
    let time_us = match trade.trade_time.checked_mul(1_000) {
        Some(value) => value,
        None => {
            warn!("Ignoring Binance trade with an out-of-range timestamp");
            return Ok(Vec::new());
        }
    };

    Ok(vec![Tick {
        source: "binance".to_string(),

        symbol: trade.symbol,

        id: trade.trade_id.to_string(),

        time: trade.trade_time,

        price,

        qty,

        is_buyer_maker: trade.is_buyer_maker as u8,

        time_us,
    }])
}

#[cfg(test)]
mod tests {
    use super::parse_binance_trade;

    #[test]
    fn parses_exactly_scaled_trade_and_skips_precision_loss() {
        let valid =
            r#"{"e":"trade","T":1000,"s":"BTCUSDT","t":1,"p":"60900.70","q":"0.001","m":false}"#;
        let ticks = parse_binance_trade(valid).unwrap();
        assert_eq!(ticks.len(), 1);
        assert_eq!(ticks[0].price, 6_090_070_000_000);
        assert_eq!(ticks[0].qty, 100_000);
        assert_eq!(ticks[0].time, 1_000);
        assert_eq!(ticks[0].time_us, 1_000_000);

        let too_precise =
            r#"{"e":"trade","T":1000,"s":"BTCUSDT","t":2,"p":"1.000000001","q":"1","m":false}"#;
        assert!(parse_binance_trade(too_precise).unwrap().is_empty());

        let zero_quantity =
            r#"{"e":"trade","T":1000,"s":"BTCUSDT","t":3,"p":"1","q":"0.00000000","m":false}"#;
        assert!(parse_binance_trade(zero_quantity).unwrap().is_empty());
    }

    #[test]
    fn reports_subscription_errors_from_binance() {
        let legacy_error = r#"{"code":2,"msg":"Invalid request","id":1}"#;
        assert!(
            parse_binance_trade(legacy_error)
                .unwrap_err()
                .downcast_ref::<super::BinanceServerError>()
                .is_some()
        );

        let api_error = r#"{"id":1,"status":400,"error":{"code":-1100,"msg":"Invalid symbol"}}"#;
        assert!(
            parse_binance_trade(api_error)
                .unwrap_err()
                .downcast_ref::<super::BinanceServerError>()
                .is_some()
        );
    }
}
