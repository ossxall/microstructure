use std::collections::HashMap;

use rodio::{
    DeviceSinkBuilder, MixerDeviceSink, Player,
    source::{SineWave, Source},
};

use crate::app_log::AppLogger;

const BASE_FREQUENCY_HZ: f32 = 587.33;
const MAX_NOTE_SEMITONES: f32 = 12.0;
const MAX_MOMENTUM: f64 = 3.0;
const VOLUME: f32 = 0.35;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MomentumLine {
    Bullish,
    Bearish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MomentumAudioStatus {
    Disabled,
    WaitingForValue,
    WaitingForOutput,
    Playing,
    OutputUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ChartKey {
    feed_id: u64,
    chart_id: u64,
}

struct MomentumPlayer {
    player: Player,
    playback_speed: f32,
}

#[derive(Default)]
pub(crate) struct MomentumAudioController {
    output: Option<MixerDeviceSink>,
    players: HashMap<ChartKey, MomentumPlayer>,
    selected_lines: HashMap<ChartKey, MomentumLine>,
    output_unavailable: bool,
}

impl MomentumAudioController {
    pub(super) fn selected_line(&self, feed_id: u64, chart_id: u64) -> Option<MomentumLine> {
        self.selected_lines
            .get(&ChartKey { feed_id, chart_id })
            .copied()
    }

    pub(super) fn status(
        &self,
        feed_id: u64,
        chart_id: u64,
        latest_value: Option<f64>,
    ) -> MomentumAudioStatus {
        let key = ChartKey { feed_id, chart_id };
        if !self.selected_lines.contains_key(&key) {
            return MomentumAudioStatus::Disabled;
        }
        if latest_value.is_none_or(|value| !value.is_finite()) {
            return MomentumAudioStatus::WaitingForValue;
        }
        if self.output_unavailable && self.output.is_none() {
            return MomentumAudioStatus::OutputUnavailable;
        }
        if self
            .players
            .get(&key)
            .is_some_and(|momentum_player| !momentum_player.player.is_paused())
        {
            MomentumAudioStatus::Playing
        } else if self.output.is_none() {
            MomentumAudioStatus::WaitingForOutput
        } else {
            MomentumAudioStatus::WaitingForValue
        }
    }

    pub(super) fn toggle_line(
        &mut self,
        feed_id: u64,
        chart_id: u64,
        line: MomentumLine,
    ) -> Option<MomentumLine> {
        let key = ChartKey { feed_id, chart_id };
        let selected = if self.selected_lines.get(&key) == Some(&line) {
            self.selected_lines.remove(&key);
            if let Some(player) = self.players.get(&key) {
                player.player.pause();
            }
            None
        } else {
            self.selected_lines.insert(key, line);
            self.output_unavailable = false;
            Some(line)
        };
        selected
    }

    pub(super) fn update(
        &mut self,
        feed_id: u64,
        chart_id: u64,
        latest_value: Option<f64>,
        feed: &str,
        logger: &AppLogger,
    ) {
        let key = ChartKey { feed_id, chart_id };
        if !self.selected_lines.contains_key(&key) {
            return;
        }

        let Some(value) = latest_value.filter(|value| value.is_finite()) else {
            if let Some(momentum_player) = self.players.get(&key)
                && !momentum_player.player.is_paused()
            {
                momentum_player.player.pause();
                logger.info(
                    Some(feed.to_string()),
                    "Sonido de Momentum pausado: todavía no hay un último valor válido",
                );
            }
            return;
        };

        let playback_speed = playback_speed(value);
        if self.output.is_none() && !self.output_unavailable {
            match DeviceSinkBuilder::open_default_sink() {
                Ok(output) => self.output = Some(output),
                Err(error) => {
                    self.output_unavailable = true;
                    logger.warning(
                        Some(feed.to_string()),
                        format!("No se pudo iniciar el sonido de Momentum: {error}"),
                    );
                    return;
                }
            }
        }
        let Some(output) = self.output.as_ref() else {
            return;
        };

        if !self.players.contains_key(&key) {
            let player = Player::connect_new(output.mixer());
            player.set_speed(playback_speed);
            player.append(
                SineWave::new(BASE_FREQUENCY_HZ)
                    .repeat_infinite()
                    .amplify(VOLUME),
            );
            player.play();
            self.players.insert(
                key,
                MomentumPlayer {
                    player,
                    playback_speed,
                },
            );
            logger.info(
                Some(feed.to_string()),
                "Reproducción en loop de Momentum iniciada",
            );
        }

        if let Some(momentum_player) = self.players.get_mut(&key) {
            if (momentum_player.playback_speed - playback_speed).abs() > f32::EPSILON {
                momentum_player.player.set_speed(playback_speed);
                momentum_player.playback_speed = playback_speed;
            }
            if momentum_player.player.is_paused() {
                momentum_player.player.play();
                logger.info(
                    Some(feed.to_string()),
                    "Reproducción en loop de Momentum reanudada",
                );
            }
        }
    }

    pub(crate) fn remove_chart(&mut self, feed_id: u64, chart_id: u64) {
        let key = ChartKey { feed_id, chart_id };
        self.selected_lines.remove(&key);
        self.players.remove(&key);
    }

    pub(crate) fn remove_feed(&mut self, feed_id: u64) {
        self.selected_lines.retain(|key, _| key.feed_id != feed_id);
        self.players.retain(|key, _| key.feed_id != feed_id);
    }
}

fn playback_speed(value: f64) -> f32 {
    let normalized = (value.clamp(0.0, MAX_MOMENTUM) / MAX_MOMENTUM) as f32;
    let semitones = (normalized * MAX_NOTE_SEMITONES).round();
    2.0_f32.powf(semitones / 12.0)
}

#[cfg(test)]
mod tests {
    use super::{MomentumAudioController, MomentumAudioStatus, MomentumLine, playback_speed};

    #[test]
    fn line_selection_starts_disabled_and_only_selects_one_line() {
        let mut audio = MomentumAudioController::default();

        assert_eq!(audio.selected_line(1, 2), None);
        assert_eq!(audio.status(1, 2, Some(1.0)), MomentumAudioStatus::Disabled);
        assert_eq!(
            audio.toggle_line(1, 2, MomentumLine::Bullish),
            Some(MomentumLine::Bullish)
        );
        assert_eq!(
            audio.status(1, 2, None),
            MomentumAudioStatus::WaitingForValue
        );
        assert_eq!(
            audio.toggle_line(1, 2, MomentumLine::Bearish),
            Some(MomentumLine::Bearish)
        );
        assert_eq!(audio.toggle_line(1, 2, MomentumLine::Bearish), None);
        assert_eq!(audio.selected_line(1, 2), None);
    }

    #[test]
    fn momentum_value_maps_to_a_bounded_pitch() {
        assert_eq!(playback_speed(0.0), 1.0);
        assert_eq!(playback_speed(3.0), 2.0);
        assert_eq!(playback_speed(30.0), 2.0);
        assert!(playback_speed(1.5) > 1.0);
        assert!(playback_speed(1.5) < 2.0);
    }

    #[test]
    fn nearby_momentum_values_snap_to_distinct_musical_notes() {
        assert_eq!(playback_speed(0.0), playback_speed(0.1));
        assert!(playback_speed(0.0) < playback_speed(0.2));
        assert!(playback_speed(0.2) < playback_speed(0.5));
    }
}
