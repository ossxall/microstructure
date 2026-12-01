use eframe::egui::{self, Color32, Stroke};
use egui_plot::{
    Axis, HLine, HPlacement, HoverPosition, Line, LineStyle, MarkerShape, Plot, PlotBounds,
    PlotMemory, PlotPoints, Points, Polygon,
};

use crate::{
    app_log::AppLogger,
    charts::shared::{self, show_waiting},
    charts::{
        BidAskFlowCandle, BidAskFlowOscillatorPoint, BidAskFlowPattern, BidAskFlowPatternKind,
        ChartIndicatorData, ChartKind, IndicatorSnapshot,
    },
    market::ChartSnapshot,
    theme::{GRID, LIME},
};

const RED: Color32 = Color32::from_rgb(255, 0, 0);
const OSCILLATOR_COLOR: Color32 = Color32::from_rgb(147, 112, 219);
const INITIAL_VISIBLE_BARS: usize = 200;
const BAR_WIDTH_RATIO: f64 = 0.62;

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
    let settings_id = ui.make_persistent_id(egui::IdSalt::new((
        "bid-ask-flow-settings",
        feed_id,
        chart_id,
    )));
    let oscillator_id = settings_id.with("oscillator");
    let mut show_oscillator = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(oscillator_id))
        .unwrap_or(false);
    ui.horizontal_wrapped(|ui| {
        let cumulative = ui.selectable_label(!show_oscillator, "Cumulativo");
        if cumulative.clicked() && show_oscillator {
            show_oscillator = false;
            logger.info(
                Some(feed.to_owned()),
                format!("Flujo Bid/Ask #{chart_id}: vista acumulativa activada"),
            );
        }
        let oscillator = ui
            .selectable_label(show_oscillator, "Oscilador 0–100")
            .on_hover_text(format!(
                "Participación Ask en el volumen total de las últimas {} barras. \
                 50 = equilibrio; 80 = Ask dominante; 20 = Bid dominante.",
                super::OSCILLATOR_LOOKBACK_BARS
            ));
        if oscillator.clicked() && !show_oscillator {
            show_oscillator = true;
            logger.info(
                Some(feed.to_owned()),
                format!("Flujo Bid/Ask #{chart_id}: oscilador Ask/Bid activado"),
            );
        }
        if show_oscillator {
            ui.separator();
            ui.label(
                egui::RichText::new(format!(
                    "ASK / (ASK + BID) · {} barras",
                    super::OSCILLATOR_LOOKBACK_BARS
                ))
                .color(GRID)
                .small(),
            );
            if let Some(value) = data.oscillator.last().and_then(|point| point.value) {
                ui.label(
                    egui::RichText::new(format!("{value:.1}%"))
                        .color(OSCILLATOR_COLOR)
                        .monospace()
                        .small(),
                );
            } else {
                ui.label(egui::RichText::new("Sin volumen").color(GRID).small());
            }
        }
    });
    ui.ctx()
        .data_mut(|data| data.insert_temp(oscillator_id, show_oscillator));
    if show_oscillator {
        show_oscillator_plot(ui, feed_id, chart_id, timeframe, bars, &data.oscillator);
        return;
    }

    let mut show_heikin_ashi = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(settings_id))
        .unwrap_or(false);
    let mut heikin_ashi_candles = None;

    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("ASK").color(LIME).small());
        ui.label(egui::RichText::new("BID").color(RED).small());
        ui.separator();
        let toggle = ui
            .selectable_label(show_heikin_ashi, "Heikin Ashi")
            .on_hover_text("Mostrar el flujo acumulado como velas Heikin Ashi");
        if toggle.clicked() {
            show_heikin_ashi = !show_heikin_ashi;
            logger.info(
                Some(feed.to_owned()),
                format!(
                    "Flujo Bid/Ask #{chart_id}: vista Heikin Ashi {}",
                    if show_heikin_ashi {
                        "activada"
                    } else {
                        "desactivada"
                    }
                ),
            );
        }
        heikin_ashi_candles = show_heikin_ashi.then(|| heikin_ashi(&data.candles));
        let displayed_candles = heikin_ashi_candles.as_deref().unwrap_or(&data.candles);
        if let Some(candle) = displayed_candles.last() {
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
    ui.ctx()
        .data_mut(|data| data.insert_temp(settings_id, show_heikin_ashi));

    let displayed_candles = heikin_ashi_candles.as_deref().unwrap_or(&data.candles);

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
            let visible = shared::visible_range(displayed_candles, &x_bounds, |candle| candle.time);
            for (index, candle) in displayed_candles[visible].iter().enumerate() {
                draw_candle(plot_ui, chart_id, index, candle, half_bar_width);
            }

            let visible_patterns =
                shared::visible_range(&data.patterns, &x_bounds, |pattern| pattern.time);
            for pattern in &data.patterns[visible_patterns] {
                let y = if show_heikin_ashi {
                    pattern_display_y(pattern, &data.candles, displayed_candles)
                } else {
                    pattern.y
                };
                draw_pattern(plot_ui, chart_id, pattern, y);
            }
        });
}

