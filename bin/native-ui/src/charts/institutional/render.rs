use eframe::egui::{self, Color32};
use egui_plot::{HPlacement, MarkerShape, Plot, PlotPoints, Points};

use crate::{
    app_log::AppLogger,
    charts::{AggressorSide, ChartIndicatorData, ChartKind, IndicatorSnapshot},
    market::{ChartSnapshot, FeedStatus},
    theme::{GRID, LIME, TEXT},
};

use super::InstitutionalAudioController;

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
const MAX_PLOTTED_TRADES: usize = 250;
const SELL_RED: Color32 = Color32::from_rgb(255, 0, 0);

pub(crate) fn show(
    ui: &mut egui::Ui,
    chart_id: u64,
    feed_id: u64,
    feed: &str,
    timeframe: &str,
    snapshot: &ChartSnapshot,
    indicator_snapshot: &IndicatorSnapshot,
    audio: &mut InstitutionalAudioController,
    logger: &AppLogger,
) {
    let settings_id = ui.make_persistent_id(egui::IdSalt::new((
        "institutional-trades-settings",
        feed_id,
        chart_id,
    )));
    let mut minimum_notional = ui
        .ctx()
        .data(|data| data.get_temp::<f64>(settings_id))
        .unwrap_or(DEFAULT_MINIMUM_NOTIONAL);
    if !MINIMUM_NOTIONAL_OPTIONS.contains(&minimum_notional) {
        minimum_notional = DEFAULT_MINIMUM_NOTIONAL;
    }
    let sound_id = ui.make_persistent_id(egui::IdSalt::new((
        "institutional-trades-sound",
        feed_id,
        chart_id,
    )));
    let mut sound_enabled = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(sound_id))
        .unwrap_or(true);

    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("BUY ▲").color(LIME).small().strong());
        ui.label(
            egui::RichText::new("SELL ▼")
                .color(SELL_RED)
                .small()
                .strong(),
        );
        ui.separator();
        let previous_minimum = minimum_notional;
        egui::ComboBox::from_id_salt(("institutional-minimum", feed_id, chart_id))
            .selected_text(format!(
                "Mínimo: {}",
                format_notional_full(minimum_notional)
            ))
            .show_ui(ui, |ui| {
                for option in MINIMUM_NOTIONAL_OPTIONS {
                    ui.selectable_value(
                        &mut minimum_notional,
                        option,
                        format_notional_full(option),
                    );
                }
            });
        if minimum_notional != previous_minimum {
            logger.info(
                Some(feed.to_owned()),
                format!(
                    "Trades institucionales #{chart_id}: notional mínimo {}",
                    format_notional(minimum_notional)
                ),
            );
        }
        let sound_button = ui
            .selectable_label(
                sound_enabled,
                if sound_enabled {
                    "Sonido ON"
                } else {
                    "Sonido OFF"
                },
            )
            .on_hover_text("BUY usa up.wav · SELL usa down.aiff");
        if sound_button.clicked() {
            sound_enabled = !sound_enabled;
            if sound_enabled {
                audio.retry_output();
            }
            logger.info(
                Some(feed.to_owned()),
                format!(
                    "Trades institucionales #{chart_id}: alertas sonoras {}",
                    if sound_enabled {
                        "activadas"
                    } else {
                        "desactivadas"
                    }
                ),
            );
        }
    });

    ui.ctx()
        .data_mut(|data| data.insert_temp(settings_id, minimum_notional));
    ui.ctx()
        .data_mut(|data| data.insert_temp(sound_id, sound_enabled));

    let Some(ChartIndicatorData::InstitutionalTrades(data)) = indicator_snapshot
        .charts
        .get(&ChartKind::InstitutionalTrades)
    else {
        ui.centered_and_justified(|ui| {
            ui.label(egui::RichText::new("Esperando Bar live…").color(GRID));
        });
        return;
    };

    audio.update(
        feed_id,
        chart_id,
        &data.trades,
        minimum_notional,
        sound_enabled,
        matches!(snapshot.status, FeedStatus::Live),
        feed,
        logger,
    );

    let significant = data
        .trades
        .iter()
        .filter(|trade| trade.notional >= minimum_notional)
        .collect::<Vec<_>>();
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!(
                "{} trades live ≥ {}",
                significant.len(),
                format_notional(minimum_notional)
            ))
            .color(GRID)
            .small(),
        );
        if let Some(latest) = significant.last() {
            let (label, color) = match latest.side {
                AggressorSide::Buy => ("BUY", LIME),
                AggressorSide::Sell => ("SELL", SELL_RED),
            };
            ui.separator();
            ui.label(egui::RichText::new(label).color(color).strong().small());
            ui.label(
                egui::RichText::new(format!(
                    "{} × {} · {}",
                    format_quantity(latest.quantity),
                    format_price(latest.price),
                    format_notional(latest.notional)
                ))
                .color(TEXT)
                .monospace()
                .small(),
            );
        }
    });

    if significant.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(
                egui::RichText::new("Sin trades live que superen el notional mínimo").color(GRID),
            );
        });
        return;
    }

    let plotted = significant
        .iter()
        .rev()
        .take(MAX_PLOTTED_TRADES)
        .copied()
        .collect::<Vec<_>>();
    let interval = crate::charts::shared::timeframe_seconds(timeframe);
    let first_time = plotted
        .last()
        .map_or(0.0, |trade| trade.timestamp_ms as f64 / 1_000.0);
    let last_time = plotted
        .first()
        .map_or(first_time, |trade| trade.timestamp_ms as f64 / 1_000.0);
    let x_min = first_time - interval * 0.05;
    let x_max = (last_time + interval * 0.05).max(x_min + interval * 0.1);
    let x_link = egui::Id::NULL.with(("ohlcv-time-axis", feed_id));

    Plot::new(("institutional-live-trades", feed_id, chart_id))
        .height(ui.available_height().max(120.0))
        .default_x_bounds(x_min, x_max)
        .auto_bounds(egui::Vec2b::new(false, true))
        .link_axis(x_link, egui::Vec2b::new(true, false))
        .grid_color(GRID)
        .y_axis_position(HPlacement::Right)
        .show_axes(egui::Vec2b::new(true, true))
        .show_x(true)
        .allow_zoom(egui::Vec2b::new(true, true))
        .allow_drag(egui::Vec2b::new(true, true))
        .allow_scroll(egui::Vec2b::new(true, true))
        .show(ui, |plot_ui| {
            for (index, trade) in plotted.iter().enumerate() {
                let (side_label, color, shape) = match trade.side {
                    AggressorSide::Buy => ("BUY", LIME, MarkerShape::Up),
                    AggressorSide::Sell => ("SELL", SELL_RED, MarkerShape::Down),
                };
                let size_ratio = (trade.notional / minimum_notional).max(1.0);
                let radius = (4.0 + size_ratio.log10() as f32 * 2.3).clamp(4.0, 12.0);
                plot_ui.points(
                    Points::new(
                        format!(
                            "{side_label} · {} · {} × {}",
                            format_notional(trade.notional),
                            format_quantity(trade.quantity),
                            format_price(trade.price)
                        ),
                        PlotPoints::from(vec![[trade.timestamp_ms as f64 / 1_000.0, trade.price]]),
                    )
                    .id((chart_id, index, trade.id.as_str()))
                    .shape(shape)
                    .radius(radius)
                    .color(color),
                );
            }
        });
}

