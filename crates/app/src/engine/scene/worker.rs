use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use scene::bundle;
use scene::project::Property;
use scene::render::Renderer;
use scene::render::gpu::Gpu;
use scene::spectrum::Levels;
use scene::wgpu;
use serde_json::Value;

use crate::app::{Event, post};
use crate::engine::catcher::on_screen;
use crate::engine::scene::canvas::{Canvas, Drawn, Exchange, FORMAT, News};
use crate::engine::scene::host::System;
use crate::engine::scene::voices::Voices;
use crate::engine::source::Source;
use crate::model::ItemId;
use crate::platform::pointer;
use crate::platform::sound::Ear;

const STACK: usize = 8 << 20;
const LONGEST_STEP: Duration = Duration::from_millis(100);
const WARM_STEPS: usize = 40;
const WARM_STEP: f32 = 0.05;
const MAX_SIDE: f64 = 4096.0;

#[derive(Debug, Clone)]
pub struct Setup {
    pub path: PathBuf,
    pub engine: Option<PathBuf>,
    pub properties: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    pub playing: bool,
    pub speed: f32,
    pub volume: f32,
    pub manner: Manner,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Manner {
    pub fps: u32,
    pub listen: bool,
}

impl Default for Pace {
    fn default() -> Self {
        return Self { playing: false, speed: 1.0, volume: 0.0, manner: Manner { fps: 30, listen: false } };
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pixels: (u32, u32),
    corner: CGPoint,
    size: CGSize,
}

pub enum Command {
    View(View),
    Pace(Pace),
    Set(String, Value),
    Press(bool),
}

pub struct Worker {
    commands: Sender<Command>,
    exchange: Arc<Exchange>,
}

struct Stage {
    gpu: Rc<Gpu>,
    renderer: Renderer,
    properties: Vec<Property>,
    voices: Voices,
    canvas: Canvas,
    presses: VecDeque<bool>,
    pressed: bool,
    ear: Option<Ear>,
    view: Option<View>,
    pace: Pace,
    last: Instant,
    due: Instant,
    stale: bool,
    fresh: bool,
}

impl View {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn new(layer: CGRect, screen: CGSize, scale: f64) -> Option<Self> {
        let (width, height) = (layer.size.width * scale, layer.size.height * scale);
        let visible = |length: f64| length.is_finite() && length >= 1.0;
        if !visible(width) || !visible(height) {
            return None;
        }
        let reduce = (MAX_SIDE / width.max(height)).min(1.0);
        let side = |length: f64| ((length * reduce).round() as u32).max(1);
        // Core Animation counts from the bottom of the screen, the pointer from its top.
        let corner = CGPoint::new(layer.origin.x, screen.height - layer.origin.y - layer.size.height);
        return Some(Self { pixels: (side(width), side(height)), corner, size: layer.size });
    }

    pub fn show(&self, grip: [f32; 4], screen: CGRect) -> CGRect {
        return on_screen(grip, self.corner, (self.size.width, self.size.height), screen);
    }

    #[allow(clippy::cast_possible_truncation)]
    fn place(&self, point: CGPoint) -> [f32; 2] {
        let across = (point.x - self.corner.x) / self.size.width;
        let down = (point.y - self.corner.y) / self.size.height;
        return [across as f32, down as f32];
    }
}

impl Worker {
    pub(super) fn start(item: ItemId, setup: Setup, source: Source) -> Self {
        Self::spawn(item, setup, move || source.current_for_open())
    }

    fn spawn(item: ItemId, setup: Setup, valid: impl Fn() -> bool + Send + 'static) -> Self {
        let (commands, inbox) = channel();
        let exchange = Arc::new(Exchange::default());
        let shared = Arc::clone(&exchange);
        let body = move || {
            unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0) };
            let work = std::panic::AssertUnwindSafe(|| run(item, &setup, &inbox, &shared, &valid));
            let result = std::panic::catch_unwind(work).unwrap_or_else(|_| Err("the scene crashed".to_string()));
            if let Err(problem) = result {
                shared.fail(problem);
                post(Event::WallpaperChanged { item });
            }
        };
        if let Err(error) = std::thread::Builder::new().name("scene".to_string()).stack_size(STACK).spawn(body) {
            exchange.fail(error.to_string());
            post(Event::WallpaperChanged { item });
        }
        return Self { commands, exchange };
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn news(&self) -> Option<News> {
        return self.exchange.news();
    }

