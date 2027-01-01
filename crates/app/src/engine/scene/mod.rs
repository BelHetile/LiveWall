mod engine;
mod pacing;
mod state;
mod worker;

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSTimer;
use objc2_quartz_core::{CALayer, CAMetalLayer, CATransaction, kCAGravityResizeAspectFill};
use scene::{AudioSpectrumSnapshot, GpuContext, MediaMetadataSnapshot, SceneRenderer};
use serde_json::Value;

use crate::engine::layer::{LayerSet, set_image, without_actions};
use crate::geometry::Size;
use crate::model::ItemId;
use crate::platform::cancel_timer;
use crate::platform::pointer::PointerKind;
use crate::platform::spaces::SurfaceKey;

pub use engine::SceneUpdate;
pub use state::{SceneFailure, SceneUiState};

const STORAGE_FILE: &str = ".livewall-storage.json";
const FIRST_FRAME_FILE: &str = ".livewall-first-frame";
const POSTER_FADE: f64 = 0.35;
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq)]
struct ScenePlayback {
    playing: bool,
    fps: u32,
    display_hz: u32,
    muted: bool,
    volume_bits: u32,
}

fn lock_audio(mutex: &Mutex<AudioSpectrumSnapshot>) -> MutexGuard<'_, AudioSpectrumSnapshot> {
    return match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
}

pub struct SendLayer(Retained<CALayer>);

unsafe impl Send for SendLayer {}

impl SendLayer {
    fn ptr(&self) -> *mut c_void {
        return std::ptr::from_ref(&*self.0).cast_mut().cast::<c_void>();
    }
}

