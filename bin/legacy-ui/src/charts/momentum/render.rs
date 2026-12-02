use eframe::egui::{self, Color32, Vec2b};
use egui_plot::{
    Axis, HLine, HPlacement, Legend, Line, LineStyle, MarkerShape, Plot, PlotBounds, PlotMemory,
    PlotPoints, Points,
};

use crate::{
    charts::shared::{self, show_waiting},
    charts::{ChartIndicatorData, ChartKind, IndicatorSnapshot, MomentumPoint},
    market::ChartSnapshot,
    theme::{GRID, LIME, TEXT},
};

use super::WARMUP_BARS;

const BEARISH: Color32 = Color32::from_rgb(255, 0, 0);
const DOUBTFUL: Color32 = Color32::from_rgb(255, 165, 0);
const SPREAD_COLOR: Color32 = Color32::from_rgb(0, 191, 255);
const INITIAL_VISIBLE_BARS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Bullish,
    Bearish,
    Neutral,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct MomentumReading {
    time: f64,
    spread: f64,
    direction: Direction,
}

#[derive(Debug, Default, PartialEq)]
struct MomentumPlot {
    spread: Vec<[f64; 2]>,
    bullish_crosses: Vec<[f64; 2]>,
    bearish_crosses: Vec<[f64; 2]>,
    latest: Option<MomentumReading>,
}

pub fn show(
    ui: &mut egui::Ui,
    chart_id: u64,
    feed_id: u64,
    timeframe: &str,
    snapshot: &ChartSnapshot,
    indicator_snapshot: &IndicatorSnapshot,
) {
    let momentum_data = match indicator_snapshot.charts.get(&ChartKind::Momentum) {
        Some(ChartIndicatorData::Momentum(indicators)) => Some(indicators),
        _ => None,
    };

    let bars = &snapshot.full_bars;
    if bars.is_empty() {
        show_waiting(ui);
        return;
    }

    let Some(indicators) = momentum_data else {
        show_waiting(ui);
        return;
    };

    if let Some(error) = &indicators.error {
        ui.colored_label(DOUBTFUL, format!("No se pudo calcular Momentum: {error}"));
        return;
    }

    let momentum = build_momentum_plot(&indicators.points);
    let doubtful_count = indicators
        .points
        .iter()
        .filter(|point| point.doubtful)
        .count();
    show_current_signal(ui, momentum.latest, doubtful_count);

    if momentum.spread.is_empty() {
        ui.label(
            egui::RichText::new(format!(
                "Calentando Momentum: {} / {} barras",
                bars.len().min(WARMUP_BARS),
                WARMUP_BARS + 1
            ))
            .color(DOUBTFUL)
            .small(),
        );
    }

    let first_visible_bar = bars.len().saturating_sub(INITIAL_VISIBLE_BARS);
    let (x_min, x_max) = shared::x_bounds(
        &bars[first_visible_bar..],
        shared::timeframe_seconds(timeframe),
    );
    let inverted_axis_zoom = reverse_axis_zoom_drag(ui, feed_id, chart_id);

    Plot::new(("momentum-cross", feed_id, chart_id))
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
            if let Some((axis, bounds)) = inverted_axis_zoom {
                match axis {
                    Axis::X => plot_ui.set_plot_bounds_x(bounds.range_x()),
                    Axis::Y => plot_ui.set_plot_bounds_y(bounds.range_y()),
                }
            }

            plot_ui.hline(
                HLine::new("Equilibrio · cruce 0", 0.0)
                    .color(GRID)
                    .style(LineStyle::dotted_dense())
                    .allow_hover(false),
            );
            if !momentum.spread.is_empty() {
                plot_ui.line(
                    Line::new(
                        "Diferencial · alcista − bajista",
                        PlotPoints::from(momentum.spread.clone()),
                    )
                    .color(SPREAD_COLOR)
                    .width(2.0)
                    .allow_hover(false),
                );
            }
            if !momentum.bullish_crosses.is_empty() {
                plot_ui.points(
                    Points::new(
                        "Cruce alcista",
                        PlotPoints::from(momentum.bullish_crosses.clone()),
                    )
                    .shape(MarkerShape::Up)
                    .color(LIME)
                    .radius(5.0),
                );
            }
            if !momentum.bearish_crosses.is_empty() {
                plot_ui.points(
                    Points::new(
                        "Cruce bajista",
                        PlotPoints::from(momentum.bearish_crosses.clone()),
                    )
                    .shape(MarkerShape::Down)
                    .color(BEARISH)
                    .radius(5.0),
                );
            }
            if let Some(latest) = momentum.latest {
                let (name, shape, color) = match latest.direction {
                    Direction::Bullish => ("Ahora · alcista", MarkerShape::Up, LIME),
                    Direction::Bearish => ("Ahora · bajista", MarkerShape::Down, BEARISH),
                    Direction::Neutral => ("Ahora · equilibrio", MarkerShape::Circle, GRID),
                };
                plot_ui.points(
                    Points::new(name, vec![[latest.time, latest.spread]])
                        .shape(shape)
                        .color(color)
                        .radius(7.0),
                );
            }
        });
}