    pub fn grip(&self) -> Option<[f32; 4]> {
        return self.exchange.grip();
    }
}

fn run(
    item: ItemId,
    setup: &Setup,
    inbox: &Receiver<Command>,
    exchange: &Exchange,
    valid: impl Fn() -> bool,
) -> Result<(), String> {
    if !valid() {
        return Err(super::SOURCE_CHANGED.into());
    }
    let mut stage = autoreleasepool(|_| Stage::open(setup))?;
    if !valid() {
        return Err(super::SOURCE_CHANGED.into());
    }
    loop {
        let command = match stage.wait() {
            Some(wait) => inbox.recv_timeout(wait),
            None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match command {
            Ok(command) => stage.obey(command),
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                if autoreleasepool(|_| stage.draw(item, exchange))? {
                    post(Event::WallpaperChanged { item });
                }
            }
        }
    }
}

pub fn open(setup: &Setup) -> Result<(Rc<Gpu>, Renderer, Vec<Property>), String> {
    if crate::staging_active() {
        return Err("Scene rendering is unavailable in staging.".into());
    }
    let gpu = Rc::new(Gpu::open().map_err(|error| error.to_string())?);
    gpu.device.on_uncaptured_error(Arc::new(|error: wgpu::Error| tracing::warn!(%error, "scene drawing failed")));
    let opened = bundle::load(&setup.path, setup.engine.clone()).map_err(|error| error.to_string())?;
    let properties = opened.project.properties.clone();
    let renderer = opened.renderer(Rc::clone(&gpu), Rc::new(System), &setup.properties);
    return Ok((gpu, renderer, properties));
}

impl Stage {
    fn open(setup: &Setup) -> Result<Self, String> {
        let (gpu, renderer, properties) = open(setup)?;
        let now = Instant::now();
        return Ok(Self {
            gpu,
            renderer,
            properties,
            voices: Voices::default(),
            canvas: Canvas::default(),
            presses: VecDeque::new(),
            pressed: false,
            ear: None,
            view: None,
            pace: Pace::default(),
            last: now,
            due: now,
            stale: true,
            fresh: true,
        });
    }

    fn wait(&self) -> Option<Duration> {
        if self.view.is_none() || !(self.pace.playing || self.stale) {
            return None;
        }
        return Some(self.due.saturating_duration_since(Instant::now()));
    }

    fn obey(&mut self, command: Command) {
        match command {
            Command::View(view) => {
                self.stale |= self.view.is_none_or(|old| old.pixels != view.pixels);
                self.view = Some(view);
            }
            Command::Pace(pace) => {
                if pace.playing && !self.pace.playing {
                    self.last = Instant::now();
                    self.due = self.last;
                } else if pace.playing && pace.manner.fps != self.pace.manner.fps {
                    self.due = self.last + frame_interval(pace.manner.fps);
                }
                if !pace.playing || pace.volume <= 0.0 {
                    self.voices.pause();
                }
                if !pace.playing {
                    self.presses.clear();
                    self.pressed = false;
                }
                if !pace.playing || !pace.manner.listen {
                    self.ear = None;
                    self.renderer.hear(&Levels::default());
                }
                self.pace = pace;
            }
            Command::Set(name, value) => {
                if let Some(property) = self.properties.iter().find(|property| property.name == name) {
                    self.renderer.set_property(&name, &property.data(&value));
                    self.stale = true;
                }
            }
            Command::Press(down) if self.pace.playing => self.presses.push_back(down),
            Command::Press(_) => {}
        }
    }

