mod audio;
mod indicators;
mod render;

use std::sync::Arc;

use eframe::egui;

use crate::{
    app_log::AppLogger,
    charts::{ChartIndicatorData, ChartKind, IndicatorSnapshot},
    market::{BarFields, ChartDataRequest, ChartSnapshot, FeedStatus},
};

pub(crate) use audio::InstitutionalAudioController;
pub(super) use render::show;

pub(super) const TITLE: &str = "TRADES INSTITUCIONALES · LIVE";
pub(super) const MENU_LABEL: &str = "Trades institucionales";
const DEFAULT_MINIMUM_NOTIONAL: f64 = 100_000.0;
const MINIMUM_NOTIONAL_OPTIONS: [f64; 15] = [
    1_000.0,
    5_000.0,
    10_000.0,
    25_000.0,
    50_000.0,
    100_000.0,
    250_000.0,
    500_000.0,
    1_000_000.0,
    2_500_000.0,
    5_000_000.0,
    10_000_000.0,
    25_000_000.0,
    50_000_000.0,
    100_000_000.0,
];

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

pub(crate) fn minimum_notional_id(feed_id: u64, chart_id: u64) -> egui::Id {
    egui::Id::unique(("institutional-trades-settings", feed_id, chart_id))
}

pub(crate) fn sound_enabled_id(feed_id: u64, chart_id: u64) -> egui::Id {
    egui::Id::unique(("institutional-trades-sound", feed_id, chart_id))
}

/// Advances alert state for the active feed even when this Chart is on a
/// different page and is not currently rendered.
pub(crate) fn update_audio(
    ctx: &egui::Context,
    audio: &mut InstitutionalAudioController,
    chart_id: u64,
    feed_id: u64,
    feed: &str,
    snapshot: &ChartSnapshot,
    indicators: &IndicatorSnapshot,
    allow_sounds: bool,
    logger: &AppLogger,
) {
    let minimum_notional = ctx
        .data(|data| data.get_temp::<f64>(minimum_notional_id(feed_id, chart_id)))
        .filter(|value| MINIMUM_NOTIONAL_OPTIONS.contains(value))
        .unwrap_or(DEFAULT_MINIMUM_NOTIONAL);
    let sound_enabled = ctx
        .data(|data| data.get_temp::<bool>(sound_enabled_id(feed_id, chart_id)))
        .unwrap_or(true);
    let Some(ChartIndicatorData::InstitutionalTrades(data)) =
        indicators.charts.get(&ChartKind::InstitutionalTrades)
    else {
        return;
    };

    audio.update(
        feed_id,
        chart_id,
        &data.trades,
        minimum_notional,
        sound_enabled && allow_sounds,
        matches!(&snapshot.status, FeedStatus::Live),
        feed,
        logger,
    );
}
