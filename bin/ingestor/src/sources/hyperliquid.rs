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

use crate::models::{Tick, decimal_to_scaled_u64};
use anyhow::Result;
use serde::Deserialize;
use std::{error::Error, fmt};
use tracing::warn;

#[derive(Debug)]
pub struct HyperliquidServerError {
    message: String,
}

impl HyperliquidServerError {
    fn new(message: &str) -> Self {
        Self {
            message: message.chars().take(512).collect(),
        }
    }
}

impl fmt::Display for HyperliquidServerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Hyperliquid server error: {}", self.message)
    }
}

impl Error for HyperliquidServerError {}

#[derive(Debug, Deserialize)]
struct HyperliquidTrade {
    coin: String,
    side: String,
    px: String,
    sz: String,
    time: u64,
    tid: u64,
}

/// Parses Hyperliquid `trades` channel messages into `Tick`s.
///
/// Subscription acknowledgements and other channels return an empty vector.
/// Hyperliquid documents `(block_time, coin, tid)` as the globally unique
/// trade key, so `tid` is retained as the tick ID alongside its time and symbol.
pub fn parse_hyperliquid_trade(text: &str) -> Result<Vec<Tick>> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    let channel = value.get("channel").and_then(serde_json::Value::as_str);

    if channel == Some("error") {
        return Err(HyperliquidServerError::new(
            &value
                .get("data")
                .map_or_else(|| value.to_string(), serde_json::Value::to_string),
        )
        .into());
    }

    if channel != Some("trades") {
        return Ok(Vec::new());
    }

    let trades: Vec<HyperliquidTrade> = serde_json::from_value(
        value
            .get("data")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    )?;
    let mut ticks = Vec::with_capacity(trades.len());

    for trade in trades {
        if trade.coin.is_empty()
            || trade.coin.len() > 32
            || !trade.coin.bytes().all(is_valid_coin_byte)
        {
            warn!("Ignoring Hyperliquid trade with an invalid coin");
            continue;
        }

        let (price, qty) = match decimal_to_scaled_u64(&trade.px)
            .and_then(|price| decimal_to_scaled_u64(&trade.sz).map(|qty| (price, qty)))
        {
            Ok(values) => values,
            Err(error) => {
                warn!(%error, coin = %trade.coin, tid = trade.tid, "Ignoring Hyperliquid trade with invalid price, size, or precision");
                continue;
            }
        };

        let time_us = match trade.time.checked_mul(1_000) {
            Some(time_us) => time_us,
            None => {
                warn!(coin = %trade.coin, tid = trade.tid, "Ignoring Hyperliquid trade with an out-of-range timestamp");
                continue;
            }
        };

        let is_buyer_maker = match trade.side.as_str() {
            // Side is the taker side: a sell/ask taker means the buyer made.
            "A" => 1,
            "B" => 0,
            _ => {
                warn!(side = %trade.side, coin = %trade.coin, tid = trade.tid, "Ignoring Hyperliquid trade with an unknown side");
                continue;
            }
        };

        ticks.push(Tick {
            source: "hyperliquid".to_string(),
            symbol: trade.coin,
            id: trade.tid.to_string(),
            time: trade.time,
            price,
            qty,
            is_buyer_maker,
            time_us,
        });
    }

    Ok(ticks)
}

fn is_valid_coin_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'@' | b'.')
}

#[cfg(test)]
mod tests {
    use super::parse_hyperliquid_trade;

    #[test]
    fn parses_trade_batch_with_scaled_values_and_taker_side() {
        let message = r#"{
            "channel":"trades",
            "data":[
                {"coin":"BTC","side":"B","px":"60900.70","sz":"0.001","hash":"0xabc","time":1000,"tid":7,"users":["buyer","seller"]},
                {"coin":"xyz:NVDA","side":"A","px":"123.45","sz":"2","hash":"0xdef","time":1001,"tid":8,"users":["buyer","seller"]}
            ]
        }"#;

        let ticks = parse_hyperliquid_trade(message).unwrap();
        assert_eq!(ticks.len(), 2);
        assert_eq!(ticks[0].source, "hyperliquid");
        assert_eq!(ticks[0].symbol, "BTC");
        assert_eq!(ticks[0].id, "7");
        assert_eq!(ticks[0].price, 6_090_070_000_000);
        assert_eq!(ticks[0].qty, 100_000);
        assert_eq!(ticks[0].is_buyer_maker, 0);
        assert_eq!(ticks[0].time, 1_000);
        assert_eq!(ticks[0].time_us, 1_000_000);

        assert_eq!(ticks[1].symbol, "xyz:NVDA");
        assert_eq!(ticks[1].is_buyer_maker, 1);
    }

    #[test]
    fn skips_invalid_trades_without_dropping_valid_batch_entries() {
        let message = r#"{
            "channel":"trades",
            "data":[
                {"coin":"BTC","side":"B","px":"1.000000001","sz":"1","time":1000,"tid":1},
                {"coin":"ETH","side":"unknown","px":"1","sz":"1","time":1000,"tid":2},
                {"coin":"SOL","side":"A","px":"1","sz":"1","time":1000,"tid":3}
            ]
        }"#;

        let ticks = parse_hyperliquid_trade(message).unwrap();
        assert_eq!(ticks.len(), 1);
        assert_eq!(ticks[0].symbol, "SOL");
    }

    #[test]
    fn ignores_acknowledgements_and_non_trade_channels() {
        assert!(
            parse_hyperliquid_trade(
                r#"{"channel":"subscriptionResponse","data":{"method":"subscribe","subscription":{"type":"trades","coin":"BTC"}}}"#
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn reports_server_errors() {
        let error =
            parse_hyperliquid_trade(r#"{"channel":"error","data":"unknown coin"}"#).unwrap_err();
        assert!(
            error
                .downcast_ref::<super::HyperliquidServerError>()
                .is_some()
        );
    }
}