fn format_notional(value: f64) -> String {
    if value >= 1_000_000.0 {
        format!("${:.2}M", value / 1_000_000.0)
    } else if value >= 1_000.0 {
        format!("${:.1}k", value / 1_000.0)
    } else {
        format!("${value:.0}")
    }
}

fn format_notional_full(value: f64) -> String {
    let digits = format!("{value:.0}");
    let mut reversed = String::new();
    for (index, digit) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            reversed.push('.');
        }
        reversed.push(digit);
    }
    format!("${}", reversed.chars().rev().collect::<String>())
}

fn format_quantity(value: f64) -> String {
    if value >= 1.0 {
        format!("{value:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    } else {
        format!("{value:.6}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

fn format_price(value: f64) -> String {
    if value >= 1_000.0 {
        format!("{value:.2}")
    } else {
        format!("{value:.4}")
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_MINIMUM_NOTIONAL, MINIMUM_NOTIONAL_OPTIONS, format_notional, format_notional_full,
        format_price, format_quantity,
    };

    #[test]
    fn quantity_notional_and_price_formatting_remain_compact() {
        assert_eq!(format_quantity(1.25), "1.25");
        assert_eq!(format_quantity(0.012), "0.012");
        assert_eq!(format_price(12.3456), "12.3456");
        assert_eq!(format_notional(125_000.0), "$125.0k");
        assert_eq!(format_notional(2_500_000.0), "$2.50M");
        assert_eq!(format_notional_full(100_000.0), "$100.000");
        assert_eq!(format_notional_full(100_000_000.0), "$100.000.000");
    }

    #[test]
    fn selector_covers_the_requested_notional_range_and_default() {
        assert_eq!(MINIMUM_NOTIONAL_OPTIONS.first(), Some(&1_000.0));
        assert_eq!(MINIMUM_NOTIONAL_OPTIONS.last(), Some(&100_000_000.0));
        assert!(MINIMUM_NOTIONAL_OPTIONS.contains(&DEFAULT_MINIMUM_NOTIONAL));
    }
}