fn build_momentum_plot(points: &[MomentumPoint]) -> MomentumPlot {
    let mut plot = MomentumPlot::default();
    let mut previous_direction: Option<Direction> = None;

    for point in points {
        let (Some(bullish), Some(bearish)) = (point.bullish, point.bearish) else {
            continue;
        };
        let spread = bullish - bearish;
        plot.spread.push([point.time, spread]);

        let direction = if spread > 0.0 {
            Direction::Bullish
        } else if spread < 0.0 {
            Direction::Bearish
        } else {
            Direction::Neutral
        };
        match direction {
            Direction::Bullish => {
                if previous_direction == Some(Direction::Bearish) {
                    plot.bullish_crosses.push([point.time, 0.0]);
                }
                previous_direction = Some(Direction::Bullish);
            }
            Direction::Bearish => {
                if previous_direction == Some(Direction::Bullish) {
                    plot.bearish_crosses.push([point.time, 0.0]);
                }
                previous_direction = Some(Direction::Bearish);
            }
            Direction::Neutral => {}
        }
        plot.latest = Some(MomentumReading {
            time: point.time,
            spread,
            direction,
        });
    }

    plot
}

fn show_current_signal(ui: &mut egui::Ui, latest: Option<MomentumReading>, doubtful_count: usize) {
    ui.horizontal_wrapped(|ui| {
        if let Some(reading) = latest {
            let (arrow, label, color) = match reading.direction {
                Direction::Bullish => ("↑", "MOMENTUM ALCISTA", LIME),
                Direction::Bearish => ("↓", "MOMENTUM BAJISTA", BEARISH),
                Direction::Neutral => ("↔", "MOMENTUM EQUILIBRADO", GRID),
            };
            ui.label(
                egui::RichText::new(format!("{arrow} {label}"))
                    .color(color)
                    .strong()
                    .size(16.0),
            );
            ui.separator();
            ui.label(
                egui::RichText::new(format!("Δ {:+.4}", reading.spread))
                    .color(color)
                    .monospace(),
            )
            .on_hover_text("Δ = momentum alcista − momentum bajista");
        }

        ui.separator();
        ui.label(
            egui::RichText::new("El cruce por 0 cambia la dirección")
                .color(TEXT)
                .small(),
        );
        if doubtful_count > 0 {
            ui.separator();
            ui.label(
                egui::RichText::new(format!("{doubtful_count} barras con integridad dudosa"))
                    .color(DOUBTFUL)
                    .small(),
            );
        }
    });
}

fn reverse_axis_zoom_drag(
    ui: &mut egui::Ui,
    feed_id: u64,
    chart_id: u64,
) -> Option<(Axis, PlotBounds)> {
    let plot_id = ui.make_persistent_id(egui::IdSalt::new(("momentum-cross", feed_id, chart_id)));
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
            ui.make_persistent_id(("momentum-cross-x-axis-zoom", feed_id, chart_id)),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let y_axis_response = ui
        .interact(
            y_axis_rect,
            ui.make_persistent_id(("momentum-cross-y-axis-zoom", feed_id, chart_id)),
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

#[cfg(test)]
mod tests {
    use crate::charts::MomentumPoint;

    use super::{Direction, build_momentum_plot, inverted_axis_zoom_factor};

    #[test]
    fn axis_drag_zoom_direction_is_inverted() {
        assert!(inverted_axis_zoom_factor(10.0) < 1.0);
        assert!(inverted_axis_zoom_factor(-10.0) > 1.0);
    }

    #[test]
    fn differential_crosses_zero_and_marks_each_direction_change() {
        let points = [
            point(1.0, Some(1.0), Some(3.0)),
            point(2.0, Some(2.0), Some(1.0)),
            point(3.0, Some(1.0), Some(2.0)),
        ];

        let plot = build_momentum_plot(&points);

        assert_eq!(plot.spread, [[1.0, -2.0], [2.0, 1.0], [3.0, -1.0]]);
        assert_eq!(plot.bullish_crosses, [[2.0, 0.0]]);
        assert_eq!(plot.bearish_crosses, [[3.0, 0.0]]);
        assert_eq!(
            plot.latest,
            Some(super::MomentumReading {
                time: 3.0,
                spread: -1.0,
                direction: Direction::Bearish,
            })
        );
    }

    #[test]
    fn exact_balance_is_neutral_and_does_not_create_a_false_cross() {
        let points = [
            point(1.0, Some(2.0), Some(1.0)),
            point(2.0, Some(1.0), Some(1.0)),
        ];

        let plot = build_momentum_plot(&points);

        assert!(plot.bullish_crosses.is_empty());
        assert!(plot.bearish_crosses.is_empty());
        assert_eq!(
            plot.latest.map(|reading| reading.direction),
            Some(Direction::Neutral)
        );
    }

    #[test]
    fn warmup_points_are_skipped_until_both_sides_are_available() {
        let points = [point(1.0, None, None), point(2.0, Some(1.0), Some(2.0))];

        let plot = build_momentum_plot(&points);

        assert_eq!(plot.spread, [[2.0, -1.0]]);
        assert!(plot.bullish_crosses.is_empty());
        assert!(plot.bearish_crosses.is_empty());
        assert_eq!(
            plot.latest.map(|reading| reading.direction),
            Some(Direction::Bearish)
        );
    }

    fn point(time: f64, bullish: Option<f64>, bearish: Option<f64>) -> MomentumPoint {
        MomentumPoint {
            time,
            bullish,
            bearish,
            doubtful: false,
        }
    }
}
