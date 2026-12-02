use eframe::egui::{self, Color32, Shape, Stroke};
use egui_plot::{
    Axis, HPlacement, Line, LineStyle, MarkerShape, Plot, PlotBounds, PlotGeometry, PlotItem,
    PlotItemBase, PlotMemory, PlotPoint, PlotPoints, PlotTransform, Points, Polygon, Text,
};

use std::ops::RangeInclusive;

use crate::{
    app_log::AppLogger,
    charts::shared::{self, show_waiting},
    charts::{ChartIndicatorData, ChartKind, IndicatorSnapshot, ReversalSide},
    market::ChartSnapshot,
    theme::{EMA_55, EMA_200, GRID, LIME, VOLUME},
};

use super::{INITIAL_VISIBLE_BARS, indicators};

const REVERSAL_BAND: Color32 = Color32::from_rgb(255, 215, 0);
const REVERSAL_BEAR: Color32 = Color32::from_rgb(255, 0, 0);
const REVERSAL_RSI: Color32 = Color32::from_rgb(147, 112, 219);
const VOLUME_BAR: Color32 = Color32::from_gray(128);
const VOLUME_HEIGHT_FRACTION: f32 = 0.18 * 0.92;

struct VolumeBar {
    time: f64,
    volume: f64,
}

struct VolumeHistogram {
    base: PlotItemBase,
    bars: Vec<VolumeBar>,
    max_volume: f64,
    half_bar_width: f64,
    color: Color32,
}

impl PlotItem for VolumeHistogram {
    fn shapes(&self, _ui: &egui::Ui, transform: &PlotTransform, shapes: &mut Vec<Shape>) {
        let frame = transform.frame();
        if frame.height() <= 0.0 || self.max_volume <= 0.0 {
            return;
        }

        for bar in &self.bars {
            if bar.volume <= 0.0 {
                continue;
            }

            let left = transform.position_from_point_x(bar.time - self.half_bar_width);
            let right = transform.position_from_point_x(bar.time + self.half_bar_width);
            let top = frame.bottom()
                - frame.height() * VOLUME_HEIGHT_FRACTION * (bar.volume / self.max_volume) as f32;
            shapes.push(Shape::convex_polygon(
                vec![
                    egui::pos2(left, frame.bottom()),
                    egui::pos2(right, frame.bottom()),
                    egui::pos2(right, top),
                    egui::pos2(left, top),
                ],
                self.color,
                Stroke::NONE,
            ));
        }
    }

    fn initialize(&mut self, _x_range: RangeInclusive<f64>) {}

    fn color(&self) -> Color32 {
        self.color
    }

    fn geometry(&self) -> PlotGeometry<'_> {
        PlotGeometry::None
    }

    fn bounds(&self) -> PlotBounds {
        PlotBounds::NOTHING
    }

    fn base(&self) -> &PlotItemBase {
        &self.base
    }

    fn base_mut(&mut self) -> &mut PlotItemBase {
        &mut self.base
    }

    fn allow_hover(&self) -> bool {
        false
    }
}

