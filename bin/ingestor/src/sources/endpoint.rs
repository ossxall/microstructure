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

use crate::{
    models::Tick,
    sources::{
        binance::parse_binance_trade, dydx::parse_dydx_trade, hyperliquid::parse_hyperliquid_trade,
    },
};
use anyhow::{Result, bail};
use futures_util::{SinkExt, stream::SplitSink};
use tokio::net::TcpStream;
use tokio::time::{Duration, sleep};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};

/// Returns the WebSocket endpoint for the given data source.
pub fn get_source_endpoint(source: &str) -> Result<&'static str> {
    Ok(match source {
        "dydx" => "wss://indexer.dydx.trade/v4/ws",
        "binance" => "wss://fstream.binance.com/ws",
        "hyperliquid" => "wss://api.hyperliquid.xyz/ws",
        _ => bail!("Unsupported source: {source}"),
    })
}

/// Sends the subscription message required to initialize the WebSocket
/// connection for the specified market data source.
pub async fn prepare_source_endpoint(
    source: &str,
    symbols: &str,
    write: &mut SplitSink<WebSocketStream<MaybeTlsStream<TcpStream>>, Message>,
) -> Result<()> {
    match source {
        "dydx" => {
            for symbol in symbols
                .split(',')
                .map(str::trim)
                .filter(|s: &&str| !s.is_empty())
            {
                let subscribe = dydx_trade_subscription(symbol);

                write
                    .send(Message::Text(subscribe.to_string().into()))
                    .await?;
                // Avoid flooding the exchange with subscription control frames.
                sleep(Duration::from_millis(25)).await;
            }
        }

        "binance" => {
            let params: Vec<String> = symbols
                .split(',')
                .map(str::trim)
                .filter(|symbol| !symbol.is_empty())
                .map(|symbol| format!("{}@trade", symbol.to_ascii_lowercase()))
                .collect();

            let subscribe = serde_json::json!({
                "method": "SUBSCRIBE",
                "params": params,
                "id": 1
            });
            write
                .send(Message::Text(subscribe.to_string().into()))
                .await?;
        }

        "hyperliquid" => {
            for symbol in symbols
                .split(',')
                .map(str::trim)
                .filter(|symbol| !symbol.is_empty())
            {
                let subscribe = hyperliquid_trade_subscription(symbol);
                write
                    .send(Message::Text(subscribe.to_string().into()))
                    .await?;
                // Avoid flooding the endpoint with subscription control frames.
                sleep(Duration::from_millis(25)).await;
            }
        }

        _ => bail!("Unsupported source: {source}"),
    }

    Ok(())
}

fn dydx_trade_subscription(symbol: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "subscribe",
        "channel": "v4_trades",
        "id": symbol,
        "batched": false
    })
}

fn hyperliquid_trade_subscription(symbol: &str) -> serde_json::Value {
    serde_json::json!({
        "method": "subscribe",
        "subscription": {
            "type": "trades",
            "coin": symbol
        }
    })
}

/// Returns the symbol whose subscription has been acknowledged, if this is an
/// acknowledgement for one of the supported source protocols.
pub fn parse_subscription_ack(source: &str, text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    match source {
        "binance"
            if value.get("id").and_then(serde_json::Value::as_u64) == Some(1)
                && value.get("result").is_some() =>
        {
            Some("*".to_string())
        }
        "dydx"
            if value.get("type").and_then(serde_json::Value::as_str) == Some("subscribed")
                && value.get("channel").and_then(serde_json::Value::as_str)
                    == Some("v4_trades") =>
        {
            value
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        }
        "hyperliquid"
            if value.get("channel").and_then(serde_json::Value::as_str)
                == Some("subscriptionResponse")
                && value
                    .pointer("/data/method")
                    .and_then(serde_json::Value::as_str)
                    == Some("subscribe")
                && value
                    .pointer("/data/subscription/type")
                    .and_then(serde_json::Value::as_str)
                    == Some("trades") =>
        {
            value
                .pointer("/data/subscription/coin")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        }
        _ => None,
    }
}

/// Parses a trade message from the specified source into one or more `Tick` values.
pub fn parse_source_trade(source: &str, text: &str) -> Result<Vec<Tick>> {
    match source {
        "dydx" => parse_dydx_trade(text),
        "binance" => parse_binance_trade(text),
        "hyperliquid" => parse_hyperliquid_trade(text),
        _ => bail!("Unsupported source: {source}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        dydx_trade_subscription, get_source_endpoint, hyperliquid_trade_subscription,
        parse_subscription_ack,
    };

    #[test]
    fn uses_hyperliquid_mainnet_websocket_endpoint() {
        assert_eq!(
            get_source_endpoint("hyperliquid").unwrap(),
            "wss://api.hyperliquid.xyz/ws"
        );
    }

    #[test]
    fn recognizes_subscription_acknowledgements() {
        assert_eq!(
            parse_subscription_ack("binance", r#"{"result":null,"id":1}"#),
            Some("*".to_string())
        );
        assert_eq!(
            parse_subscription_ack(
                "dydx",
                r#"{"type":"subscribed","channel":"v4_trades","id":"BTC-USD"}"#
            ),
            Some("BTC-USD".to_string())
        );
        assert_eq!(
            parse_subscription_ack("dydx", r#"{"type":"error","message":"bad symbol"}"#),
            None
        );
        assert_eq!(
            parse_subscription_ack(
                "hyperliquid",
                r#"{"channel":"subscriptionResponse","data":{"method":"subscribe","subscription":{"type":"trades","coin":"xyz:NVDA"}}}"#
            ),
            Some("xyz:NVDA".to_string())
        );
    }

    #[test]
    fn dydx_trade_subscriptions_disable_batching() {
        let message = dydx_trade_subscription("BTC-USD");

        assert_eq!(message["type"], "subscribe");
        assert_eq!(message["channel"], "v4_trades");
        assert_eq!(message["id"], "BTC-USD");
        assert_eq!(message["batched"], false);
    }

    #[test]
    fn hyperliquid_trade_subscription_uses_coin_channel() {
        let message = hyperliquid_trade_subscription("xyz:NVDA");

        assert_eq!(message["method"], "subscribe");
        assert_eq!(message["subscription"]["type"], "trades");
        assert_eq!(message["subscription"]["coin"], "xyz:NVDA");
    }
}
