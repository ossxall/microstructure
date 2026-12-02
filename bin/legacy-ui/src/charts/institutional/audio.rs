use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::Cursor,
};

use rodio::{
    Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, buffer::SamplesBuffer,
    decoder::DecoderError, source::Source,
};

use crate::{
    app_log::AppLogger,
    charts::{AggressorSide, InstitutionalTrade},
};

const UP_SOUND: &[u8] = include_bytes!("../../assets/up.wav");
const DOWN_SOUND: &[u8] = include_bytes!("../../assets/down.aiff");
const SOUND_VOLUME: f32 = 0.45;
const MAX_SEEN_TRADE_IDS: usize = 20_000;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct ChartKey {
    feed_id: u64,
    chart_id: u64,
}

#[derive(Default)]
struct SeenTrades {
    ids: HashSet<String>,
    order: VecDeque<String>,
}

impl SeenTrades {
    fn insert(&mut self, id: &str) -> bool {
        if !self.ids.insert(id.to_owned()) {
            return false;
        }
        self.order.push_back(id.to_owned());
        while self.order.len() > MAX_SEEN_TRADE_IDS {
            if let Some(expired) = self.order.pop_front() {
                self.ids.remove(&expired);
            }
        }
        true
    }
}

#[derive(Default)]
pub(crate) struct InstitutionalAudioController {
    output: Option<MixerDeviceSink>,
    players: HashMap<ChartKey, Player>,
    seen: HashMap<ChartKey, SeenTrades>,
    initialized: HashSet<ChartKey>,
    up_sound: Option<SamplesBuffer>,
    down_sound: Option<SamplesBuffer>,
    up_sound_unavailable: bool,
    down_sound_unavailable: bool,
    output_unavailable: bool,
    started_charts: HashSet<ChartKey>,
}

impl InstitutionalAudioController {
    pub(crate) fn update(
        &mut self,
        feed_id: u64,
        chart_id: u64,
        trades: &[InstitutionalTrade],
        minimum_notional: f64,
        enabled: bool,
        feed_is_live: bool,
        feed: &str,
        logger: &AppLogger,
    ) {
        let key = ChartKey { feed_id, chart_id };
        let first_snapshot = self.initialized.insert(key);
        let mut new_sides = Vec::new();
        let seen = self.seen.entry(key).or_default();
        for trade in trades {
            let is_new = seen.insert(&trade.id);
            if !first_snapshot
                && is_new
                && enabled
                && feed_is_live
                && trade.notional >= minimum_notional
            {
                new_sides.push(trade.side);
            }
        }
        if new_sides.is_empty() {
            return;
        }

        self.decode_sounds(feed, logger);
        self.ensure_output(feed, logger);
        let Some(output) = self.output.as_ref() else {
            return;
        };
        let player = self
            .players
            .entry(key)
            .or_insert_with(|| Player::connect_new(output.mixer()));

        for side in new_sides {
            let sound = match side {
                AggressorSide::Buy => self.up_sound.as_ref(),
                AggressorSide::Sell => self.down_sound.as_ref(),
            };
            if let Some(sound) = sound {
                player.set_volume(SOUND_VOLUME);
                player.append(sound.clone());
            }
        }
        player.play();

        if self.started_charts.insert(key) {
            logger.info(
                Some(feed.to_owned()),
                format!("Alertas sonoras de Trades institucionales activadas en Chart #{chart_id}"),
            );
        }
    }

    pub(crate) fn retry_output(&mut self) {
        self.output_unavailable = false;
    }

    pub(crate) fn remove_chart(&mut self, feed_id: u64, chart_id: u64) {
        let key = ChartKey { feed_id, chart_id };
        self.players.remove(&key);
        self.seen.remove(&key);
        self.initialized.remove(&key);
        self.started_charts.remove(&key);
    }

    pub(crate) fn remove_feed(&mut self, feed_id: u64) {
        self.players.retain(|key, _| key.feed_id != feed_id);
        self.seen.retain(|key, _| key.feed_id != feed_id);
        self.initialized.retain(|key| key.feed_id != feed_id);
        self.started_charts.retain(|key| key.feed_id != feed_id);
    }

    fn decode_sounds(&mut self, feed: &str, logger: &AppLogger) {
        if self.up_sound.is_none() && !self.up_sound_unavailable {
            match decode_sound(UP_SOUND) {
                Ok(sound) => self.up_sound = Some(sound),
                Err(error) => {
                    self.up_sound_unavailable = true;
                    logger.error(
                        Some(feed.to_owned()),
                        format!("No se pudo decodificar src/assets/up.wav: {error}"),
                    );
                }
            }
        }
        if self.down_sound.is_none() && !self.down_sound_unavailable {
            match decode_sound(DOWN_SOUND) {
                Ok(sound) => self.down_sound = Some(sound),
                Err(error) => {
                    self.down_sound_unavailable = true;
                    logger.error(
                        Some(feed.to_owned()),
                        format!("No se pudo decodificar src/assets/down.aiff: {error}"),
                    );
                }
            }
        }
    }

    fn ensure_output(&mut self, feed: &str, logger: &AppLogger) {
        if self.output.is_some() || self.output_unavailable {
            return;
        }
        match DeviceSinkBuilder::open_default_sink() {
            Ok(output) => self.output = Some(output),
            Err(error) => {
                self.output_unavailable = true;
                logger.warning(
                    Some(feed.to_owned()),
                    format!("No se pudo iniciar el audio de Trades institucionales: {error}"),
                );
            }
        }
    }
}

fn decode_sound(bytes: &[u8]) -> Result<SamplesBuffer, DecoderError> {
    let decoder = Decoder::try_from(Cursor::new(bytes.to_vec()))?;
    let channels = decoder.channels();
    let sample_rate = decoder.sample_rate();
    Ok(SamplesBuffer::new(
        channels,
        sample_rate,
        decoder.collect::<Vec<_>>(),
    ))
}

#[cfg(test)]
mod tests {
    use super::{DOWN_SOUND, SeenTrades, UP_SOUND, decode_sound};

    #[test]
    fn bundled_up_wav_and_down_aiff_decode_to_audio_buffers() {
        assert!(decode_sound(UP_SOUND).is_ok());
        assert!(decode_sound(DOWN_SOUND).is_ok());
    }

    #[test]
    fn trade_ids_are_deduplicated_and_old_ids_are_bounded() {
        let mut seen = SeenTrades::default();

        assert!(seen.insert("first"));
        assert!(!seen.insert("first"));
        assert!(seen.insert("second"));
        assert_eq!(seen.ids.len(), 2);
    }
}
