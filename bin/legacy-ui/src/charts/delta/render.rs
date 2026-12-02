use eframe::egui::{self, Color32, Vec2b};
use egui_plot::{HLine, HPlacement, Legend, Line, LineStyle, Plot, PlotPoints};

use crate::{
    charts::{
        BidAskDeltaPoint, ChartIndicatorData, ChartKind, IndicatorSnapshot,
        shared::{self, show_waiting},
    },
    market::ChartSnapshot,
    theme::{GRID, LIME},
};

const DELTA_COLOR: Color32 = Color32::from_rgb(0, 191, 255);
const BEARISH: Color32 = Color32::from_rgb(255, 0, 0);
const INITIAL_VISIBLE_BARS: usize = 200;

pub fn show(
    ui: &mut egui::Ui,
    chart_id: u64,
    feed_id: u64,
    timeframe: &str,
    snapshot: &ChartSnapshot,
    indicator_snapshot: &IndicatorSnapshot,
) {
    let bars = &snapshot.full_bars;
    if bars.is_empty() {
        show_waiting(ui);
        return;
    }

    let Some(ChartIndicatorData::Delta(data)) = indicator_snapshot.charts.get(&ChartKind::Delta)
    else {
        show_waiting(ui);
        return;
    };

    if let Some(latest) = data.points.last() {
        show_latest_values(ui, latest);
    }
    if data.points.is_empty() {
        ui.label(
            egui::RichText::new("Sin Bars con ticks válidos de Bid/Ask")
                .color(GRID)
                .small(),
        );
        return;
    }

    let first_visible_bar = bars.len().saturating_sub(INITIAL_VISIBLE_BARS);
    let (x_min, x_max) = shared::x_bounds(
        &bars[first_visible_bar..],
        shared::timeframe_seconds(timeframe),
    );
    Plot::new(("bid-ask-delta", feed_id, chart_id))
        .height(ui.available_height().max(120.0))
        .default_x_bounds(x_min, x_max)
        .auto_bounds(Vec2b::new(false, true))
        .link_axis(
            egui::Id::NULL.with(("ohlcv-time-axis", feed_id)),
            Vec2b::new(true, false),
        )
        .set_margin_fraction(egui::Vec2::new(0.05, 0.12))
        .grid_color(GRID)
        .y_axis_position(HPlacement::Right)
        .show_axes(Vec2b::new(true, true))
        .show_x(true)
        .allow_zoom(Vec2b::new(true, true))
        .allow_drag(Vec2b::new(true, true))
        .allow_scroll(Vec2b::new(true, true))
        .allow_axis_zoom_drag(false)
        .allow_boxed_zoom(false)
        .legend(Legend::default())
        .show(ui, |plot_ui| {
            plot_ui.hline(
                HLine::new("Equilibrio · 0", 0.0)
                    .color(GRID)
                    .style(LineStyle::dashed_dense())
                    .allow_hover(false),
            );

            let x_bounds = plot_ui.plot_bounds().range_x();
            let visible = shared::visible_range(&data.points, &x_bounds, |point| point.time);
            let points = data.points[visible]
                .iter()
                .map(|point| [point.time, point.delta])
                .collect::<Vec<_>>();
            if !points.is_empty() {
                plot_ui.line(
                    Line::new("Delta · Ask − Bid", PlotPoints::from(points))
                        .color(DELTA_COLOR)
                        .width(2.0),
                );
            }
        });
}

fn show_latest_values(ui: &mut egui::Ui, data: &BidAskDeltaPoint) {
    let delta_color = if data.delta >= 0.0 { LIME } else { BEARISH };
    ui.horizontal(|ui| {
        for (label, value, color) in [
            ("Ask", data.ask_qty, LIME),
            ("Bid", data.bid_qty, GRID),
            ("Δ", data.delta, delta_color),
        ] {
            ui.label(egui::RichText::new(label).color(GRID).small());
            ui.label(
                egui::RichText::new(format_quantity(value))
                    .color(color)
                    .monospace()
                    .small(),
            );
        }
    });
}

fn format_quantity(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }

    let mut formatted = format!("{value:.12}");
    if formatted.contains('.') {
        while formatted.ends_with('0') {
            formatted.pop();
        }
        if formatted.ends_with('.') {
            formatted.pop();
        }
    }
    formatted
}
