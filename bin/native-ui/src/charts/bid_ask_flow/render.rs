use eframe::egui::{self, Color32, Stroke};
use egui_plot::{
    Axis, HLine, HPlacement, HoverPosition, Line, LineStyle, MarkerShape, Plot, PlotBounds,
    PlotMemory, PlotPoints, Points, Polygon,
};

use crate::{
    charts::shared::{self, show_waiting},
    charts::{
        BidAskFlowCandle, BidAskFlowPattern, BidAskFlowPatternKind, ChartIndicatorData, ChartKind,
        IndicatorSnapshot,
    },
    market::ChartSnapshot,
    theme::{GRID, LIME},
};

const RED: Color32 = Color32::from_rgb(255, 0, 0);
const INITIAL_VISIBLE_BARS: usize = 200;
const BAR_WIDTH_RATIO: f64 = 0.62;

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
    let Some(ChartIndicatorData::BidAskFlow(data)) =
        indicator_snapshot.charts.get(&ChartKind::BidAskFlow)
    else {
        show_waiting(ui);
        return;
    };

    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("ASK").color(LIME).small());
        ui.label(egui::RichText::new("BID").color(RED).small());
        ui.separator();
        if let Some(candle) = data.candles.last() {
            let color = candle_color(candle);
            for (label, value, value_color) in [
                ("O", candle.open, color),
                ("H", candle.high, color),
                ("L", candle.low, color),
                ("C", candle.close, color),
                ("Ask", candle.ask_qty, LIME),
                ("Bid", candle.bid_qty, RED),
                ("Δ", candle.ask_qty - candle.bid_qty, color),
            ] {
                ui.label(egui::RichText::new(label).color(GRID).small());
                ui.label(
                    egui::RichText::new(format_quantity(value))
                        .color(value_color)
                        .monospace()
                        .small(),
                );
            }
        } else {
            ui.label(egui::RichText::new("Sin ticks válidos").color(GRID).small());
        }
    });

    let first_visible_bar = bars.len().saturating_sub(INITIAL_VISIBLE_BARS);
    let (x_min, x_max) = shared::x_bounds(
        &bars[first_visible_bar..],
        shared::timeframe_seconds(timeframe),
    );
    let half_bar_width = shared::timeframe_seconds(timeframe) * BAR_WIDTH_RATIO * 0.5;
    let inverted_axis_zoom = reverse_axis_zoom_drag(ui, feed_id, chart_id);

    Plot::new(("bid-ask-flow", feed_id, chart_id))
        .height(ui.available_height().max(120.0))
        .default_x_bounds(x_min, x_max)
        .auto_bounds(egui::Vec2b::new(false, true))
        .link_axis(
            egui::Id::NULL.with(("ohlcv-time-axis", feed_id)),
            egui::Vec2b::new(true, false),
        )
        .set_margin_fraction(egui::Vec2::new(0.05, 0.12))
        .grid_color(GRID)
        .y_axis_position(HPlacement::Right)
        .show_axes(egui::Vec2b::new(true, true))
        .show_x(true)
        .allow_zoom(egui::Vec2b::new(true, true))
        .allow_drag(egui::Vec2b::new(true, true))
        .allow_scroll(egui::Vec2b::new(true, true))
        .allow_axis_zoom_drag(false)
        .allow_boxed_zoom(false)
        .label_formatter(|position| match position {
            HoverPosition::NearDataPoint { plot_name, .. } if plot_name.starts_with("Patrón ") => {
                Some(plot_name.to_string())
            }
            _ => None,
        })
        .show(ui, |plot_ui| {
            if let Some((axis, bounds)) = inverted_axis_zoom {
                match axis {
                    Axis::X => plot_ui.set_plot_bounds_x(bounds.range_x()),
                    Axis::Y => plot_ui.set_plot_bounds_y(bounds.range_y()),
                }
            }

            plot_ui.hline(
                HLine::new("Cero", 0.0)
                    .color(GRID)
                    .style(LineStyle::dashed_dense())
                    .allow_hover(false),
            );

            let x_bounds = plot_ui.plot_bounds().range_x();
            let visible = shared::visible_range(&data.candles, &x_bounds, |candle| candle.time);
            for (index, candle) in data.candles[visible].iter().enumerate() {
                draw_candle(plot_ui, chart_id, index, candle, half_bar_width);
            }

            let visible_patterns =
                shared::visible_range(&data.patterns, &x_bounds, |pattern| pattern.time);
            for pattern in &data.patterns[visible_patterns] {
                draw_pattern(plot_ui, chart_id, pattern);
            }
        });
}

