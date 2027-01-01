use std::sync::Arc;

use super::decode::TrackDecoder;
use super::ring::FrameRing;
use super::{DECODE_CHUNK_FRAMES, MIX_RATE, SoundPlaybackMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LayerState {
    Stopped,
    Playing,
    Waiting { remaining: u64 },
}

pub(super) struct Layer {
    pub(super) name: String,
    pub(super) control: usize,
    pub(super) tracks: Vec<Arc<Vec<u8>>>,
    pub(super) mode: SoundPlaybackMode,
    pub(super) start_silent: bool,
    pub(super) delay_range: (f32, f32),
    pub(super) state: LayerState,
    pub(super) current: usize,
    pub(super) rng: u64,
    pub(super) buffer: FrameRing,
    pub(super) decoder: Option<TrackDecoder>,
    pub(super) eof: bool,
    pub(super) failed: Vec<bool>,
}

impl Layer {
    fn random_unit(&mut self) -> f32 {
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        let value = self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D);
        return ((value >> 40) as f32) / ((1u64 << 24) as f32);
    }

    fn random_track(&mut self, avoid_current: bool) -> usize {
        let count = self.tracks.len();
        if count <= 1 {
            return 0;
        }
        let pick = ((self.random_unit() * count as f32) as usize).min(count - 1);
        if avoid_current && pick == self.current {
            return (pick + 1) % count;
        }
        return pick;
    }

    pub(super) fn random_delay_frames(&mut self) -> u64 {
        let (min, max) = self.delay_range;
        let min = if min.is_finite() { min.max(0.0) } else { 0.0 };
        let max = if max.is_finite() { max.max(min) } else { min };
        let seconds = min + self.random_unit() * (max - min);
        return (f64::from(seconds) * MIX_RATE as f64).round() as u64;
    }

    pub(super) fn begin(&mut self, avoid_current: bool) {
        self.current = match self.mode {
            SoundPlaybackMode::Random => self.random_track(avoid_current),
            SoundPlaybackMode::Loop | SoundPlaybackMode::Single => 0,
        };
        self.state = LayerState::Playing;
        self.decoder = None;
        self.eof = false;
        self.buffer.clear();
    }

    pub(super) fn play(&mut self) {
        match self.state {
            LayerState::Stopped => self.begin(false),
            LayerState::Playing | LayerState::Waiting { .. } => {
                if self.start_silent && self.mode == SoundPlaybackMode::Single {
                    self.begin(false);
                }
            }
        }
    }

    pub(super) fn stop(&mut self) {
        self.state = LayerState::Stopped;
        self.decoder = None;
        self.eof = false;
        self.buffer.clear();
    }

    pub(super) fn is_active(&self) -> bool {
        return self.state != LayerState::Stopped;
    }

    fn reselect_after_failure(&mut self) -> bool {
        let count = self.tracks.len();
        match self.mode {
            SoundPlaybackMode::Loop => {
                for step in 1..=count {
                    let index = (self.current + step) % count;
                    if !self.failed[index] {
                        self.current = index;
                        self.decoder = None;
                        self.eof = false;
                        return true;
                    }
                }
                return false;
            }
            SoundPlaybackMode::Random => {
                let start = ((self.random_unit() * count as f32) as usize).min(count - 1);
                for step in 0..count {
                    let index = (start + step) % count;
                    if !self.failed[index] {
                        self.current = index;
                        self.decoder = None;
                        self.eof = false;
                        return true;
                    }
                }
                return false;
            }
            SoundPlaybackMode::Single => {
                for index in 0..count {
                    if !self.failed[index] {
                        self.current = index;
                        self.decoder = None;
                        self.eof = false;
                        return true;
                    }
                }
                return false;
            }
        }
    }

    fn fail_current(&mut self, error: &str) -> bool {
        tracing::warn!(
            layer = %self.name,
            track = self.current,
            %error,
            "skipping unreadable scene sound track"
        );
        self.failed[self.current] = true;
        self.decoder = None;
        if !self.reselect_after_failure() {
            tracing::warn!(layer = %self.name, "stopping scene sound layer: no playable tracks");
            self.stop();
            return false;
        }
        return true;
    }

    pub(super) fn fill(&mut self, scratch: &mut [f32]) {
        if self.state != LayerState::Playing || self.eof {
            return;
        }
        let chunk = (scratch.len() / 2).min(DECODE_CHUNK_FRAMES);
        if chunk == 0 {
            return;
        }
        while self.state == LayerState::Playing && !self.eof {
            if self.buffer.free() < DECODE_CHUNK_FRAMES {
                break;
            }
            if self.decoder.is_none() {
                if self.failed[self.current] && !self.reselect_after_failure() {
                    tracing::warn!(layer = %self.name, "stopping scene sound layer: no playable tracks");
                    self.stop();
                    return;
                }
                match TrackDecoder::open(&self.tracks[self.current]) {
                    Ok(decoder) => self.decoder = Some(decoder),
                    Err(error) => {
                        if !self.fail_current(&error) {
                            return;
                        }
                        continue;
                    }
                }
            }
            let want = chunk.min(self.buffer.free());
            let produced = match self.decoder.as_mut() {
                Some(decoder) => decoder.read(&mut scratch[..want * 2]),
                None => break,
            };
            match produced {
                Ok(0) => {
                    let produced_any = self
                        .decoder
                        .as_ref()
                        .is_some_and(|decoder| decoder.produced_any);
                    self.decoder = None;
                    if !produced_any {
                        if !self.fail_current("track has no audio") {
                            return;
                        }
                        continue;
                    }
                    match self.mode {
                        SoundPlaybackMode::Loop => {
                            self.current = (self.current + 1) % self.tracks.len();
                            self.eof = false;
                        }
                        SoundPlaybackMode::Random | SoundPlaybackMode::Single => {
                            self.eof = true;
                        }
                    }
                }
                Ok(frames) => {
                    self.buffer.push(&scratch[..frames * 2]);
                }
                Err(error) => {
                    if !self.fail_current(&error) {
                        return;
                    }
                }
            }
        }
    }

    pub(super) fn next_random_after_wait(&mut self) {
        self.current = self.random_track(true);
        self.decoder = None;
        self.eof = false;
        self.buffer.clear();
        self.state = LayerState::Playing;
    }
}