pub fn show(
    ui: &mut egui::Ui,
    chart_id: u64,
    feed_id: u64,
    feed: &str,
    timeframe: &str,
    snapshot: &ChartSnapshot,
    indicator_snapshot: &IndicatorSnapshot,
    logger: &AppLogger,
) {
    let bars = &snapshot.bars;
    if bars.is_empty() {
        show_waiting(ui);
        return;
    }
    let live_bar = bars.last().filter(|bar| !bar.is_final);

    let main_indicators = (indicator_snapshot.source_generation <= snapshot.generation)
        .then(|| indicator_snapshot.charts.get(&ChartKind::Main))
        .flatten()
        .and_then(|data| match data {
            ChartIndicatorData::Main(main) => Some(main),
            ChartIndicatorData::Adx(_) => None,
        });
    let interval = shared::timeframe_seconds(timeframe);
    let fit_to_content = ui
        .horizontal(|ui| {
            ui.label(egui::RichText::new("VOL").color(VOLUME).small().strong());
            ui.label(egui::RichText::new("EMA 55").color(EMA_55).small());
            ui.label(egui::RichText::new("EMA 200").color(EMA_200).small());
            ui.label(
                egui::RichText::new("REV · ATR 55 ×4")
                    .color(REVERSAL_BAND)
                    .small(),
            );
            if let Some(rsi) = main_indicators
                .and_then(|main| main.reversal.points.last())
                .and_then(|point| point.rsi)
            {
                ui.label(
                    egui::RichText::new(format!("RSI 20 · {rsi:.1}"))
                        .color(REVERSAL_RSI)
                        .small(),
                );
            }
            if let Some(bar) = live_bar {
                let price_color = if bar.candle.is_bullish() {
                    LIME
                } else {
                    REVERSAL_BEAR
                };
                ui.label(
                    egui::RichText::new(format!("LIVE · {}", format_live_price(bar.candle.close)))
                        .color(price_color)
                        .small()
                        .strong()
                        .monospace(),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.button("Ajustar vista")
                    .on_hover_text("Mostrar todo el historial cargado y ajustar la escala")
                    .clicked()
            })
            .inner
        })
        .inner;
    if fit_to_content {
        logger.info(
            Some(feed.to_owned()),
            "Vista del gráfico ajustada al historial cargado",
        );
    }

    let first_visible_bar = bars.len().saturating_sub(INITIAL_VISIBLE_BARS);
    let initial_visible_bars = &bars[first_visible_bar..];
    let (x_min, x_max) = shared::x_bounds(initial_visible_bars, interval);
    let (all_x_min, all_x_max) = shared::x_bounds(bars, interval);
    let x_link = egui::Id::NULL.with(("ohlcv-time-axis", feed_id));
    let half_bar_width = interval * 0.24;
    let inverted_axis_zoom = if fit_to_content {
        None
    } else {
        reverse_axis_zoom_drag(ui, feed_id, chart_id)
    };

    let (x_min, x_max) = if fit_to_content {
        (all_x_min, all_x_max)
    } else {
        (x_min, x_max)
    };
    let mut plot = Plot::new(("ohlcv-main", feed_id, chart_id))
        .height(ui.available_height().max(120.0))
        .default_x_bounds(x_min, x_max)
        .auto_bounds(egui::Vec2b::new(false, true))
        .link_axis(x_link, egui::Vec2b::new(true, false))
        .set_margin_fraction(egui::Vec2::new(0.05, 0.12))
        .grid_color(GRID.linear_multiply(0.1))
        .y_axis_position(HPlacement::Right)
        .show_axes(egui::Vec2b::new(true, true))
        .show_x(true)
        .allow_zoom(egui::Vec2b::new(true, true))
        .allow_drag(egui::Vec2b::new(true, true))
        .allow_scroll(egui::Vec2b::new(true, true))
        .allow_axis_zoom_drag(false)
        .allow_boxed_zoom(false);
    if fit_to_content {
        plot = plot.reset();
    }
    plot.show(ui, |plot_ui| {
        if let Some((axis, bounds)) = inverted_axis_zoom {
            match axis {
                Axis::X => plot_ui.set_plot_bounds_x(bounds.range_x()),
                Axis::Y => plot_ui.set_plot_bounds_y(bounds.range_y()),
            }
        }

        let bounds = plot_ui.plot_bounds();
        let x_bounds = bounds.range_x();
        let visible_bar_range = shared::visible_range(bars, &x_bounds, |bar| {
            bar.candle.timestamp_ms as f64 / 1_000.0
        });
        let visible_bars = &bars[visible_bar_range];
        let max_volume = visible_bars
            .iter()
            .map(|bar| bar.candle.volume)
            .fold(0.0, f64::max);

        // Draw volume against the plot frame instead of the price scale, so
        // zooming or panning prices cannot move the histogram away from bottom.
        if max_volume > 0.0 {
            plot_ui.add(VolumeHistogram {
                base: PlotItemBase::new(format!("volume-{chart_id}")),
                bars: visible_bars
                    .iter()
                    .map(|bar| VolumeBar {
                        time: bar.candle.timestamp_ms as f64 / 1_000.0,
                        volume: bar.candle.volume,
                    })
                    .collect(),
                max_volume,
                half_bar_width,
                color: VOLUME_BAR.linear_multiply(0.25),
            });
        }

        for (index, bar) in visible_bars.iter().enumerate() {
            let candle = bar.candle;
            let x = candle.timestamp_ms as f64 / 1_000.0;
            let body_color = if candle.is_bullish() {
                Color32::BLACK
            } else {
                Color32::WHITE
            };
            let body_low = candle.open.min(candle.close);
            let body_high = candle.open.max(candle.close);
            let body_height = (body_high - body_low).max(candle.open.abs() * 0.000002);
            let body_low = (body_low + body_high - body_height) * 0.5;
            let body_high = body_low + body_height;

            plot_ui.line(
                Line::new(
                    format!("wick-{chart_id}-{index}"),
                    PlotPoints::from(vec![[x, candle.low], [x, candle.high]]),
                )
                .color(LIME)
                .width(1.2)
                .allow_hover(false),
            );

            plot_ui.polygon(
                Polygon::new(
                    format!("candle-{chart_id}-{index}"),
                    vec![
                        [x - half_bar_width, body_low],
                        [x + half_bar_width, body_low],
                        [x + half_bar_width, body_high],
                        [x - half_bar_width, body_high],
                    ],
                )
                .fill_color(body_color)
                .stroke(Stroke::new(1.0, LIME))
                .allow_hover(false),
            );
        }

        // Keep the last completed indicator snapshot visible while the worker
        // calculates the newer market generation. Hiding these overlays during
        // that interval makes the chart flicker on every live update.
        if let Some(main_indicators) = main_indicators {
            for (period, color, width, source_points) in [
                (
                    indicators::EMA_55_PERIOD,
                    EMA_55,
                    1.8,
                    main_indicators.ema_55.as_ref(),
                ),
                (
                    indicators::EMA_200_PERIOD,
                    EMA_200,
                    3.0,
                    main_indicators.ema_200.as_ref(),
                ),
            ] {
                let visible_point_range =
                    shared::visible_range(source_points, &x_bounds, |point| point[0]);
                let points = &source_points[visible_point_range];
                if points.is_empty() {
                    continue;
                }
                plot_ui.line(
                    Line::new(format!("EMA {period}"), PlotPoints::from(points.to_vec()))
                        .color(color)
                        .width(width)
                        .allow_hover(false),
                );
            }

            let reversal = &main_indicators.reversal;
            let visible_point_range =
                shared::visible_range(&reversal.points, &x_bounds, |point| point.time);
            let visible_points = &reversal.points[visible_point_range];
            for (name, color, upper) in [
                ("Reversal banda superior", REVERSAL_BAND, true),
                ("Reversal banda inferior", REVERSAL_BAND, false),
            ] {
                let points = visible_points
                    .iter()
                    .filter_map(|point| {
                        let value = if upper {
                            point.upper_band
                        } else {
                            point.lower_band
                        }?;
                        Some([point.time, value])
                    })
                    .collect::<Vec<_>>();
                if !points.is_empty() {
                    plot_ui.line(
                        Line::new(name, PlotPoints::from(points))
                            .color(color)
                            .width(1.0)
                            .allow_hover(false),
                    );
                }
            }

            let bullish_entries = visible_points
                .iter()
                .filter(|point| point.bull_entry)
                .map(|point| [point.time, point.low])
                .collect::<Vec<_>>();
            if !bullish_entries.is_empty() {
                plot_ui.points(
                    Points::new("Reversal alcista", PlotPoints::from(bullish_entries))
                        .shape(MarkerShape::Up)
                        .radius(8.0)
                        .color(REVERSAL_BAND),
                );
            }
            let bearish_entries = visible_points
                .iter()
                .filter(|point| point.bear_entry)
                .map(|point| [point.time, point.high])
                .collect::<Vec<_>>();
            if !bearish_entries.is_empty() {
                plot_ui.points(
                    Points::new("Reversal bajista", PlotPoints::from(bearish_entries))
                        .shape(MarkerShape::Down)
                        .radius(8.0)
                        .color(REVERSAL_BAND),
                );
            }

            let last_time = bars
                .last()
                .map(|bar| bar.candle.timestamp_ms as f64 / 1_000.0)
                .unwrap_or_default();
            for (trade_index, trade) in reversal.trades.iter().enumerate() {
                let end_time = trade.exit_time.unwrap_or(last_time + half_bar_width);
                if let Some(point) = visible_points
                    .iter()
                    .find(|point| point.time == trade.entry_time)
                {
                    let (direction, label_position, anchor) = match trade.side {
                        ReversalSide::Bull => {
                            let offset = (point.high - point.low)
                                .max(point.low.abs() * 0.0001)
                                .max(1e-9);
                            (
                                "ALCISTA",
                                PlotPoint::new(point.time, point.low - offset),
                                egui::Align2::CENTER_TOP,
                            )
                        }
                        ReversalSide::Bear => {
                            let offset = (point.high - point.low)
                                .max(point.high.abs() * 0.0001)
                                .max(1e-9);
                            (
                                "BAJISTA",
                                PlotPoint::new(point.time, point.high + offset),
                                egui::Align2::CENTER_BOTTOM,
                            )
                        }
                    };
                    let rsi = trade
                        .rsi
                        .map_or_else(|| "—".to_owned(), |value| format!("{value:.1}"));
                    let stop = trade
                        .stop
                        .map_or_else(|| "—".to_owned(), |value| value.to_string());
                    let mut label = format!(
                        "{direction} · RSI {rsi} (bucket {})\nEntrada {} · TP {} · SL {stop}",
                        trade.rsi_bucket, trade.entry_price, trade.target,
                    );
                    if let Some(probability) = trade.win_probability_pct {
                        label.push_str(&format!("\nProb. histórica {probability}%"));
                    }
                    if let Some(is_win) = trade.is_win {
                        label.push_str(if is_win {
                            "\nResultado: ganada"
                        } else {
                            "\nResultado: perdida"
                        });
                    }
                    plot_ui.text(
                        Text::new(
                            format!("reversal-signal-info-{chart_id}-{trade_index}"),
                            label_position,
                            label,
                        )
                        .color(Color32::WHITE)
                        .anchor(anchor),
                    );
                }
                if end_time < *x_bounds.start() || trade.entry_time > *x_bounds.end() {
                    continue;
                }
                let target_color = VOLUME;
                plot_ui.line(
                    Line::new(
                        format!("reversal-target-{chart_id}-{trade_index}"),
                        PlotPoints::from(vec![
                            [trade.entry_time, trade.target],
                            [end_time, trade.target],
                        ]),
                    )
                    .color(target_color)
                    .width(1.0)
                    .style(LineStyle::dashed_dense())
                    .allow_hover(false),
                );
                if let Some(stop) = trade.stop {
                    plot_ui.line(
                        Line::new(
                            format!("reversal-stop-{chart_id}-{trade_index}"),
                            PlotPoints::from(vec![[trade.entry_time, stop], [end_time, stop]]),
                        )
                        .color(REVERSAL_BEAR)
                        .width(1.0)
                        .style(LineStyle::dashed_dense())
                        .allow_hover(false),
                    );
                }
            }
        }
    });
}