    fn draw(&mut self, item: ItemId, exchange: &Exchange) -> Result<bool, String> {
        let Some(view) = self.view else { return Ok(false) };
        let now = Instant::now();
        let passed = now.duration_since(self.last).min(LONGEST_STEP);
        self.last = now;
        self.due = now + frame_interval(self.pace.manner.fps);
        if self.fresh && !self.pace.playing {
            (0..WARM_STEPS).for_each(|_| self.renderer.advance(WARM_STEP));
        }
        // One change a frame, so a tap shorter than a frame still presses and lets go.
        self.pressed = self.presses.pop_front().unwrap_or(self.pressed);
        if let Some(point) = pointer::location() {
            self.renderer.point(view.place(point), self.pressed);
        }
        if self.pace.playing && self.pace.manner.listen && self.renderer.listens() {
            if self.ear.is_none() {
                self.ear = Ear::open();
            }
            if let Some(ear) = &mut self.ear {
                self.renderer.hear(ear.levels(passed.as_secs_f32()));
            }
        }
        self.renderer.advance(if self.pace.playing { passed.as_secs_f32() * self.pace.speed } else { 0.0 });
        if self.pace.playing && self.pace.volume > 0.0 {
            self.voices.update(&self.renderer, self.pace.volume);
        }
        let (width, height) = view.pixels;
        // Every new frame also looks after a button that is let go unnoticed.
        let always = self.pressed;
        let paint = |target: &wgpu::TextureView| {
            if always {
                self.renderer.draw(target, FORMAT, width, height);
            }
            return always || self.renderer.redraw(target, FORMAT, width, height);
        };
        let drawn = self.canvas.draw(&self.gpu, exchange, view.pixels, paint)?;
        // A scene too heavy for this Mac still leaves a part of the time to other apps.
        self.due = self.due.max(Instant::now() + now.elapsed() / 4);
        let frame = match drawn {
            Drawn::New(frame) => Some(frame),
            Drawn::Same => None,
            Drawn::Nowhere => return Ok(false),
        };
        self.stale = false;
        if std::mem::take(&mut self.fresh) {
            for problem in self.renderer.problems() {
                tracing::info!(%item, %problem, "a part of the scene is left out");
            }
        }
        let regripped = exchange.regrip(if self.pace.playing { self.renderer.grip() } else { None });
        return Ok(frame.is_some_and(|frame| exchange.offer(frame)) || regripped);
    }
}

fn frame_interval(fps: u32) -> Duration {
    Duration::from_secs_f64(1.0 / f64::from(fps.max(1)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::engine::scene::canvas::tests::first_pixel;

    const BLINK: &str =
        "let on = false; export function update(value) { on = !on; return new Vec3(on ? 1 : 0, 0.5, 0); }";

    fn sample(folder: &std::path::Path) -> Setup {
        return colored(folder, &json!("1 0.5 0"));
    }

    fn colored(folder: &std::path::Path, color: &Value) -> Setup {
        let size = json!({ "width": 320, "height": 180 });
        let scene = json!({ "general": { "clearcolor": color, "orthogonalprojection": size } }).to_string();
        let project = r#"{"type":"scene","file":"scene.json","title":"Plain"}"#;
        let files: [(&str, &[u8]); 2] = [("scene.json", scene.as_bytes()), ("project.json", project.as_bytes())];
        let path = folder.join("plain.pkg");
        std::fs::write(&path, scene::package::pack(&files).expect("pack")).expect("write");
        return Setup { path, engine: Some(folder.to_path_buf()), properties: BTreeMap::new() };
    }

    fn close(pixel: &[u8], expected: [u8; 4]) -> bool {
        return expected.iter().zip(pixel).all(|(want, have)| want.abs_diff(*have) <= 1);
    }

    fn wait(worker: &Worker) -> News {
        for _ in 0..1000 {
            if let Some(news) = worker.news() {
                return news;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the scene drew nothing for ten seconds");
    }

    #[test]
    fn actual_scene_worker_rejects_replaced_managed_source_before_renderer_open() {
        let dir = tempfile::tempdir().expect("fixture");
        let paths = crate::paths::Paths::at(dir.path().join("control"));
        paths.ensure().expect("owned root");
        let id = ItemId::new_v4();
        let path = paths.wallpapers_dir().join(format!("{id}.pkg"));
        std::fs::write(&path, b"owned source").unwrap();
        let foreign = dir.path().join("foreign.pkg");
        std::fs::write(&foreign, b"foreign sentinel").unwrap();
        let item: crate::model::Item = serde_json::from_value(json!({
            "id": id, "kind": "scene", "path": path, "title": "fixture", "added_at": "1970-01-01T00:00:00Z"
        }))
        .unwrap();
        let source = Source::capture(&paths, &item, crate::paths::Visibility::Public).expect("owned source");
        let setup =
            Setup { path: source.path.clone(), engine: Some(dir.path().to_path_buf()), properties: BTreeMap::new() };
        let parked = dir.path().join("parked.pkg");
        std::fs::rename(&source.path, &parked).unwrap();
        std::os::unix::fs::symlink(&foreign, &source.path).unwrap();
        let worker = Worker::start(id, setup, source.clone());
        assert!(matches!(wait(&worker), News::Problem(problem) if problem == super::super::SOURCE_CHANGED));
        std::fs::remove_file(&source.path).unwrap();
        std::fs::rename(parked, &source.path).unwrap();
        assert!(source.current_for_open());
        assert_eq!(std::fs::read(foreign).unwrap(), b"foreign sentinel");
    }

    #[test]
    fn a_scene_is_drawn_on_its_own_thread() {
        if Gpu::open().is_err() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let worker = Worker::spawn(ItemId::nil(), sample(dir.path()), || true);
        let screen = CGSize::new(320.0, 180.0);
        worker.send(Command::View(View::new(rect(0.0, 0.0, 320.0, 180.0), screen, 1.0).expect("view")));
        let News::Frame(paused) = wait(&worker) else { panic!("a paused scene still shows a frame") };
        assert!(close(&first_pixel(&paused), [0, 128, 255, 255]), "{:?}", first_pixel(&paused));
        worker.send(Command::Pace(Pace { playing: true, ..Pace::default() }));
        std::thread::sleep(Duration::from_millis(500));
        while worker.news().is_some() {}
        std::thread::sleep(Duration::from_millis(300));
        assert!(worker.news().is_none(), "a scene where nothing moves rests");
        let moving = colored(dir.path(), &json!({ "value": "1 0.5 0", "script": BLINK }));
        let worker = Worker::spawn(ItemId::nil(), moving, || true);
        worker.send(Command::View(View::new(rect(0.0, 0.0, 320.0, 180.0), screen, 1.0).expect("view")));
        worker.send(Command::Pace(Pace { playing: true, ..Pace::default() }));
        let shown = (0..5).filter(|_| matches!(wait(&worker), News::Frame(_))).count();
        assert_eq!(shown, 5, "one that moves keeps drawing");
        let mut broken = sample(dir.path());
        broken.path = dir.path().join("gone.pkg");
        assert!(matches!(wait(&Worker::spawn(ItemId::nil(), broken, || true)), News::Problem(_)));
    }

    #[test]
    fn stills_have_the_shape_of_the_scene() {
        if Gpu::open().is_err() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let still = crate::engine::scene::still(&sample(dir.path()), 0.0, 640).expect("still");
        assert_eq!((still.width, still.height), (640, 360));
        assert!(close(&still.pixels, [255, 128, 0, 255]), "{:?}", &still.pixels[..4]);
        let image = crate::media::orient::image_from_pixels(still.width, still.height, &still.pixels).expect("image");
        assert_eq!(objc2_core_graphics::CGImage::width(Some(&image)), 640);
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
        return CGRect::new(CGPoint::new(x, y), CGSize::new(width, height));
    }

    #[test]
    fn the_pointer_is_found_inside_a_cropped_scene() {
        let screen = CGSize::new(1600.0, 1000.0);
        let view = View::new(rect(-88.0, 0.0, 1776.0, 1000.0), screen, 2.0).expect("view");
        assert_eq!(view.pixels, (3552, 2000));
        let [across, down] = view.place(CGPoint::new(800.0, 250.0));
        assert!((across - 0.5).abs() < 1e-6 && (down - 0.25).abs() < 1e-6);
        let raised = View::new(rect(0.0, 100.0, 1600.0, 800.0), screen, 1.0).expect("view");
        assert!(raised.place(CGPoint::new(0.0, 100.0))[1].abs() < 1e-6, "the top edge of the scene");
    }

    #[test]
    fn huge_and_empty_views_are_handled() {
        let screen = CGSize::new(3008.0, 1692.0);
        let view = View::new(rect(0.0, 0.0, 3008.0, 1692.0), screen, 2.0).expect("view");
        assert_eq!(view.pixels, (4096, 2304));
        assert_eq!(View::new(rect(0.0, 0.0, 0.0, 0.0), screen, 2.0), None);
        assert_eq!(View::new(rect(0.0, 0.0, f64::NAN, 5.0), screen, 2.0), None);
    }
}
