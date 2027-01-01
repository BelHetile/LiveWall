use std::collections::{BTreeMap, HashMap};
use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use scene::{
    AudioSpectrumSnapshot, GpuContext, SceneAssetSource, SceneRenderer, SceneSoundPlayer,
    SceneSurface,
};
use serde_json::{Value, json};

use crate::app::{Event, post};
use crate::engine::scene::pacing::{Pacer, Timeline, effective_rate};
use crate::engine::scene::state::{SceneFailure, check_load};
use crate::engine::scene::{
    Command, SceneEvent, SceneNews, SceneUsage, SendLayer, first_frame_path, lock_audio,
};
use crate::model::ItemId;
use crate::platform::pointer::PointerKind;
use crate::platform::spaces::SurfaceKey;

const HIDDEN_REFRESH_INTERVAL: Duration = Duration::from_millis(500);
const STORAGE_SAVE_INTERVAL: Duration = Duration::from_secs(2);
const CHANGED_STILL_DELAY: Duration = Duration::from_millis(250);

pub struct WorkerConfig {
    pub item: ItemId,
    pub generation: u64,
    pub audio: Arc<Mutex<AudioSpectrumSnapshot>>,
    pub dir: PathBuf,
    pub properties: BTreeMap<String, Value>,
    pub shared: Option<PathBuf>,
    pub storage_path: PathBuf,
    pub gpu: Arc<GpuContext>,
    pub display_px: (u32, u32),
    pub fps_limit: u32,
    pub display_hz: u32,
    pub language: &'static str,
    pub start_time: f64,
    pub storage: Option<String>,
}

struct WorkerSurface {
    layer: SendLayer,
    surface: SceneSurface,
    size: (u32, u32),
    reported: bool,
    drawn_at: Option<Instant>,
}

impl WorkerSurface {
    fn new(gpu: &GpuContext, layer: SendLayer, size: (u32, u32)) -> Result<Self, String> {
        let surface = unsafe { SceneSurface::new(gpu, layer.ptr(), size) }
            .map_err(|error| error.to_string())?;
        return Ok(Self {
            layer,
            surface,
            size,
            reported: false,
            drawn_at: None,
        });
    }

    fn resize(&mut self, gpu: &GpuContext, size: (u32, u32)) -> bool {
        let size = (size.0.max(1), size.1.max(1));
        if size == self.size {
            return false;
        }
        self.surface.resize(gpu, size);
        self.size = size;
        return true;
    }

    fn recreate(&mut self, gpu: &GpuContext) -> Result<(), String> {
        let surface = unsafe { SceneSurface::new(gpu, self.layer.ptr(), self.size) }
            .map_err(|error| error.to_string())?;
        self.surface = surface;
        return Ok(());
    }
}

pub fn spawn(config: WorkerConfig, rx: Receiver<Command>) {
    let (item, generation) = (config.item, config.generation);
    let spawned = std::thread::Builder::new()
        .name(format!("scene-{item}"))
        .spawn(move || {
            let played = std::panic::catch_unwind(AssertUnwindSafe(|| {
                return Worker::load(&config)?.run(&rx);
            }));
            if let Err(reason) = played.unwrap_or(Err(SceneFailure::Crashed)) {
                config.post(SceneNews::Failed(reason));
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%item, %error, "cannot start a scene worker");
        post(Event::Scene(SceneEvent {
            item,
            generation,
            news: SceneNews::Failed(SceneFailure::Crashed),
        }));
    }
}

impl WorkerConfig {
    fn post(&self, news: SceneNews) {
        post(Event::Scene(SceneEvent {
            item: self.item,
            generation: self.generation,
            news,
        }));
    }
}

#[derive(Default)]
struct Cursor {
    position: Option<(f32, f32)>,
    moved: bool,
}

#[derive(Default)]
struct StillPlan {
    has_first: bool,
    on_pause: bool,
    changed_at: Option<Instant>,
}

struct Worker<'a> {
    config: &'a WorkerConfig,
    renderer: SceneRenderer,
    sound: Option<SceneSoundPlayer>,
    usage: SceneUsage,
    language: &'static str,
    static_scene: bool,
    dirty: bool,
    surfaces: HashMap<SurfaceKey, WorkerSurface>,
    visible: Vec<SurfaceKey>,
    hidden_refresh: Instant,
    clock: Instant,
    timeline: Timeline,
    pacer: Pacer,
    cursor: Cursor,
    stills: StillPlan,
    storage_saved: Instant,
}