fn show_oscillator_plot(
    ui: &mut egui::Ui,
    feed_id: u64,
    chart_id: u64,
    timeframe: &str,
    bars: &[crate::market::BarSnapshot],
    oscillator: &[BidAskFlowOscillatorPoint],
) {
    let first_visible_bar = bars.len().saturating_sub(INITIAL_VISIBLE_BARS);
    let (x_min, x_max) = shared::x_bounds(
        &bars[first_visible_bar..],
        shared::timeframe_seconds(timeframe),
    );

    Plot::new(("bid-ask-flow-oscillator", feed_id, chart_id))
        .height(ui.available_height().max(120.0))
        .default_x_bounds(x_min, x_max)
        .default_y_bounds(0.0, 100.0)
        .auto_bounds(egui::Vec2b::new(false, false))
        .link_axis(
            egui::Id::NULL.with(("ohlcv-time-axis", feed_id)),
            egui::Vec2b::new(true, false),
        )
        .set_margin_fraction(egui::Vec2::new(0.05, 0.12))
        .grid_color(GRID)
        .y_axis_position(HPlacement::Right)
        .show_axes(egui::Vec2b::new(true, true))
        .show_x(true)
        .allow_zoom(egui::Vec2b::new(true, false))
        .allow_drag(egui::Vec2b::new(true, false))
        .allow_scroll(egui::Vec2b::new(true, false))
        .allow_axis_zoom_drag(false)
        .allow_boxed_zoom(false)
        .show(ui, |plot_ui| {
            for (name, level, style) in [
                ("Presión vendedora · 20", 20.0, LineStyle::dashed_dense()),
                ("Equilibrio · 50", 50.0, LineStyle::dotted_dense()),
                ("Presión compradora · 80", 80.0, LineStyle::dashed_dense()),
            ] {
                plot_ui.hline(
                    HLine::new(name, level)
                        .color(GRID)
                        .style(style)
                        .allow_hover(false),
                );
            }

            let x_bounds = plot_ui.plot_bounds().range_x();
            let visible = shared::visible_range(oscillator, &x_bounds, |point| point.time);
            draw_oscillator(plot_ui, chart_id, &oscillator[visible]);
        });
}

fn draw_oscillator(
    plot_ui: &mut egui_plot::PlotUi<'_>,
    chart_id: u64,
    points: &[BidAskFlowOscillatorPoint],
) {
    let mut segment = Vec::new();
    let mut segment_index = 0;
    for point in points {
        if let Some(value) = point.value.filter(|value| value.is_finite()) {
            segment.push([point.time, value]);
        } else {
            add_oscillator_segment(plot_ui, chart_id, segment_index, &mut segment);
            segment_index += 1;
        }
    }
    add_oscillator_segment(plot_ui, chart_id, segment_index, &mut segment);
}

fn add_oscillator_segment(
    plot_ui: &mut egui_plot::PlotUi<'_>,
    chart_id: u64,
    segment_index: usize,
    segment: &mut Vec<[f64; 2]>,
) {
    if segment.len() == 1 {
        plot_ui.points(
            Points::new(
                format!("bid-ask-flow-oscillator-{chart_id}-{segment_index}"),
                std::mem::take(segment),
            )
            .radius(2.5)
            .color(OSCILLATOR_COLOR)
            .allow_hover(false),
        );
    } else if !segment.is_empty() {
        plot_ui.line(
            Line::new(
                format!("bid-ask-flow-oscillator-{chart_id}-{segment_index}"),
                std::mem::take(segment),
            )
            .color(OSCILLATOR_COLOR)
            .width(2.0)
            .allow_hover(false),
        );
    }
}