fn format_live_price(price: f64) -> String {
    format!("{price:.10}")
}

fn inverted_axis_zoom_factor(delta: f32) -> f32 {
    1.0 + (-0.02 * delta).clamp(-1.0, 1.0)
}

/// `egui_plot` doesn't expose an option to reverse axis-drag zoom, so handle
/// the two scale hit areas with the same behavior and an inverted delta.
fn reverse_axis_zoom_drag(
    ui: &mut egui::Ui,
    feed_id: u64,
    chart_id: u64,
) -> Option<(Axis, egui_plot::PlotBounds)> {
    let plot_id = ui.make_persistent_id(egui::IdSalt::new(("ohlcv-main", feed_id, chart_id)));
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
            ui.make_persistent_id(("ohlcv-time-axis-zoom", feed_id, chart_id)),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let y_axis_response = ui
        .interact(
            y_axis_rect,
            ui.make_persistent_id(("ohlcv-price-axis-zoom", feed_id, chart_id)),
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

#[cfg(test)]
mod tests {
    use super::{format_live_price, inverted_axis_zoom_factor};

    #[test]
    fn live_price_format_keeps_trailing_and_leading_zeroes() {
        assert_eq!(format_live_price(123.45), "123.4500000000");
        assert_eq!(format_live_price(0.0000123), "0.0000123000");
        assert_eq!(format_live_price(0.0), "0.0000000000");
    }

    #[test]
    fn axis_drag_zoom_direction_is_inverted() {
        assert!(inverted_axis_zoom_factor(10.0) < 1.0);
        assert!(inverted_axis_zoom_factor(-10.0) > 1.0);
    }
}
