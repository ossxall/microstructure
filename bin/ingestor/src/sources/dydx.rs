// BLACKER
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
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::{error::Error, fmt};
use tracing::{debug, info, warn};

#[derive(Debug)]
pub struct DydxServerError {
    message: String,
}

impl DydxServerError {
    fn new(message: &str) -> Self {
        Self {
            message: message.chars().take(512).collect(),
        }
    }
}

impl fmt::Display for DydxServerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "dYdX server error: {}", self.message)
    }
}

impl Error for DydxServerError {}

#[derive(Debug, Deserialize)]
struct MessageType {
    #[serde(rename = "type")]
    msg_type: String,
}

/*
* {
       "id": "05e4dc7a0000000200000012",
       "side": "SELL",
       "size": "0.0985",
       "price": "64100",
       "type": "LIMIT",
       "createdAt": "2026-07-24T21:47:35.074Z",
       "createdAtHeight": "98884730"
   }

   {
       "id": "05e4e8f80000000200000008",
       "side": "BUY",
       "size": "0.0165",
       "price": "64113",
       "type": "LIMIT",
       "createdAt": "2026-07-24T22:25:47.898Z"
   }
*/
#[derive(Debug, Deserialize)]
struct DydxTrade {
    id: String,

    side: String,

    size: String,

    price: String,

    #[serde(rename = "createdAt")]
    created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
struct DydxContents {
    trades: Vec<DydxTrade>,
}

#[derive(Debug, Deserialize)]
struct DydxWsMessage {
    id: String,

    contents: DydxContents,
}

#[inline]
fn side_to_u8(side: &str) -> Option<u8> {
    match side {
        "BUY" => Some(0),
        "SELL" => Some(1),
        _ => None,
    }
}

fn is_valid_symbol(symbol: &str) -> bool {
    !symbol.is_empty()
        && symbol.len() <= 32
        && symbol.as_bytes()[0].is_ascii_alphanumeric()
        && symbol.as_bytes()[symbol.len() - 1].is_ascii_alphanumeric()
        && !symbol.contains("--")
        && symbol
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Parses a dYdX WebSocket message into a collection of `Tick`s.
///
/// Only `channel_data` messages containing trades are converted into ticks.
/// Informational and unknown messages return an empty vector. Exchange error
/// messages are returned as errors so the connection is not treated as healthy.
pub fn parse_dydx_trade(text: &str) -> Result<Vec<Tick>> {
    let msg_type: MessageType = serde_json::from_str(text)?;

    match msg_type.msg_type.as_str() {
        "channel_data" => {
            let message: DydxWsMessage = serde_json::from_str(text)?;
            if !is_valid_symbol(&message.id) {
                warn!("Ignoring dYdX trade message with an invalid market symbol");
                return Ok(Vec::new());
            }

            let mut ticks: Vec<Tick> = Vec::with_capacity(message.contents.trades.len());

            for trade in message.contents.trades {
                if trade.id.is_empty() || trade.id.len() > 128 {
                    warn!("Ignoring dYdX trade with an invalid trade id");
                    continue;
                }
                let scaled_values = decimal_to_scaled_u64(&trade.price)
                    .and_then(|price| decimal_to_scaled_u64(&trade.size).map(|qty| (price, qty)));
                let (price, qty) = match scaled_values {
                    Ok(values) => values,
                    Err(error) => {
                        warn!(%error, trade_id = %trade.id, "Ignoring dYdX trade with invalid price, size, or precision");
                        continue;
                    }
                };

                let time_us = match u64::try_from(trade.created_at.timestamp_micros()) {
                    Ok(time_us) => time_us,
                    Err(error) => {
                        warn!(%error, trade_id = %trade.id, "Ignoring dYdX trade with a timestamp before the Unix epoch");
                        continue;
                    }
                };

                let is_buyer_maker = match side_to_u8(&trade.side) {
                    Some(side) => side,
                    None => {
                        warn!(
                            side = %trade.side,
                            trade_id = %trade.id,
                            "Ignoring dYdX trade with an unknown side"
                        );
                        continue;
                    }
                };

                let tick: Tick = Tick {
                    source: "dydx".to_string(),

                    symbol: message.id.clone(),

                    id: trade.id,

                    time: time_us / 1_000,

                    price,

                    qty,

                    is_buyer_maker,

                    time_us,
                };

                ticks.push(tick);
            }

            Ok(ticks)
        }

        "connected" => {
            info!("Connected to dYdX WebSocket");
            Ok(Vec::new())
        }

        "subscribed" => {
            debug!("Received dYdX subscription acknowledgement");
            Ok(Vec::new())
        }

        "error" => Err(DydxServerError::new(text).into()),

        other => {
            debug!(message_type = other, "Ignoring unknown dYdX message type");
            Ok(Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_dydx_trade;

    #[test]
    fn skips_invalid_trade_in_batch_without_losing_valid_trades() {
        let message = r#"{
            "type":"channel_data",
            "id":"BTC-USD",
            "contents":{"trades":[
                {"id":"trade-1","side":"BUY","size":"0.0985","price":"64100","createdAt":"2026-07-24T21:47:35.074Z"},
                {"id":"trade-2","side":"SELL","size":"0.000000001","price":"64100","createdAt":"2026-07-24T21:47:35.075Z"}
            ]}
        }"#;

        let ticks = parse_dydx_trade(message).unwrap();
        assert_eq!(ticks.len(), 1);
        assert_eq!(ticks[0].id, "trade-1");
        assert_eq!(ticks[0].qty, 9_850_000);
    }

    #[test]
    fn skips_trades_with_timestamps_before_the_unix_epoch() {
        let message = r#"{
            "type":"channel_data",
            "id":"BTC-USD",
            "contents":{"trades":[
                {"id":"pre-epoch","side":"BUY","size":"1","price":"1","createdAt":"1969-12-31T23:59:59.999Z"}
            ]}
        }"#;

        assert!(parse_dydx_trade(message).unwrap().is_empty());
    }

    #[test]
    fn preserves_dydx_submillisecond_timestamps_to_microsecond_precision() {
        let created_at = "2026-07-24T21:47:35.074123456Z";
        let message = r#"{
            "type":"channel_data",
            "id":"BTC-USD",
            "contents":{"trades":[
                {"id":"submillisecond","side":"BUY","size":"1","price":"1","createdAt":"2026-07-24T21:47:35.074123456Z"}
            ]}
        }"#;

        let ticks = parse_dydx_trade(message).unwrap();
        let expected_time_us = u64::try_from(
            chrono::DateTime::parse_from_rfc3339(created_at)
                .unwrap()
                .timestamp_micros(),
        )
        .unwrap();
        assert_eq!(ticks.len(), 1);
        assert_eq!(ticks[0].time, expected_time_us / 1_000);
        assert_eq!(ticks[0].time_us, expected_time_us);
        assert_eq!(ticks[0].time_us % 1_000, 123);
    }

    #[test]
    fn skips_trades_with_unknown_side_values() {
        let message = r#"{
            "type":"channel_data",
            "id":"BTC-USD",
            "contents":{"trades":[
                {"id":"bad-side","side":"UNKNOWN","size":"1","price":"1","createdAt":"2026-07-24T21:47:35.074Z"}
            ]}
        }"#;

        assert!(parse_dydx_trade(message).unwrap().is_empty());
    }
}