impl<'a> Worker<'a> {
    fn load(config: &'a WorkerConfig) -> Result<Self, SceneFailure> {
        let storage = config
            .storage
            .clone()
            .or_else(|| read_storage(&config.storage_path));
        let assets = SceneAssetSource::open(&config.dir, config.shared.as_deref())
            .map_err(|error| SceneFailure::Load(error.to_string()))?
            .with_user_property_overrides(config.properties.clone())
            .with_property_files(config.dir.join("files"))
            .with_saved_storage(storage);
        let mut renderer = SceneRenderer::load_for_viewport(
            &config.gpu,
            &assets,
            scene::wgpu::TextureFormat::Bgra8Unorm,
            Some(config.display_px),
        )
        .map_err(|error| SceneFailure::Load(error.to_string()))?;
        let report = renderer.report();
        let skipped = check_load(
            report.skipped_parts(),
            report.fallback_shaders_used,
            config.shared.as_ref().is_some_and(|dir| dir.is_dir()),
        )?;
        renderer.apply_general_settings(&json!({ "language": config.language }));
        let static_scene = renderer.is_strictly_static();
        let usage = SceneUsage::of(&renderer);
        config.post(SceneNews::Loaded {
            static_scene,
            skipped,
            usage,
        });
        let sounds = renderer.take_sound_specs();
        let sound = (!sounds.is_empty()).then(|| {
            let mut player = SceneSoundPlayer::new(sounds, 0.0);
            player.set_paused(true);
            return player;
        });
        let now = Instant::now();
        return Ok(Self {
            config,
            renderer,
            sound,
            usage,
            language: config.language,
            static_scene,
            dirty: true,
            surfaces: HashMap::new(),
            visible: Vec::new(),
            hidden_refresh: now,
            clock: now,
            timeline: Timeline::at(config.start_time),
            pacer: Pacer::new(effective_rate(config.display_hz, config.fps_limit)),
            cursor: Cursor::default(),
            stills: StillPlan::default(),
            storage_saved: now,
        });
    }

    fn run(mut self, rx: &Receiver<Command>) -> Result<(), SceneFailure> {
        loop {
            if self.config.gpu.is_device_lost() {
                return Err(SceneFailure::DeviceLost);
            }
            self.sync_pacer();
            if self.pacer.due(self.now()) || self.dirty {
                self.draw()?;
            }
            self.capture_due_stills();
            let command = self.next_command(rx);
            for command in command.into_iter().chain(rx.try_iter()) {
                if self.handle(command).is_break() {
                    return Ok(());
                }
            }
        }
    }

    fn now(&self) -> f64 {
        return self.clock.elapsed().as_secs_f64();
    }

    #[allow(clippy::cast_possible_truncation)]
    fn scene_time(&self) -> f32 {
        return self.timeline.time(self.now()) as f32;
    }

    fn sync_pacer(&mut self) {
        let is_active = self.timeline.playing() && !self.static_scene && !self.surfaces.is_empty();
        if is_active && !self.pacer.is_running() {
            self.pacer.start(self.now());
        } else if !is_active {
            self.pacer.stop();
        }
    }

    fn draw(&mut self) -> Result<(), SceneFailure> {
        self.renderer
            .set_audio_spectrum(*lock_audio(&self.config.audio));
        if std::mem::take(&mut self.cursor.moved)
            && let Some((x, y)) = self.cursor.position
        {
            self.renderer.dispatch_cursor_move(x, y);
        }
        let time = self.scene_time();
        let has_presented = self.draw_surfaces(time)?;
        self.dirty = false;
        self.play_sounds();
        let usage = SceneUsage::of(&self.renderer);
        if usage != self.usage {
            self.usage = usage;
            self.config.post(SceneNews::Usage(usage));
        }
        if has_presented && !self.stills.has_first {
            self.stills.has_first = true;
            self.post_still(time, true);
        }
        if self.storage_saved.elapsed() >= STORAGE_SAVE_INTERVAL {
            self.save_storage();
        }
        return Ok(());
    }

    fn draw_surfaces(&mut self, time: f32) -> Result<bool, SceneFailure> {
        let config = self.config;
        let mut has_presented = false;
        for key in keys_to_draw(
            &self.surfaces,
            &self.visible,
            self.dirty,
            &mut self.hidden_refresh,
        ) {
            let Some(target) = self.surfaces.get_mut(&key) else {
                continue;
            };
            let drawn =
                target
                    .surface
                    .draw(&config.gpu, &mut self.renderer, time, self.cursor.position);
            match drawn {
                Ok(true) => {
                    has_presented = true;
                    target.drawn_at = Some(Instant::now());
                    if !target.reported {
                        target.reported = true;
                        config.post(SceneNews::Frame(key));
                    }
                }
                Ok(false) => {}
                Err(_) if config.gpu.is_device_lost() => return Err(SceneFailure::DeviceLost),
                Err(error) => {
                    tracing::warn!(item = %config.item, space = %key.space, %error, "scene surface draw failed");
                    if let Err(error) = target.recreate(&config.gpu) {
                        tracing::warn!(item = %config.item, %error, "cannot recreate scene surface");
                    }
                }
            }
        }
        return Ok(has_presented);
    }