pub enum Command {
    Attach {
        key: SurfaceKey,
        layer: SendLayer,
        size: (u32, u32),
    },
    Detach {
        key: SurfaceKey,
    },
    Resize {
        key: SurfaceKey,
        size: (u32, u32),
    },
    Playback {
        playing: bool,
        fps: u32,
        display_hz: u32,
        muted: bool,
        volume: f32,
    },
    Visible(Vec<SurfaceKey>),
    Language(&'static str),
    Media(Box<MediaMetadataSnapshot>),
    Pointer {
        kind: PointerKind,
        position: (f32, f32),
    },
    Capture {
        request_id: u64,
    },
    Properties {
        overrides: BTreeMap<String, Value>,
        preview: bool,
    },
    Shutdown,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct SceneUsage {
    pub audio: bool,
    pub media: bool,
}

impl SceneUsage {
    fn of(renderer: &SceneRenderer) -> Self {
        return Self {
            audio: renderer.uses_audio(),
            media: renderer.uses_media(),
        };
    }
}

pub struct SceneEvent {
    pub item: ItemId,
    pub generation: u64,
    pub news: SceneNews,
}

pub enum SceneNews {
    Loaded {
        static_scene: bool,
        skipped: Vec<String>,
        usage: SceneUsage,
    },
    Usage(SceneUsage),
    Failed(SceneFailure),
    Frame(SurfaceKey),
    Snapshot(Result<CFRetained<CGImage>, String>),
    Unloaded {
        request_id: u64,
        time: f64,
        image: Result<CFRetained<CGImage>, String>,
    },
    LoadTimeout,
    NeedsRebuild {
        time: f64,
        storage: Option<String>,
    },
}

pub struct SceneSetup {
    pub item: ItemId,
    pub dir: PathBuf,
    pub properties: BTreeMap<String, Value>,
    pub shared: Option<PathBuf>,
    pub display_px: (u32, u32),
    pub gpu: Arc<GpuContext>,
    pub language: &'static str,
    pub fps: u32,
    pub display_hz: u32,
    pub scale: f64,
    pub start_time: f64,
    pub storage: Option<String>,
}

pub struct SceneNode {
    pub item: ItemId,
    pub size: Size,
    pub layers: LayerSet,
    pub generation: u64,
    pub snapshot: Option<CFRetained<CGImage>>,
    pub snapshot_version: u64,
    tx: Sender<Command>,
    frames: HashMap<SurfaceKey, CGRect>,
    last_sizes: HashMap<SurfaceKey, (u32, u32)>,
    scale: f64,
    playback: Option<ScenePlayback>,
    language: &'static str,
    playing: bool,
    visible: Vec<SurfaceKey>,
    pub usage: SceneUsage,
    audio: Arc<Mutex<AudioSpectrumSnapshot>>,
    paused_since: Option<Instant>,
    load_timer: Option<Retained<NSTimer>>,
    poster: Option<CFRetained<CGImage>>,
    posters: HashMap<SurfaceKey, Retained<CALayer>>,
}

impl SceneNode {
    pub fn new(setup: SceneSetup) -> Self {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = std::sync::mpsc::channel();
        let storage_path = storage_path(&setup.dir);
        let audio = Arc::new(Mutex::new(AudioSpectrumSnapshot::SILENT));
        worker::spawn(
            worker::WorkerConfig {
                audio: Arc::clone(&audio),
                item: setup.item,
                generation,
                dir: setup.dir,
                properties: setup.properties,
                shared: setup.shared,
                storage_path,
                gpu: setup.gpu,
                display_px: setup.display_px,
                fps_limit: setup.fps,
                display_hz: setup.display_hz,
                language: setup.language,
                start_time: setup.start_time,
                storage: setup.storage,
            },
            rx,
        );
        return Self {
            item: setup.item,
            size: setup_size(setup.display_px, setup.scale),
            layers: LayerSet::default(),
            generation,
            snapshot: None,
            snapshot_version: 0,
            tx,
            frames: HashMap::new(),
            last_sizes: HashMap::new(),
            scale: setup.scale.max(0.01),
            playback: None,
            language: setup.language,
            playing: false,
            visible: Vec::new(),
            usage: SceneUsage::default(),
            audio,
            paused_since: Some(Instant::now()),
            load_timer: None,
            poster: None,
            posters: HashMap::new(),
        };
    }

    pub fn attach(&mut self, key: &SurfaceKey, root: &CALayer) {
        let layer = CAMetalLayer::layer();
        layer.setContentsScale(self.scale);
        layer.setHidden(self.poster.is_none());
        layer.setMasksToBounds(true);
        let super_layer: Retained<CALayer> = layer.into_super();
        if let Some(image) = &self.poster {
            let poster = CALayer::layer();
            poster.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
            set_image(&poster, image);
            super_layer.addSublayer(&poster);
            self.posters.insert(key.clone(), poster);
        }
        self.layers.add(key, super_layer.clone(), root);
        self.send(Command::Attach {
            key: key.clone(),
            layer: SendLayer(super_layer),
            size: (1, 1),
        });
    }

    pub fn set_poster(&mut self, image: Option<CFRetained<CGImage>>) {
        self.poster = image;
    }

    pub fn has_poster(&self, key: &SurfaceKey) -> bool {
        return self.posters.contains_key(key);
    }

    pub fn reveal(&mut self, key: &SurfaceKey) {
        self.poster = None;
        let Some(poster) = self.posters.remove(key) else {
            return;
        };
        CATransaction::begin();
        CATransaction::setAnimationDuration(POSTER_FADE);
        let layer = poster.clone();
        let done = block2::RcBlock::new(move || layer.removeFromSuperlayer());
        unsafe { CATransaction::setCompletionBlock(Some(&done)) };
        poster.setOpacity(0.0);
        CATransaction::commit();
    }

    pub fn detach(&mut self, key: &SurfaceKey) {
        self.posters.remove(key);
        self.frames.remove(key);
        self.last_sizes.remove(key);
        self.send(Command::Detach { key: key.clone() });
    }

    pub fn set_frame(&mut self, key: &SurfaceKey, frame: CGRect) {
        self.layers.set_frame(key, frame);
        if let Some(poster) = self.posters.get(key) {
            without_actions(|| poster.setFrame(CGRect::new(CGPoint::ZERO, frame.size)));
        }
        let changed = self
            .frames
            .insert(key.clone(), frame)
            .is_none_or(|previous| {
                (previous.size.width - frame.size.width).abs() > 0.01
                    || (previous.size.height - frame.size.height).abs() > 0.01
                    || (previous.origin.x - frame.origin.x).abs() > 0.01
                    || (previous.origin.y - frame.origin.y).abs() > 0.01
            });
        if changed {
            self.send_resize(key, frame);
        }
    }

    pub fn set_scale(&mut self, scale: f64) {
        let scale = scale.max(0.01);
        if (scale - self.scale).abs() < 1e-9 {
            return;
        }
        self.scale = scale;
        for layer in self.layers.iter() {
            layer.setContentsScale(scale);
        }
        let frames: Vec<(SurfaceKey, CGRect)> = self
            .frames
            .iter()
            .map(|(key, frame)| (key.clone(), *frame))
            .collect();
        for (key, frame) in frames {
            self.send_resize(&key, frame);
        }
    }

    fn send_resize(&mut self, key: &SurfaceKey, frame: CGRect) {
        let size = (
            pixel_dimension(frame.size.width, self.scale),
            pixel_dimension(frame.size.height, self.scale),
        );
        if self.last_sizes.get(key) == Some(&size) {
            return;
        }
        self.last_sizes.insert(key.clone(), size);
        self.send(Command::Resize {
            key: key.clone(),
            size,
        });
    }

    pub fn apply_playback(
        &mut self,
        playing: bool,
        fps: u32,
        display_hz: u32,
        muted: bool,
        volume: f32,
    ) {
        if playing != self.playing {
            self.playing = playing;
            self.paused_since = if playing { None } else { Some(Instant::now()) };
        }
        let state = ScenePlayback {
            playing,
            fps,
            display_hz,
            muted,
            volume_bits: volume.to_bits(),
        };
        if self.playback == Some(state) {
            return;
        }
        self.playback = Some(state);
        self.send(Command::Playback {
            playing,
            fps,
            display_hz,
            muted,
            volume,
        });
    }

    pub fn set_properties(&mut self, overrides: BTreeMap<String, Value>, preview: bool) {
        self.send(Command::Properties { overrides, preview });
    }

    pub fn apply_language(&mut self, language: &'static str) {
        if self.language == language {
            return;
        }
        self.language = language;
        self.send(Command::Language(language));
    }

    #[allow(clippy::cast_possible_truncation)]
    pub fn point(&self, key: &SurfaceKey, kind: PointerKind, point: CGPoint) {
        let Some(frame) = self.frames.get(key) else {
            return;
        };
        if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
            return;
        }
        let x = (point.x - frame.origin.x) / frame.size.width;
        let y = 1.0 - (point.y - frame.origin.y) / frame.size.height;
        self.send(Command::Pointer {
            kind,
            position: (x as f32, y as f32),
        });
    }

    pub fn capture_unload(&self, request_id: u64) {
        self.send(Command::Capture { request_id });
    }

    pub fn is_playing(&self) -> bool {
        return self.playing;
    }

    pub fn visible(&self) -> &[SurfaceKey] {
        return &self.visible;
    }

    pub fn set_visible(&mut self, mut keys: Vec<SurfaceKey>) {
        keys.sort_by(|a, b| a.space.cmp(&b.space));
        if keys != self.visible {
            self.visible.clone_from(&keys);
            self.send(Command::Visible(keys));
        }
    }

    pub fn dispatch_media(&self, snapshot: &MediaMetadataSnapshot) {
        self.send(Command::Media(Box::new(snapshot.clone())));
    }

    pub fn set_audio_spectrum(&self, snapshot: &AudioSpectrumSnapshot) {
        let mut slot = lock_audio(&self.audio);
        *slot = *snapshot;
    }

    pub fn paused_seconds(&self) -> f64 {
        return self
            .paused_since
            .map_or(0.0, |since| since.elapsed().as_secs_f64());
    }

    pub fn set_load_timer(&mut self, timer: Retained<NSTimer>) {
        self.load_timer = Some(timer);
    }

    pub fn cancel_load_timer(&mut self) {
        cancel_timer(self.load_timer.take());
    }

    pub fn shutdown(&mut self) {
        self.cancel_load_timer();
        self.send(Command::Shutdown);
    }

    pub fn snapshot(&self) -> Option<(&CFRetained<CGImage>, u64)> {
        return self
            .snapshot
            .as_ref()
            .map(|image| (image, self.snapshot_version));
    }

    fn send(&self, command: Command) {
        if self.tx.send(command).is_err() {
            tracing::debug!(item = %self.item, "scene worker is gone");
        }
    }
}

impl Drop for SceneNode {
    fn drop(&mut self) {
        cancel_timer(self.load_timer.take());
        self.layers.clear();
        let _ = self.tx.send(Command::Shutdown);
    }
}

fn setup_size(display_px: (u32, u32), scale: f64) -> Size {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    return Size::new(
        f64::from(display_px.0) / scale,
        f64::from(display_px.1) / scale,
    );
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn pixel_dimension(points: f64, scale: f64) -> u32 {
    let value = (points * scale).round();
    if !value.is_finite() || value <= 1.0 {
        return 1;
    }
    return value.min(f64::from(u32::MAX)) as u32;
}

pub fn first_frame_path(dir: &Path) -> PathBuf {
    return dir.join(FIRST_FRAME_FILE);
}

pub fn storage_path(dir: &Path) -> PathBuf {
    return dir.join(STORAGE_FILE);
}

pub fn read_storage(dir: &Path) -> Option<String> {
    return worker::read_storage(&storage_path(dir));
}

pub fn remove_storage(dir: &Path) {
    let path = storage_path(dir);
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot delete scene storage");
        }
    }
}
