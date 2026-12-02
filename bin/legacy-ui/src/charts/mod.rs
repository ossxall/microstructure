pub mod adx;
mod indicator_worker;
pub mod main;
mod shared;

use std::{collections::HashMap, sync::Arc};

use eframe::egui;

use crate::{
    app_log::AppLogger,
    market::{ChartDataRequest, ChartSnapshot},
    theme::PANEL,
};

pub use indicator_worker::{IndicatorWorkerConfig, spawn_indicator_worker};

#[derive(Clone, Debug, Default)]
pub struct MainIndicatorData {
    pub ema_55: Arc<[[f64; 2]]>,
    pub ema_200: Arc<[[f64; 2]]>,
    pub reversal: ReversalIndicatorData,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReversalPoint {
    pub time: f64,
    pub high: f64,
    pub low: f64,
    pub upper_band: Option<f64>,
    pub lower_band: Option<f64>,
    pub rsi: Option<f64>,
    pub bull_entry: bool,
    pub bear_entry: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReversalSide {
    Bull,
    Bear,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReversalTrade {
    pub side: ReversalSide,
    pub entry_time: f64,
    pub entry_price: f64,
    pub target: f64,
    pub stop: Option<f64>,
    pub exit_time: Option<f64>,
    pub rsi: Option<f64>,
    pub rsi_bucket: usize,
    pub win_probability_pct: Option<u32>,
    pub is_win: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct ReversalIndicatorData {
    pub points: Arc<[ReversalPoint]>,
    pub trades: Arc<[ReversalTrade]>,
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

#[derive(Clone, Debug)]
pub enum ChartIndicatorData {
    Main(MainIndicatorData),
    Adx(AdxIndicatorData),
}

#[derive(Clone, Debug, Default)]
pub struct IndicatorSnapshot {
    pub source_generation: u64,
    pub charts: HashMap<ChartKind, ChartIndicatorData>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChartKind {
    Main,
    Adx,
}

impl ChartKind {
    pub const ALL: [Self; 2] = [Self::Main, Self::Adx];
    pub const DEFAULT: [Self; 2] = [Self::Main, Self::Adx];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Main => main::TITLE,
            Self::Adx => adx::TITLE,
        }
    }

    pub const fn menu_label(self) -> &'static str {
        match self {
            Self::Main => main::MENU_LABEL,
            Self::Adx => adx::MENU_LABEL,
        }
    }

    pub fn data_request(self, history_limit: u64) -> ChartDataRequest {
        match self {
            Self::Main => main::data_request(history_limit),
            Self::Adx => adx::data_request(history_limit),
        }
    }

    fn calculate_indicators(self, snapshot: &ChartSnapshot) -> ChartIndicatorData {
        match self {
            Self::Main => ChartIndicatorData::Main(main::calculate_indicators(snapshot)),
            Self::Adx => ChartIndicatorData::Adx(adx::calculate_indicators(snapshot)),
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
    ) {
        match self {
            Self::Main => main::show(
                ui, chart_id, feed_id, feed, timeframe, snapshot, indicators, logger,
            ),
            Self::Adx => adx::show(
                ui, chart_id, feed_id, feed, timeframe, snapshot, indicators, logger,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Chart {
    pub id: u64,
    pub kind: ChartKind,
}

impl Chart {
    pub const fn new(id: u64, kind: ChartKind) -> Self {
        Self { id, kind }
    }

    pub fn data_request(self, history_limit: u64) -> ChartDataRequest {
        self.kind.data_request(history_limit)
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
    layout_revision: u64,
    chart_area: egui::Rect,
    default_pos: egui::Pos2,
    default_size: egui::Vec2,
    min_size: egui::Vec2,
    can_close: bool,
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
            ui, chart.id, feed_id, feed, timeframe, snapshot, indicators, logger,
        );
    });
    !open
}

#[cfg(test)]
mod tests {
    use super::ChartKind;

    #[test]
    fn only_ohlcv_charts_are_available_by_default() {
        assert_eq!(ChartKind::ALL, [ChartKind::Main, ChartKind::Adx]);
        assert_eq!(ChartKind::DEFAULT, [ChartKind::Main, ChartKind::Adx]);
    }

    #[test]
    fn main_and_adx_request_ohlcv_history_and_live_updates() {
        let main = ChartKind::Main.data_request(50);
        assert_eq!(main.history_limit, 1_000);
        assert!(main.live);

        let adx = ChartKind::Adx.data_request(50);
        assert_eq!(adx.history_limit, 100);
        assert!(adx.live);
    }
}
