use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::layer::{Layer, LayerState};
use super::ring::{FrameRing, OutputRing};
use super::{
    Command, DECODE_CHUNK_FRAMES, LAYER_BUFFER_FRAMES, LayerInit, MIX_RATE, OutputBackend, Shared,
    SoundPlaybackMode, load_f32, lock,
};

const MIX_CHUNK_FRAMES: usize = 1024;
const WAIT_TIMEOUT_MS: u64 = 40;

pub(super) struct StreamEngine {
    shared: Arc<Shared>,
    pub(super) layers: Vec<Layer>,
    scratch: Vec<f32>,
}

impl StreamEngine {
    pub(super) fn new(shared: Arc<Shared>, inits: Vec<LayerInit>, seed: u64) -> Self {
        let mut layers = Vec::with_capacity(inits.len());
        for (index, init) in inits.into_iter().enumerate() {
            let rng = (seed ^ (index as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)) | 1;
            let failed = vec![false; init.tracks.len()];
            let mut layer = Layer {
                name: init.name,
                control: index,
                tracks: init.tracks,
                mode: init.mode,
                start_silent: init.start_silent,
                delay_range: init.delay_range,
                state: LayerState::Stopped,
                current: 0,
                rng,
                buffer: FrameRing::new(LAYER_BUFFER_FRAMES),
                decoder: None,
                eof: false,
                failed,
            };
            if !layer.start_silent {
                layer.begin(false);
            }
            layers.push(layer);
        }
        let engine = Self {
            shared,
            layers,
            scratch: vec![0.0f32; DECODE_CHUNK_FRAMES * 2],
        };
        engine.sync_active();
        return engine;
    }

    fn sync_active(&self) {
        for layer in &self.layers {
            self.shared.layers[layer.control]
                .active
                .store(layer.is_active(), Ordering::Release);
        }
    }

    pub(super) fn apply_command(&mut self, command: Command) -> bool {
        match command {
            Command::Play(index) => {
                let Some(layer) = self.layers.get_mut(index) else {
                    return false;
                };
                let state = layer.state;
                layer.play();
                let restarted = state != LayerState::Stopped
                    && layer.start_silent
                    && layer.mode == SoundPlaybackMode::Single;
                self.sync_active();
                return restarted;
            }
            Command::Stop(index) => {
                if let Some(layer) = self.layers.get_mut(index) {
                    layer.stop();
                    self.sync_active();
                    return true;
                }
                return false;
            }
        }
    }

    fn layer_paused(&self, layer: &Layer) -> bool {
        return self.shared.layers[layer.control]
            .paused
            .load(Ordering::Acquire);
    }

    fn layer_volume(&self, layer: &Layer) -> f32 {
        return load_f32(&self.shared.layers[layer.control].volume);
    }

    pub(super) fn output_enabled(&self) -> bool {
        if self.shared.paused.load(Ordering::Acquire) || self.shared.muted.load(Ordering::Acquire) {
            return false;
        }
        if load_f32(&self.shared.master_volume) <= 0.0 {
            return false;
        }
        return self.layers.iter().any(|layer| {
            return layer.is_active()
                && !self.layer_paused(layer)
                && self.layer_volume(layer) > 0.0;
        });
    }

    fn has_playing_work(&self) -> bool {
        return self.layers.iter().any(|layer| {
            return layer.state == LayerState::Playing
                && !self.layer_paused(layer)
                && self.layer_volume(layer) > 0.0;
        });
    }

    fn has_waiting_work(&self) -> bool {
        return self.layers.iter().any(|layer| {
            return matches!(layer.state, LayerState::Waiting { .. })
                && !self.layer_paused(layer)
                && self.layer_volume(layer) > 0.0;
        });
    }

    fn advance_waits(&mut self, frames: u64) {
        if frames == 0 {
            return;
        }
        let shared = &self.shared;
        for layer in &mut self.layers {
            let paused = shared.layers[layer.control].paused.load(Ordering::Acquire);
            let volume = load_f32(&shared.layers[layer.control].volume);
            if paused || volume <= 0.0 {
                continue;
            }
            if let LayerState::Waiting { remaining } = layer.state {
                if frames >= remaining {
                    layer.next_random_after_wait();
                } else {
                    layer.state = LayerState::Waiting {
                        remaining: remaining - frames,
                    };
                }
            }
        }
        self.sync_active();
    }

    fn next_wait_ms(&self) -> u64 {
        let mut minimum = u64::MAX;
        for layer in &self.layers {
            if self.layer_paused(layer) || self.layer_volume(layer) <= 0.0 {
                continue;
            }
            if let LayerState::Waiting { remaining } = layer.state {
                minimum = minimum.min(remaining);
            }
        }
        if minimum == u64::MAX {
            return 0;
        }
        return minimum.saturating_add(47).div_euclid(48).clamp(1, 60_000);
    }