fn heikin_ashi(candles: &[BidAskFlowCandle]) -> Vec<BidAskFlowCandle> {
    let mut previous_open = 0.0;
    let mut previous_close = 0.0;

    candles
        .iter()
        .enumerate()
        .map(|(index, candle)| {
            let close = (candle.open + candle.high + candle.low + candle.close) / 4.0;
            let open = if index == 0 {
                (candle.open + candle.close) / 2.0
            } else {
                (previous_open + previous_close) / 2.0
            };
            let transformed = BidAskFlowCandle {
                time: candle.time,
                open,
                high: candle.high.max(open).max(close),
                low: candle.low.min(open).min(close),
                close,
                ask_qty: candle.ask_qty,
                bid_qty: candle.bid_qty,
            };
            previous_open = open;
            previous_close = close;
            transformed
        })
        .collect()
}

fn pattern_display_y(
    pattern: &BidAskFlowPattern,
    source: &[BidAskFlowCandle],
    displayed: &[BidAskFlowCandle],
) -> f64 {
    let index = source.partition_point(|candle| candle.time < pattern.time);
    let (Some(source), Some(displayed)) = (source.get(index), displayed.get(index)) else {
        return pattern.y;
    };
    if pattern.y <= source.low {
        displayed.low - (source.low - pattern.y)
    } else if pattern.y >= source.high {
        displayed.high + (pattern.y - source.high)
    } else {
        pattern.y
    }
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

fn draw_pattern(
    plot_ui: &mut egui_plot::PlotUi<'_>,
    chart_id: u64,
    pattern: &BidAskFlowPattern,
    y: f64,
) {
    let (label, shape, color) = match pattern.kind {
        BidAskFlowPatternKind::Bullish => ("alcista", MarkerShape::Up, LIME),
        BidAskFlowPatternKind::Bearish => ("bajista", MarkerShape::Down, RED),
        BidAskFlowPatternKind::Informational => ("informativo", MarkerShape::Diamond, GRID),
    };
    let name = format!("Patrón {label}\n{}", pattern.names.join(", "));

    plot_ui.points(
        Points::new(name, vec![[pattern.time, y]])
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
    use crate::charts::{BidAskFlowCandle, BidAskFlowPattern, BidAskFlowPatternKind};

    use super::{format_quantity, heikin_ashi, inverted_axis_zoom_factor, pattern_display_y};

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

    #[test]
    fn heikin_ashi_transforms_flow_ohlc_and_preserves_quantities() {
        let candles = [
            BidAskFlowCandle {
                time: 1.0,
                open: 0.0,
                high: 4.0,
                low: 0.0,
                close: 4.0,
                ask_qty: 5.0,
                bid_qty: 1.0,
            },
            BidAskFlowCandle {
                time: 2.0,
                open: 4.0,
                high: 8.0,
                low: 2.0,
                close: 6.0,
                ask_qty: 3.0,
                bid_qty: 2.0,
            },
        ];

        let transformed = heikin_ashi(&candles);

        assert_eq!(transformed[0].open, 2.0);
        assert_eq!(transformed[0].close, 2.0);
        assert_eq!(transformed[0].high, 4.0);
        assert_eq!(transformed[0].low, 0.0);
        assert_eq!(transformed[1].open, 2.0);
        assert_eq!(transformed[1].close, 5.0);
        assert_eq!(transformed[1].high, 8.0);
        assert_eq!(transformed[1].low, 2.0);
        assert_eq!(transformed[1].ask_qty, candles[1].ask_qty);
        assert_eq!(transformed[1].bid_qty, candles[1].bid_qty);
    }

    #[test]
    fn pattern_markers_follow_heikin_ashi_extremes() {
        let source = [BidAskFlowCandle {
            time: 1.0,
            open: 1.0,
            high: 4.0,
            low: 0.0,
            close: 3.0,
            ask_qty: 0.0,
            bid_qty: 0.0,
        }];
        let displayed = [BidAskFlowCandle {
            high: 5.0,
            low: -1.0,
            ..source[0]
        }];
        let pattern = BidAskFlowPattern {
            time: 1.0,
            y: -2.0,
            kind: BidAskFlowPatternKind::Bullish,
            names: Vec::new().into(),
        };

        assert_eq!(pattern_display_y(&pattern, &source, &displayed), -3.0);
    }
}