fn reverse_axis_zoom_drag(
    ui: &mut egui::Ui,
    feed_id: u64,
    chart_id: u64,
) -> Option<(Axis, PlotBounds)> {
    let plot_id = ui.make_persistent_id(egui::IdSalt::new(("bid-ask-flow", feed_id, chart_id)));
    let previous_transform = PlotMemory::load(ui.ctx(), plot_id)?.transform();
    let plot_rect = *previous_transform.frame();
    let available_rect = ui.available_rect_before_wrap();
    let chart_rect = egui::Rect::from_min_size(
        available_rect.min,
        egui::vec2(available_rect.width(), ui.available_height().max(120.0)),
    );
    let x_axis_rect = egui::Rect::from_min_max(
        egui::pos2(plot_rect.left(), plot_rect.bottom()),
        egui::pos2(plot_rect.right(), chart_rect.bottom()),
    );
    let y_axis_rect = egui::Rect::from_min_max(
        egui::pos2(plot_rect.right(), chart_rect.top()),
        egui::pos2(chart_rect.right(), plot_rect.bottom()),
    );
    let x_axis_response = ui
        .interact(
            x_axis_rect,
            ui.make_persistent_id(("bid-ask-flow-time-axis-zoom", feed_id, chart_id)),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let y_axis_response = ui
        .interact(
            y_axis_rect,
            ui.make_persistent_id(("bid-ask-flow-price-axis-zoom", feed_id, chart_id)),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeVertical);
    let press_origin = ui.input(|input| input.pointer.press_origin())?;
    let (axis, delta, center) = if x_axis_response.dragged_by(egui::PointerButton::Primary) {
        (
            Axis::X,
            x_axis_response.drag_delta().x,
            egui::pos2(press_origin.x, plot_rect.center().y),
        )
    } else if y_axis_response.dragged_by(egui::PointerButton::Primary) {
        (
            Axis::Y,
            y_axis_response.drag_delta().y,
            egui::pos2(plot_rect.center().x, press_origin.y),
        )
    } else {
        return None;
    };
    if delta == 0.0 {
        return None;
    }

    let zoom_factor = inverted_axis_zoom_factor(delta);
    let zoom = match axis {
        Axis::X => egui::vec2(zoom_factor, 1.0),
        Axis::Y => egui::vec2(1.0, zoom_factor),
    };
    let mut transform = previous_transform;
    transform.zoom(zoom, center);
    Some((axis, *transform.bounds()))
}

fn inverted_axis_zoom_factor(delta: f32) -> f32 {
    1.0 + (-0.02 * delta).clamp(-1.0, 1.0)
}

fn draw_pattern(plot_ui: &mut egui_plot::PlotUi<'_>, chart_id: u64, pattern: &BidAskFlowPattern) {
    let (label, shape, color) = match pattern.kind {
        BidAskFlowPatternKind::Bullish => ("alcista", MarkerShape::Up, LIME),
        BidAskFlowPatternKind::Bearish => ("bajista", MarkerShape::Down, RED),
        BidAskFlowPatternKind::Informational => ("informativo", MarkerShape::Diamond, GRID),
    };
    let name = format!("Patrón {label}\n{}", pattern.names.join(", "));

    plot_ui.points(
        Points::new(name, vec![[pattern.time, pattern.y]])
            .id((chart_id, pattern.time.to_bits(), pattern.kind))
            .shape(shape)
            .radius(5.0)
            .color(color),
    );
}

fn draw_candle(
    plot_ui: &mut egui_plot::PlotUi<'_>,
    chart_id: u64,
    index: usize,
    candle: &BidAskFlowCandle,
    half_bar_width: f64,
) {
    let color = candle_color(candle);
    plot_ui.line(
        Line::new(
            format!("bid-ask-flow-wick-{chart_id}-{index}"),
            PlotPoints::from(vec![[candle.time, candle.high], [candle.time, candle.low]]),
        )
        .color(color)
        .width(1.5)
        .allow_hover(false),
    );

    if candle.close == candle.open {
        plot_ui.line(
            Line::new(
                format!("bid-ask-flow-doji-{chart_id}-{index}"),
                PlotPoints::from(vec![
                    [candle.time - half_bar_width, candle.open],
                    [candle.time + half_bar_width, candle.open],
                ]),
            )
            .color(color)
            .width(2.0)
            .allow_hover(false),
        );
        return;
    }

    let body_low = candle.open.min(candle.close);
    let body_high = candle.open.max(candle.close);
    plot_ui.polygon(
        Polygon::new(
            format!("bid-ask-flow-candle-{chart_id}-{index}"),
            vec![
                [candle.time - half_bar_width, body_low],
                [candle.time + half_bar_width, body_low],
                [candle.time + half_bar_width, body_high],
                [candle.time - half_bar_width, body_high],
            ],
        )
        .fill_color(color)
        .stroke(Stroke::new(1.0, color))
        .allow_hover(false),
    );
}

fn candle_color(candle: &BidAskFlowCandle) -> Color32 {
    if candle.close >= candle.open {
        LIME
    } else {
        RED
    }
}

fn format_quantity(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }

    let mut raw = (0..=12)
        .find_map(|precision| {
            let candidate = format!("{value:.precision$}");
            (candidate.parse::<f64>().ok() == Some(value)).then_some(candidate)
        })
        .unwrap_or_else(|| format!("{value:.12}"));
    if raw.contains('.') {
        while raw.ends_with('0') {
            raw.pop();
        }
        if raw.ends_with('.') {
            raw.pop();
        }
    }
    let (sign, unsigned) = raw
        .strip_prefix('-')
        .map_or(("", raw.as_str()), |value| ("−", value));
    let (integer, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let mut grouped = String::with_capacity(integer.len() + integer.len() / 3);
    for (index, digit) in integer.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let grouped = grouped.chars().rev().collect::<String>();
    if fraction.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{fraction}")
    }
}

#[cfg(test)]
mod tests {
    use super::{format_quantity, inverted_axis_zoom_factor};

    #[test]
    fn vertical_axis_drag_zoom_direction_is_inverted() {
        assert!(inverted_axis_zoom_factor(10.0) < 1.0);
        assert!(inverted_axis_zoom_factor(-10.0) > 1.0);
    }

    #[test]
    fn quantity_format_keeps_precision_and_groups_large_values() {
        assert_eq!(format_quantity(1_234_567.8914), "1,234,567.8914");
        assert_eq!(format_quantity(12.0), "12");
        assert_eq!(format_quantity(f64::INFINITY), "—");
    }
}