    pub(super) fn render(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        let total = out.len() / 2;
        if total == 0 {
            self.sync_active();
            return;
        }
        let scratch = &mut self.scratch;
        let shared = &self.shared;
        for layer in &mut self.layers {
            let paused = shared.layers[layer.control].paused.load(Ordering::Acquire);
            if layer.state == LayerState::Stopped || paused {
                continue;
            }
            let gain = load_f32(&shared.layers[layer.control].volume);
            let mut offset = 0usize;
            while offset < total {
                match layer.state {
                    LayerState::Stopped => break,
                    LayerState::Waiting { remaining } => {
                        let left = total - offset;
                        let skip = usize::try_from(remaining.min(left as u64)).unwrap_or(left);
                        offset += skip;
                        let rest = remaining - skip as u64;
                        if rest == 0 {
                            layer.next_random_after_wait();
                        } else {
                            layer.state = LayerState::Waiting { remaining: rest };
                            break;
                        }
                    }
                    LayerState::Playing => {
                        layer.fill(scratch);
                        if layer.buffer.frames() == 0 {
                            if layer.eof {
                                match layer.mode {
                                    SoundPlaybackMode::Single => {
                                        layer.state = LayerState::Stopped;
                                        layer.eof = false;
                                        layer.decoder = None;
                                    }
                                    SoundPlaybackMode::Random => {
                                        let remaining = layer.random_delay_frames();
                                        layer.eof = false;
                                        layer.decoder = None;
                                        layer.state = LayerState::Waiting { remaining };
                                    }
                                    SoundPlaybackMode::Loop => break,
                                }
                                continue;
                            }
                            break;
                        }
                        let available = layer.buffer.frames();
                        let count = available.min(total - offset);
                        if gain > 0.0 {
                            offset += layer.buffer.mix_into(out, offset, count, gain);
                        } else {
                            layer.buffer.consume(count);
                            offset += count;
                        }
                    }
                }
            }
        }
        self.sync_active();
    }

    #[cfg(test)]
    pub(super) fn fixed_buffer_bytes(&self) -> usize {
        return self.scratch.len() * size_of::<f32>()
            + self.layers.len() * LAYER_BUFFER_FRAMES * 2 * size_of::<f32>();
    }
}

fn wait_notified(shared: &Shared, epoch: u64) {
    let guard = lock(&shared.commands);
    if shared.quit.load(Ordering::Acquire) || shared.epoch.load(Ordering::Acquire) != epoch {
        return;
    }
    let _unused = shared.wake.wait(guard);
}

fn wait_timeout(shared: &Shared, epoch: u64, timeout: Duration) {
    let guard = lock(&shared.commands);
    if shared.quit.load(Ordering::Acquire) || shared.epoch.load(Ordering::Acquire) != epoch {
        return;
    }
    let _unused = shared.wake.wait_timeout(guard, timeout);
}

fn wait_for_ring(shared: &Shared, epoch: u64) {
    wait_timeout(shared, epoch, Duration::from_millis(WAIT_TIMEOUT_MS));
}

pub(super) fn run_player(
    shared: Arc<Shared>,
    inits: Vec<LayerInit>,
    seed: u64,
    ring: Arc<OutputRing>,
    mut output: Option<Box<dyn OutputBackend>>,
) {
    let mut engine = StreamEngine::new(Arc::clone(&shared), inits, seed);
    let mut scratch = vec![0.0f32; MIX_CHUNK_FRAMES * 2];
    let mut flush = false;
    let mut wait_since: Option<Instant> = None;
    loop {
        if shared.quit.load(Ordering::Acquire) {
            break;
        }
        let epoch = shared.epoch.load(Ordering::Acquire);
        let commands = {
            let mut queue = lock(&shared.commands);
            std::mem::take(&mut *queue)
        };
        for command in commands {
            if engine.apply_command(command) {
                flush = true;
            }
        }
        if flush {
            if let Some(output) = output.as_mut() {
                output.stop();
            }
            ring.reset();
            flush = false;
        }
        engine.sync_active();
        if output.is_none() {
            wait_notified(&shared, epoch);
            continue;
        }
        if !engine.output_enabled() {
            if let Some(output) = output.as_mut() {
                output.stop();
            }
            wait_since = None;
            wait_notified(&shared, epoch);
            continue;
        }
        if !engine.has_playing_work() && ring.frames() == 0 && engine.has_waiting_work() {
            if let Some(output) = output.as_mut() {
                output.stop();
            }
            let now = Instant::now();
            if let Some(since) = wait_since {
                let elapsed = now.saturating_duration_since(since);
                let frames = (elapsed.as_secs_f64() * MIX_RATE as f64).floor() as u64;
                if frames > 0 {
                    let consumed = Duration::from_secs_f64(frames as f64 / MIX_RATE as f64);
                    wait_since = Some(since + consumed);
                    engine.advance_waits(frames);
                }
            } else {
                wait_since = Some(now);
            }
            engine.sync_active();
            if engine.has_playing_work() {
                wait_since = None;
                continue;
            }
            let ms = engine.next_wait_ms();
            if ms == 0 {
                wait_since = None;
                wait_notified(&shared, epoch);
            } else {
                wait_timeout(&shared, epoch, Duration::from_millis(ms));
            }
            continue;
        }
        wait_since = None;
        let mut work = engine.has_playing_work();
        while work {
            let free = ring.free_frames();
            if free < MIX_CHUNK_FRAMES {
                break;
            }
            let frames = MIX_CHUNK_FRAMES.min(free);
            engine.render(&mut scratch[..frames * 2]);
            ring.push(&scratch[..frames * 2]);
            work = engine.has_playing_work();
            if shared.quit.load(Ordering::Acquire) {
                break;
            }
        }
        let has_frames = ring.frames() > 0;
        let work = engine.has_playing_work();
        let running = output.as_ref().is_some_and(|o| o.is_running());
        if let Some(unit) = output.as_mut() {
            if !running {
                if has_frames && let Err(error) = unit.start() {
                    tracing::warn!(%error, "scene sound output");
                }
            } else if !work && !has_frames {
                unit.stop();
            }
        }
        let running = output.as_ref().is_some_and(|o| o.is_running());
        if running {
            if ring.free_frames() < MIX_CHUNK_FRAMES || !work {
                wait_for_ring(&shared, epoch);
            }
            continue;
        }
        if work {
            wait_for_ring(&shared, epoch);
        } else {
            wait_notified(&shared, epoch);
        }
    }
    drop(output);
    drop(engine);
}