    fn play_sounds(&mut self) {
        let mut triggers = self.renderer.take_sound_triggers();
        let volumes = self.renderer.take_sound_volumes();
        let Some(player) = &mut self.sound else {
            return;
        };
        triggers.sort_unstable();
        triggers.dedup();
        for name in triggers {
            player.play(&name);
        }
        for (name, volume) in volumes {
            player.set_layer_volume(&name, volume);
        }
    }

    fn capture_due_stills(&mut self) {
        let is_due = |at: &mut Instant| Instant::now() >= *at;
        let has_changed = self.stills.changed_at.take_if(is_due).is_some();
        let has_paused = std::mem::take(&mut self.stills.on_pause);
        if has_changed || has_paused {
            self.post_still(self.scene_time(), has_changed);
            self.save_storage();
        }
    }

    fn post_still(&mut self, time: f32, is_first_frame: bool) {
        let image = self.capture(time);
        if is_first_frame && let Ok(image) = &image {
            save_first_frame(&self.config.dir, image.clone());
        }
        self.config.post(SceneNews::Snapshot(image));
    }

    fn capture(&mut self, time: f32) -> Result<CFRetained<CGImage>, String> {
        let (width, height) = self
            .surfaces
            .values()
            .map(|surface| surface.size)
            .max_by_key(|(width, height)| u64::from(*width) * u64::from(*height))
            .unwrap_or(self.config.display_px);
        let (width, height) = (width.max(1), height.max(1));
        let pixels = self
            .renderer
            .render_to_rgba(&self.config.gpu, width, height, time, self.cursor.position)
            .map_err(|error| error.to_string())?;
        return image_of(pixels, width as usize, height as usize)
            .ok_or_else(|| "cannot make an image of the frame".to_string());
    }

    fn save_storage(&mut self) {
        self.storage_saved = Instant::now();
        if let Some(data) = self.renderer.take_storage() {
            persist_storage(&self.config.storage_path, &data);
        }
    }

    fn next_command(&self, rx: &Receiver<Command>) -> Option<Command> {
        let frame = self.pacer.wait(self.now()).map(Duration::from_secs_f64);
        let still = self
            .stills
            .changed_at
            .map(|at| at.saturating_duration_since(Instant::now()));
        let received = match frame.into_iter().chain(still).min() {
            Some(timeout) => rx.recv_timeout(timeout),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        return match received {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Command::Shutdown),
        };
    }

    fn handle(&mut self, command: Command) -> ControlFlow<()> {
        match command {
            Command::Attach { key, layer, size } => self.attach(key, layer, size),
            Command::Detach { key } => {
                self.surfaces.remove(&key);
            }
            Command::Resize { key, size } => {
                if let Some(surface) = self.surfaces.get_mut(&key) {
                    self.dirty |= surface.resize(&self.config.gpu, size);
                }
            }
            Command::Playback {
                playing,
                fps,
                display_hz,
                muted,
                volume,
            } => {
                let now = self.now();
                self.pacer.set_rate(effective_rate(display_hz, fps), now);
                if let Some(player) = &mut self.sound {
                    player.set_muted(muted);
                    player.set_master_volume(volume);
                    player.set_paused(!playing);
                }
                self.set_playing(playing, now);
            }
            Command::Visible(keys) => self.visible = keys,
            Command::Media(snapshot) => {
                self.renderer.dispatch_media(&snapshot);
                self.dirty = true;
            }
            Command::Language(language) => {
                if language != self.language {
                    self.language = language;
                    self.renderer
                        .apply_general_settings(&json!({ "language": language }));
                }
            }
            Command::Pointer { kind, position } => self.point(kind, position),
            Command::Capture { request_id } => {
                let time = self.scene_time();
                let image = self.capture(time);
                self.renderer.destroy();
                self.save_storage();
                self.config.post(SceneNews::Unloaded {
                    request_id,
                    time: f64::from(time),
                    image,
                });
                return ControlFlow::Break(());
            }
            Command::Properties { overrides, preview } => {
                return self.set_properties(&overrides, preview);
            }
            Command::Shutdown => {
                self.renderer.destroy();
                self.save_storage();
                return ControlFlow::Break(());
            }
        }
        return ControlFlow::Continue(());
    }

