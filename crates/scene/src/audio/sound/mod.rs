mod decode;
mod layer;
mod output;
mod ring;
mod stream;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use self::output::OutputUnit;
use self::ring::OutputRing;
use self::stream::run_player;

const MIX_RATE: usize = 48_000;
const MAX_SCENE_BYTES: usize = 256 * 1024 * 1024;
const MAX_LAYERS: usize = 32;
const LAYER_BUFFER_FRAMES: usize = 65_536;
const DECODE_CHUNK_FRAMES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SoundPlaybackMode {
    #[default]
    Loop,
    Random,
    Single,
}

impl SoundPlaybackMode {
    pub fn parse_str(raw: Option<&str>) -> Self {
        match raw.unwrap_or("loop").trim().to_ascii_lowercase().as_str() {
            "random" => return Self::Random,
            "single" => return Self::Single,
            _ => return Self::Loop,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SoundLayerSpec {
    pub name: String,
    pub tracks: Vec<Vec<u8>>,
    pub volume: f32,
    pub mode: SoundPlaybackMode,
    pub start_silent: bool,
    pub delay_range: (f32, f32),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    return match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
}

fn store_f32(atom: &AtomicU32, value: f32) {
    atom.store(value.to_bits(), Ordering::Release);
}

fn load_f32(atom: &AtomicU32) -> f32 {
    return f32::from_bits(atom.load(Ordering::Acquire));
}

fn clamp_volume(volume: f32) -> f32 {
    return if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        1.0
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Play(usize),
    Stop(usize),
}

struct LayerControl {
    name: String,
    volume: AtomicU32,
    paused: AtomicBool,
    active: AtomicBool,
}

struct Shared {
    layers: Vec<LayerControl>,
    master_volume: AtomicU32,
    muted: AtomicBool,
    paused: AtomicBool,
    quit: AtomicBool,
    epoch: AtomicU64,
    commands: Mutex<Vec<Command>>,
    wake: Condvar,
}

struct LayerInit {
    name: String,
    tracks: Vec<Arc<Vec<u8>>>,
    mode: SoundPlaybackMode,
    start_silent: bool,
    delay_range: (f32, f32),
}

fn prepare(specs: Vec<SoundLayerSpec>, master_volume: f32) -> (Arc<Shared>, Vec<LayerInit>) {
    let mut controls = Vec::new();
    let mut inits = Vec::new();
    let mut total_bytes = 0usize;
    for spec in specs {
        if controls.len() >= MAX_LAYERS {
            tracing::warn!(layer = %spec.name, "skipping scene sound layer: too many layers");
            continue;
        }
        let mut tracks = Vec::new();
        for bytes in spec.tracks {
            if bytes.is_empty() {
                tracing::warn!(layer = %spec.name, "skipping scene sound track: empty data");
                continue;
            }
            if total_bytes.saturating_add(bytes.len()) > MAX_SCENE_BYTES {
                tracing::warn!(
                    layer = %spec.name,
                    bytes = bytes.len(),
                    "skipping scene sound track: scene sound data limit reached"
                );
                continue;
            }
            total_bytes += bytes.len();
            tracks.push(Arc::new(bytes));
        }
        if tracks.is_empty() {
            tracing::warn!(layer = %spec.name, "skipping scene sound layer: no tracks");
            continue;
        }
        controls.push(LayerControl {
            name: spec.name.clone(),
            volume: AtomicU32::new(clamp_volume(spec.volume).to_bits()),
            paused: AtomicBool::new(false),
            active: AtomicBool::new(false),
        });
        inits.push(LayerInit {
            name: spec.name,
            tracks,
            mode: spec.mode,
            start_silent: spec.start_silent,
            delay_range: spec.delay_range,
        });
    }
    let shared = Arc::new(Shared {
        layers: controls,
        master_volume: AtomicU32::new(clamp_volume(master_volume).to_bits()),
        muted: AtomicBool::new(false),
        paused: AtomicBool::new(false),
        quit: AtomicBool::new(false),
        epoch: AtomicU64::new(0),
        commands: Mutex::new(Vec::new()),
        wake: Condvar::new(),
    });
    return (shared, inits);
}

trait OutputBackend: Send {
    fn start(&mut self) -> Result<(), String>;
    fn stop(&mut self);
    fn is_running(&self) -> bool;
}

fn send_command(shared: &Shared, command: Command) {
    let mut guard = lock(&shared.commands);
    guard.push(command);
    shared.epoch.fetch_add(1, Ordering::Release);
    shared.wake.notify_all();
}

fn notify_changed(shared: &Shared) {
    let _guard = lock(&shared.commands);
    shared.epoch.fetch_add(1, Ordering::Release);
    shared.wake.notify_all();
}

pub struct SceneSoundPlayer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl SceneSoundPlayer {
    pub fn new(specs: Vec<SoundLayerSpec>, master_volume: f32) -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0x5EED_1234_ABCD_0001, |elapsed| elapsed.as_nanos() as u64);
        let (shared, inits) = prepare(specs, master_volume);
        let thread_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("livewall-sound".into())
            .spawn(move || {
                if thread_shared.quit.load(Ordering::Acquire) {
                    return;
                }
                let ring = Arc::new(OutputRing::new());
                let output: Option<Box<dyn OutputBackend>> = if inits.is_empty() {
                    None
                } else {
                    match OutputUnit::new(Arc::clone(&ring), Arc::clone(&thread_shared)) {
                        Ok(unit) => Some(Box::new(unit)),
                        Err(error) => {
                            tracing::warn!(%error, "no audio output for scene sound layers");
                            None
                        }
                    }
                };
                run_player(thread_shared, inits, seed, ring, output);
            })
            .expect("spawn scene sound thread");
        return Self {
            shared,
            thread: Some(thread),
        };
    }

    #[cfg(test)]
    fn with_output(
        specs: Vec<SoundLayerSpec>,
        master_volume: f32,
        build: impl FnOnce(Arc<OutputRing>) -> Box<dyn OutputBackend> + Send + 'static,
    ) -> Self {
        let (shared, inits) = prepare(specs, master_volume);
        let ring = Arc::new(OutputRing::new());
        let thread_shared = Arc::clone(&shared);
        let thread_ring = Arc::clone(&ring);
        let thread = thread::Builder::new()
            .name("livewall-sound-test".into())
            .spawn(move || {
                let output = Some(build(Arc::clone(&thread_ring)));
                run_player(thread_shared, inits, 7, ring, output);
            })
            .expect("spawn scene sound test thread");
        return Self {
            shared,
            thread: Some(thread),
        };
    }

    fn layer_index(&self, name: &str) -> Option<usize> {
        return self
            .shared
            .layers
            .iter()
            .position(|layer| layer.name == name);
    }

    pub fn play(&mut self, name: &str) {
        let Some(index) = self.layer_index(name) else {
            return;
        };
        self.shared.layers[index]
            .paused
            .store(false, Ordering::Release);
        send_command(&self.shared, Command::Play(index));
    }

    pub fn stop_layer(&mut self, name: &str) {
        let Some(index) = self.layer_index(name) else {
            return;
        };
        self.shared.layers[index]
            .paused
            .store(false, Ordering::Release);
        send_command(&self.shared, Command::Stop(index));
    }

    pub fn pause_layer(&mut self, name: &str) {
        let Some(index) = self.layer_index(name) else {
            return;
        };
        self.shared.layers[index]
            .paused
            .store(true, Ordering::Release);
        notify_changed(&self.shared);
    }

    pub fn set_layer_volume(&mut self, name: &str, volume: f32) {
        let Some(index) = self.layer_index(name) else {
            return;
        };
        if volume.is_finite() {
            store_f32(&self.shared.layers[index].volume, volume.clamp(0.0, 1.0));
            notify_changed(&self.shared);
        }
    }

    pub fn set_master_volume(&mut self, volume: f32) {
        if volume.is_finite() {
            store_f32(&self.shared.master_volume, volume.clamp(0.0, 1.0));
            notify_changed(&self.shared);
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        if self.shared.muted.load(Ordering::Acquire) == muted {
            return;
        }
        self.shared.muted.store(muted, Ordering::Release);
        notify_changed(&self.shared);
    }

    pub fn set_paused(&mut self, paused: bool) {
        if self.shared.paused.load(Ordering::Acquire) == paused {
            return;
        }
        self.shared.paused.store(paused, Ordering::Release);
        notify_changed(&self.shared);
    }

    pub fn is_playing(&self, name: &str) -> bool {
        let Some(index) = self.layer_index(name) else {
            return false;
        };
        let layer = &self.shared.layers[index];
        return layer.active.load(Ordering::Acquire)
            && !layer.paused.load(Ordering::Acquire)
            && !self.shared.paused.load(Ordering::Acquire);
    }
}

impl Drop for SceneSoundPlayer {
    fn drop(&mut self) {
        {
            let _guard = lock(&self.shared.commands);
            self.shared.quit.store(true, Ordering::Release);
            self.shared.epoch.fetch_add(1, Ordering::Release);
            self.shared.wake.notify_all();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
