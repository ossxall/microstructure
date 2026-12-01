pub mod adx;
pub mod bid_ask_flow;
pub mod delta;
pub mod footprint;
mod indicator_worker;
pub mod institutional;
pub mod momentum;
mod shared;

pub mod main;

use std::{collections::HashMap, sync::Arc};

use eframe::egui;

use crate::{
    app_log::AppLogger,
    market::{ChartDataRequest, ChartSnapshot},
    theme::PANEL,
};

pub use indicator_worker::{IndicatorWorkerConfig, spawn_indicator_worker};

#[derive(Clone, Debug)]
pub struct MainIndicatorData {
    pub ema_55: Arc<[[f64; 2]]>,
    pub ema_200: Arc<[[f64; 2]]>,
    pub delta_profile: Arc<[DeltaProfileLevel]>,
    pub delta_profile_tick_size: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BidAskFlowCandle {
    pub time: f64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub ask_qty: f64,
    pub bid_qty: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BidAskFlowOscillatorPoint {
    pub time: f64,
    pub value: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BidAskDeltaPoint {
    pub time: f64,
    pub ask_qty: f64,
    pub bid_qty: f64,
    pub delta: f64,
}

#[derive(Clone, Debug, Default)]
pub struct BidAskDeltaData {
    pub points: Arc<[BidAskDeltaPoint]>,
}

#[derive(Clone, Debug, Default)]
pub struct BidAskFlowData {
    pub candles: Arc<[BidAskFlowCandle]>,
    pub oscillator: Arc<[BidAskFlowOscillatorPoint]>,
    pub patterns: Arc<[BidAskFlowPattern]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BidAskFlowPatternKind {
    Bullish,
    Bearish,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BidAskFlowPattern {
    pub time: f64,
    pub y: f64,
    pub kind: BidAskFlowPatternKind,
    pub names: Arc<[&'static str]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MomentumPoint {
    pub time: f64,
    pub bullish: Option<f64>,
    pub bearish: Option<f64>,
    pub doubtful: bool,
}

#[derive(Clone, Debug, Default)]
pub struct MomentumIndicatorData {
    pub points: Arc<[MomentumPoint]>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdxPoint {
    pub time: f64,
    pub adx: Option<f64>,
    pub plus_di: Option<f64>,
    pub minus_di: Option<f64>,
    pub downward_reversal: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AdxIndicatorData {
    pub points: Arc<[AdxPoint]>,
    pub error: Option<String>,
}

pub use institutional::{AggressorSide, InstitutionalTrade, InstitutionalTradesData};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeltaProfileLevel {
    pub price: f64,
    pub buy_volume: f64,
    pub sell_volume: f64,
}

impl Default for MainIndicatorData {
    fn default() -> Self {
        Self {
            ema_55: Vec::new().into(),
            ema_200: Vec::new().into(),
            delta_profile: Vec::new().into(),
            delta_profile_tick_size: 0.0,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ChartIndicatorData {
    Main(MainIndicatorData),
    Momentum(MomentumIndicatorData),
    Adx(AdxIndicatorData),
    BidAskFlow(BidAskFlowData),
    Delta(BidAskDeltaData),
    InstitutionalTrades(InstitutionalTradesData),
}

#[derive(Clone, Debug, Default)]
pub struct IndicatorSnapshot {
    pub source_generation: u64,
    pub charts: HashMap<ChartKind, ChartIndicatorData>,
    /// Footprint settings are per chart instance, unlike the existing
    /// timeframe-independent indicator series.
    pub footprints: HashMap<u64, footprint::FootprintIndicatorData>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChartKind {
    Main,
    Momentum,
    Adx,
    BidAskFlow,
    Delta,
    Footprint,
    InstitutionalTrades,
}

impl ChartKind {
    /// The chart catalog is shared by every feed tab.
    pub const ALL: [Self; 7] = [
        Self::Main,
        Self::Momentum,
        Self::BidAskFlow,
        Self::Delta,
        Self::Footprint,
        Self::Adx,
        Self::InstitutionalTrades,
    ];

    /// Charts opened by default for every new feed tab.
    pub const DEFAULT: [Self; 6] = [
        Self::Main,
        Self::Momentum,
        Self::BidAskFlow,
        Self::Adx,
        Self::Footprint,
        Self::InstitutionalTrades,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Main => main::TITLE,
            Self::Momentum => momentum::TITLE,
            Self::Adx => adx::TITLE,
            Self::BidAskFlow => bid_ask_flow::TITLE,
            Self::Delta => delta::TITLE,
            Self::Footprint => footprint::TITLE,
            Self::InstitutionalTrades => institutional::TITLE,
        }
    }

    pub const fn menu_label(self) -> &'static str {
        match self {
            Self::Main => main::MENU_LABEL,
            Self::Momentum => momentum::MENU_LABEL,
            Self::Adx => adx::MENU_LABEL,
            Self::BidAskFlow => bid_ask_flow::MENU_LABEL,
            Self::Delta => delta::MENU_LABEL,
            Self::Footprint => footprint::MENU_LABEL,
            Self::InstitutionalTrades => institutional::MENU_LABEL,
        }
    }

    pub fn data_request(self, history_limit: u64) -> ChartDataRequest {
        match self {
            Self::Main => main::data_request(history_limit),
            Self::Momentum => momentum::data_request(history_limit),
            Self::Adx => adx::data_request(history_limit),
            Self::BidAskFlow => bid_ask_flow::data_request(history_limit),
            Self::Delta => delta::data_request(history_limit),
            Self::Footprint => ChartDataRequest {
                history_limit: history_limit.max(1),
                live: true,
                fields: crate::market::BarFields {
                    price: true,
                    volume_flow: true,
                    footprint: true,
                    ..Default::default()
                },
            },
            Self::InstitutionalTrades => institutional::data_request(history_limit),
        }
    }

    fn calculate_indicators(
        self,
        snapshot: &ChartSnapshot,
        timeframe: &str,
    ) -> Option<ChartIndicatorData> {
        match self {
            Self::Main => Some(ChartIndicatorData::Main(main::calculate_indicators(
                snapshot, timeframe,
            ))),
            Self::Momentum => Some(ChartIndicatorData::Momentum(
                momentum::calculate_indicators(snapshot),
            )),
            Self::Adx => Some(ChartIndicatorData::Adx(adx::calculate_indicators(snapshot))),
            Self::BidAskFlow => Some(ChartIndicatorData::BidAskFlow(
                bid_ask_flow::calculate_indicators(snapshot),
            )),
            Self::Delta => Some(ChartIndicatorData::Delta(delta::calculate_indicators(
                snapshot,
            ))),
            Self::Footprint => None,
            Self::InstitutionalTrades => Some(institutional::calculate_indicators(snapshot)),
        }
    }

    fn render(
        self,
        ui: &mut egui::Ui,
        chart_id: u64,
        feed_id: u64,
        feed: &str,
        timeframe: &str,
        snapshot: &ChartSnapshot,
        indicators: &IndicatorSnapshot,
        logger: &AppLogger,
        institutional_audio: &mut institutional::InstitutionalAudioController,
        footprint_timeframe_ms: u64,
        timeframe_change: &mut Option<u64>,
    ) {
        match self {
            Self::Main => main::show(
                ui, chart_id, feed_id, feed, timeframe, snapshot, indicators, logger,
            ),
            Self::Momentum => {
                momentum::show(ui, chart_id, feed_id, timeframe, snapshot, indicators)
            }
            Self::Adx => adx::show(
                ui, chart_id, feed_id, feed, timeframe, snapshot, indicators, logger,
            ),
            Self::BidAskFlow => bid_ask_flow::show(
                ui, chart_id, feed_id, feed, timeframe, snapshot, indicators, logger,
            ),
            Self::Delta => delta::show(ui, chart_id, feed_id, timeframe, snapshot, indicators),
            Self::Footprint => footprint::show(
                ui,
                chart_id,
                feed_id,
                feed,
                timeframe,
                footprint_timeframe_ms,
                snapshot,
                indicators,
                logger,
                timeframe_change,
            ),
            Self::InstitutionalTrades => institutional::show(
                ui,
                chart_id,
                feed_id,
                feed,
                timeframe,
                snapshot,
                indicators,
                institutional_audio,
                logger,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Chart {
    pub id: u64,
    pub kind: ChartKind,
    pub footprint_timeframe_ms: u64,
}

impl Chart {
    pub const fn new(id: u64, kind: ChartKind) -> Self {
        Self {
            id,
            kind,
            footprint_timeframe_ms: footprint::DEFAULT_TIMEFRAME_MS,
        }
    }

    pub fn new_for_source(id: u64, kind: ChartKind, source_timeframe: &str) -> Self {
        let mut chart = Self::new(id, kind);
        chart.footprint_timeframe_ms = footprint::default_timeframe(source_timeframe);
        chart
    }

    pub fn data_request(self, history_limit: u64, source_timeframe: &str) -> ChartDataRequest {
        if self.kind == ChartKind::Footprint {
            footprint::data_request(history_limit, source_timeframe, self.footprint_timeframe_ms)
        } else {
            self.kind.data_request(history_limit)
        }
    }
}

/// Renders a movable, resizable chart window bounded by the tab's chart area.
pub fn show_window(
    ctx: &egui::Context,
    chart: Chart,
    feed_id: u64,
    feed: &str,
    timeframe: &str,
    snapshot: &ChartSnapshot,
    indicators: &IndicatorSnapshot,
    logger: &AppLogger,
    institutional_audio: &mut institutional::InstitutionalAudioController,
    layout_revision: u64,
    chart_area: egui::Rect,
    default_pos: egui::Pos2,
    default_size: egui::Vec2,
    min_size: egui::Vec2,
    can_close: bool,
    timeframe_change: &mut Option<u64>,
) -> bool {
    let mut open = true;
    let title = egui::RichText::new(chart.kind.title()).small();
    let mut window = egui::Window::new(title)
        .id(egui::Id::unique((
            "chart-window",
            chart.id,
            layout_revision,
        )))
        .default_pos(default_pos)
        .default_size(default_size)
        .min_size(min_size)
        .resizable(true)
        .movable(true)
        .collapsible(false)
        .constrain_to(chart_area)
        .frame(
            egui::Frame::new()
                .fill(PANEL)
                .corner_radius(egui::CornerRadius::same(5))
                .inner_margin(egui::Margin::same(6)),
        );
    if can_close {
        window = window.open(&mut open);
    }
    window.show(ctx, |ui| {
        chart.kind.render(
            ui,
            chart.id,
            feed_id,
            feed,
            timeframe,
            snapshot,
            indicators,
            logger,
            institutional_audio,
            chart.footprint_timeframe_ms,
            timeframe_change,
        );
    });
    !open
}

#[cfg(test)]
mod tests {
    use super::ChartKind;
    use crate::market::BarFields;

    #[test]
    fn adx_is_on_the_first_default_chart_page_and_footprint_on_the_second() {
        assert_eq!(
            ChartKind::DEFAULT,
            [
                ChartKind::Main,
                ChartKind::Momentum,
                ChartKind::BidAskFlow,
                ChartKind::Adx,
                ChartKind::Footprint,
                ChartKind::InstitutionalTrades,
            ]
        );
        assert_eq!(
            &ChartKind::DEFAULT[..4],
            &[
                ChartKind::Main,
                ChartKind::Momentum,
                ChartKind::BidAskFlow,
                ChartKind::Adx,
            ]
        );
        assert_eq!(
            &ChartKind::DEFAULT[4..],
            &[ChartKind::Footprint, ChartKind::InstitutionalTrades]
        );
    }

    #[test]
    fn delta_is_available_to_add_without_expanding_the_default_layout() {
        assert!(ChartKind::ALL.contains(&ChartKind::Delta));
        assert!(!ChartKind::DEFAULT.contains(&ChartKind::Delta));
        assert_eq!(ChartKind::ALL.len(), 7);
    }

    #[test]
    fn main_chart_requests_price_and_volume_for_ohlcv() {
        let main = ChartKind::Main.data_request(125);

        assert_eq!(main.history_limit, 1_000);
        assert!(main.live);
        assert_eq!(
            main.fields,
            BarFields {
                price: true,
                volume_flow: true,
                footprint: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn momentum_chart_requests_complete_bars_for_microstructure_fields() {
        let request = ChartKind::Momentum.data_request(10);

        assert_eq!(request.history_limit, 31);
        assert!(request.live);
        assert!(request.fields.complete_bar);
    }

    #[test]
    fn adx_chart_requests_enough_complete_bars_for_warmup() {
        let request = ChartKind::Adx.data_request(10);

        assert_eq!(request.history_limit, 100);
        assert!(request.live);
        assert!(request.fields.price);
    }

    #[test]
    fn bid_ask_flow_chart_requests_raw_ticks() {
        let request = ChartKind::BidAskFlow.data_request(10);

        assert_eq!(request.history_limit, 10);
        assert!(request.live);
        assert!(request.fields.raw_ticks);
    }

    #[test]
    fn delta_chart_requests_raw_ticks() {
        let request = ChartKind::Delta.data_request(10);

        assert_eq!(request.history_limit, 10);
        assert!(request.live);
        assert!(request.fields.raw_ticks);
    }

    #[test]
    fn institutional_trades_chart_requests_live_raw_ticks_only() {
        let request = ChartKind::InstitutionalTrades.data_request(10);

        assert_eq!(request.history_limit, 10);
        assert!(request.live);
        assert_eq!(
            request.fields,
            BarFields {
                raw_ticks: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn footprint_chart_requests_enough_final_source_bars_from_the_tab_feed() {
        let chart = super::Chart::new_for_source(1, ChartKind::Footprint, "5m");
        let request = chart.data_request(10, "5m");

        assert_eq!(request.history_limit, 14);
        assert!(request.live);
        assert_eq!(
            request.fields,
            BarFields {
                price: true,
                volume_flow: true,
                footprint: true,
                ..Default::default()
            }
        );
    }
}