    fn attach(&mut self, key: SurfaceKey, layer: SendLayer, size: (u32, u32)) {
        self.surfaces.remove(&key);
        match WorkerSurface::new(&self.config.gpu, layer, size) {
            Ok(surface) => {
                self.surfaces.insert(key, surface);
                self.dirty = true;
            }
            Err(error) => {
                tracing::warn!(item = %self.config.item, space = %key.space, %error, "cannot create scene surface");
            }
        }
    }

    fn set_playing(&mut self, playing: bool, now: f64) {
        if playing {
            self.timeline.resume(now);
        } else if self.timeline.playing() {
            self.timeline.pause(now);
            self.stills.on_pause = !self.static_scene && self.stills.has_first;
        }
    }

    fn point(&mut self, kind: PointerKind, position: (f32, f32)) {
        let (x, y) = position;
        self.cursor.position = Some(position);
        match kind {
            PointerKind::Move | PointerKind::Drag => self.cursor.moved = true,
            PointerKind::Down => {
                self.renderer.dispatch_cursor_move(x, y);
                self.renderer.set_pointer_buttons(true, true);
                self.renderer.dispatch_cursor_down(x, y);
            }
            PointerKind::Up => {
                self.renderer.dispatch_cursor_move(x, y);
                self.renderer.set_pointer_buttons(false, false);
                self.renderer.dispatch_cursor_up(x, y);
            }
        }
    }

    fn set_properties(
        &mut self,
        overrides: &BTreeMap<String, Value>,
        preview: bool,
    ) -> ControlFlow<()> {
        if self
            .renderer
            .set_user_property_overrides(&self.config.gpu, overrides)
        {
            self.dirty = true;
            self.stills.changed_at = Some(Instant::now() + CHANGED_STILL_DELAY);
            self.static_scene = self.renderer.is_strictly_static();
            return ControlFlow::Continue(());
        }
        if preview {
            return ControlFlow::Continue(());
        }
        let time = f64::from(self.scene_time());
        self.renderer.destroy();
        let storage = self.renderer.take_storage();
        if let Some(data) = &storage {
            persist_storage(&self.config.storage_path, data);
        }
        self.config.post(SceneNews::NeedsRebuild { time, storage });
        return ControlFlow::Break(());
    }
}

fn keys_to_draw(
    surfaces: &HashMap<SurfaceKey, WorkerSurface>,
    visible: &[SurfaceKey],
    all: bool,
    hidden_refresh: &mut Instant,
) -> Vec<SurfaceKey> {
    if all || !surfaces.keys().any(|key| visible.contains(key)) {
        return surfaces.keys().cloned().collect();
    }
    let mut keys: Vec<SurfaceKey> = surfaces
        .iter()
        .filter(|(key, surface)| visible.contains(key) || !surface.reported)
        .map(|(key, _)| key.clone())
        .collect();
    if hidden_refresh.elapsed() >= HIDDEN_REFRESH_INTERVAL {
        *hidden_refresh = Instant::now();
        let stalest = surfaces
            .iter()
            .filter(|(key, _)| !keys.contains(key))
            .min_by_key(|(_, surface)| surface.drawn_at);
        if let Some((key, _)) = stalest {
            keys.push(key.clone());
        }
    }
    return keys;
}

fn image_of(mut rgba: Vec<u8>, width: usize, height: usize) -> Option<CFRetained<CGImage>> {
    let space = CGColorSpace::new_device_rgb()?;
    let info = CGImageByteOrderInfo::Order32Big.0 | CGImageAlphaInfo::NoneSkipLast.0;
    let context = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            info,
        )
    }?;
    return CGBitmapContextCreateImage(Some(&context));
}

fn save_first_frame(dir: &Path, image: CFRetained<CGImage>) {
    let path = first_frame_path(dir);
    std::thread::spawn(move || {
        let written = crate::media::encode_image(&image, "public.jpeg", "first frame")
            .and_then(|bytes| crate::atomic::write(&path, &bytes));
        if let Err(error) = written {
            tracing::warn!(%error, path = %path.display(), "cannot save the first scene frame");
        }
    });
}

pub fn read_storage(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    return (!text.trim().is_empty()).then_some(text);
}

pub fn persist_storage(path: &Path, data: &str) {
    let written = crate::atomic::write(path, data.as_bytes()).and_then(|()| {
        use std::os::unix::fs::PermissionsExt;
        return std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    });
    if let Err(error) = written {
        tracing::warn!(%error, path = %path.display(), "cannot save scene storage");
    }
}
