mod view;

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSView, NSViewLayerContentsRedrawPolicy};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSTimer;
use objc2_quartz_core::{CALayer, CALayerContentsGravity, kCAGravityResize, kCAGravityResizeAspectFill};
use scene::page::{self, Start, Touch};
use scene::spectrum::Levels;
use serde_json::Value;

use crate::app::{Event, post};
use crate::engine::catcher::on_screen;
use crate::engine::layer::{LayerSet, set_image, without_actions};
pub use crate::engine::page::view::forget;
use crate::engine::page::view::{Location, News, PageView};
use crate::engine::scene::{self as scenes, Change, Pace};
use crate::engine::window::WallpaperWindow;
use crate::model::{Item, ItemId};
use crate::platform::pointer;
use crate::platform::sound::Ear;
use crate::platform::spaces::SurfaceKey;
use crate::platform::{cancel_timer, schedule_timer};

// Time for the first pictures and fonts of a page to appear.
const SETTLE_SECONDS: f64 = 0.4;
const SLOWEST: u32 = 10;
const FASTEST: u32 = 60;
// The original tells pages about sound about thirty times a second.
const HEAR: Duration = Duration::from_millis(30);
const HEALTHY: Duration = Duration::from_mins(1);
const MAX_DEATHS: u32 = 3;
const CRASHING: &str = "the page keeps crashing";
const NO_FILE: &str = "its page is missing";
static NEXT_TICK: AtomicU64 = AtomicU64::new(1);

pub struct PageNode {
    pub layers: LayerSet,
    item: ItemId,
    folder: PathBuf,
    note: Value,
    properties: BTreeMap<String, Value>,
    view: Option<PageView>,
    waiting: bool,
    place: Option<SurfaceKey>,
    shown: bool,
    problem: Option<String>,
    picture: Option<CFRetained<CGImage>>,
    cover: OnceCell<Option<CFRetained<CGImage>>>,
    // Settings get a new number with every change, and a picture shows the ones it was asked for with.
    version: u32,
    pictured: u32,
    asked: Option<u32>,
    pace: Pace,
    paused_since: Option<Instant>,
    beat: Option<u32>,
    timer: Option<Retained<NSTimer>>,
    tick_token: Option<u64>,
    settle: Option<Retained<NSTimer>>,
    settle_token: Option<u64>,
    listens: bool,
    ear: Option<Ear>,
    heard: Instant,
    pointer: Option<CGPoint>,
    grip: Option<[f32; 4]>,
    born: Instant,
    deaths: u32,
}

fn paint(layer: &CALayer, image: &CFRetained<CGImage>, gravity: &CALayerContentsGravity) {
    layer.setContentsGravity(gravity);
    set_image(layer, image);
}

impl PageNode {
    pub fn new(item: &Item) -> Self {
        let folder = PathBuf::from(&item.path);
        return Self {
            layers: LayerSet::default(),
            item: item.id,
            note: page::note(&folder),
            folder,
            properties: item.properties.clone(),
            view: None,
            waiting: false,
            place: None,
            shown: false,
            problem: None,
            picture: None,
            cover: OnceCell::new(),
            version: 0,
            pictured: 0,
            asked: None,
            pace: Pace::default(),
            paused_since: Some(Instant::now()),
            beat: None,
            timer: None,
            tick_token: None,
            settle: None,
            settle_token: None,
            listens: false,
            ear: None,
            heard: Instant::now(),
            pointer: None,
            grip: None,
            born: Instant::now(),
            deaths: 0,
        };
    }

    // A page lives in one window at a time. Every other window shows its picture, which also lies under the page.
    pub fn attach(&mut self, key: &SurfaceKey, window: &WallpaperWindow) {
        let parent = window.view();
        let host = NSView::initWithFrame(NSView::alloc(parent.mtm()), parent.bounds());
        host.setWantsLayer(true);
        host.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::Never);
        if let (Some(layer), Some(picture)) = (host.layer(), &self.picture) {
            paint(&layer, picture, unsafe { kCAGravityResize });
        }
        self.layers.add_view(key, host, parent);
    }

    // AppKit never lets go of a view made before the app runs, and a page is too large to stay for good.
    fn open(&mut self, mtm: MainThreadMarker) {
        if NSApplication::sharedApplication(mtm).isRunning() {
            self.start(mtm);
        } else if !std::mem::replace(&mut self.waiting, true) {
            post(Event::WallpaperChanged { item: self.item });
        }
    }

    fn start(&mut self, mtm: MainThreadMarker) {
        if self.view.is_some() || self.problem.is_some() {
            return;
        }
        let Some(host) = self.place.as_ref().and_then(|place| self.layers.view(place)) else { return };
        let Some(location) = Location::resolve(&self.folder, &self.note) else {
            self.problem = Some(NO_FILE.to_string());
            return;
        };
        // It may rest only after it has drawn itself once.
        let greeting = self.greeting(location.folder(), false);
        self.view = Some(PageView::open(mtm, self.item, host, location, &greeting));
        self.born = Instant::now();
        (self.shown, self.asked, self.listens, self.grip, self.pointer) = (false, None, false, None, None);
    }

    fn greeting(&self, folder: &Path, paused: bool) -> String {
        return page::start(&Start {
            users: page::users(&self.note, &self.properties, folder),
            folders: page::folders(&self.note, &self.properties, folder),
            fps: self.pace.manner.fps,
            loudness: self.pace.volume,
            paused,
        });
    }

    pub fn apply(&mut self, mtm: MainThreadMarker, pace: Pace, here: Option<SurfaceKey>) {
        let old = std::mem::replace(&mut self.pace, pace);
        if pace.playing != old.playing {
            self.paused_since = (!pace.playing).then(Instant::now);
        }
        let stays = self.place.clone().filter(|place| self.layers.view(place).is_some());
        let next = here.or(stays).or_else(|| self.layers.keys().next().cloned());
        let moved = next != self.place;
        self.place = next;
        if self.view.is_none() {
            if pace.playing || self.picture.is_none() {
                self.open(mtm);
            }
            return;
        }
        if moved
            && let (Some(view), Some(host)) =
                (&self.view, self.place.as_ref().and_then(|place| self.layers.view(place)))
        {
            view.show_in(host);
            self.shoot();
        }
        let Some(view) = &self.view else { return };
        if pace.volume.to_bits() != old.volume.to_bits() {
            view.run(&page::volume(pace.volume));
        }
        if pace.manner.fps != old.manner.fps {
            view.run(&page::rate(pace.manner.fps));
        }
        if self.shown && pace.playing != old.playing {
            self.rest(!pace.playing);
        }
        self.wind();
    }

    // A resting page is hidden behind its latest picture.
    fn rest(&mut self, on: bool) {
        let Some(view) = &self.view else { return };
        view.run(&page::pause(on));
        view.hush(on);
        if on {
            self.shoot();
        } else {
            view.hide(false);
        }
    }

    fn shoot(&mut self) {
        if let Some(view) = self.view.as_ref().filter(|_| self.asked.is_none()) {
            self.asked = Some(self.version);
            view.shoot();
        }
    }

    fn wind(&mut self) {
        let playing = self.shown && self.is_playing();
        let beat = playing.then_some(self.pace.manner.fps.clamp(SLOWEST, FASTEST));
        if !playing || !self.pace.manner.listen {
            self.ear = None;
        }
        if beat == self.beat {
            return;
        }
        self.beat = beat;
        cancel_timer(self.timer.take());
        let item = self.item;
        self.tick_token = beat.map(|_| NEXT_TICK.fetch_add(1, Ordering::Relaxed));
        self.timer = beat
            .zip(self.tick_token)
            .map(|(fps, token)| schedule_timer(1.0 / f64::from(fps), true, move || Event::PageTick { item, token }));
    }

    fn settle(&mut self) {
        if self.settle_token.is_none() && self.asked.is_none() {
            let item = self.item;
            let token = NEXT_TICK.fetch_add(1, Ordering::Relaxed);
            self.settle_token = Some(token);
            self.settle = Some(schedule_timer(SETTLE_SECONDS, false, move || Event::PageTick { item, token }));
        }
    }

    fn cancel_settle(&mut self) {
        self.settle_token = None;
        cancel_timer(self.settle.take());
    }

    pub fn tick(&mut self, token: u64) {
        if self.settle_token == Some(token) {
            self.cancel_settle();
            if !self.shown {
                self.shoot();
            }
            return;
        }
        // A queued event from an earlier timer/view must not act on its replacement.
        if self.tick_token != Some(token) || !self.shown {
            return;
        }
        let Some(view) = self.view.as_ref().filter(|view| self.pace.playing && view.keeps_up()) else { return };
        let mut script = String::new();
        let passed = self.heard.elapsed();
        if self.listens && passed >= HEAR {
            self.heard = Instant::now();
            // Pages move on with every call, so silence is told as well.
            let levels = if self.pace.manner.listen {
                page::hear(self.ear.get_or_insert_with(Ear::open).levels(passed.as_secs_f32()))
            } else {
                page::hear(&Levels::default())
            };
            script.push_str(&levels);
        }
        if let Some(point) = pointer::location().filter(|point| self.pointer != Some(*point)) {
            self.pointer = Some(point);
            let _ = write!(script, ";{}", page::point(Touch::Move, point.x, point.y));
        }
        if !script.is_empty() {
            view.run(&script);
        }
    }

    pub fn press(&self, down: bool) {
        let (Some(view), Some(point)) = (&self.view, pointer::location()) else { return };
        if !down {
            view.clicked();
        }
        view.run(&page::point(if down { Touch::Down } else { Touch::Up }, point.x, point.y));
    }

    pub fn grip(&self, screen: CGRect) -> Option<CGRect> {
        let grip = self.grip.filter(|_| self.shown && self.is_playing())?;
        return Some(on_screen(grip, CGPoint::ZERO, (screen.size.width, screen.size.height), screen));
    }

    pub fn set_property(&mut self, name: &str, value: &Value) {
        self.properties.insert(name.to_string(), value.clone());
        self.version += 1;
        let Some(view) = &self.view else { return };
        if let Some(note) = page::users(&self.note, &self.properties, view.folder()).get(name) {
            view.run(&page::change(name, note));
        }
        if let Some(files) = page::folders(&self.note, &self.properties, view.folder()).get(name) {
            view.run(&page::folder(name, files));
        }
    }

    // The files have moved, and an open page would go on looking for them in the old place.
    pub fn set_path(&mut self, path: &str) {
        if self.folder != Path::new(path) {
            self.folder = PathBuf::from(path);
            self.close();
        }
    }

    pub fn update(&mut self, mtm: MainThreadMarker) -> Change {
        if std::mem::take(&mut self.waiting) {
            self.start(mtm);
        }
        let mut change = Change::Nothing;
        for news in self.view.as_ref().map(PageView::news).unwrap_or_default() {
            match news {
                // It has loaded itself anew, and knows only the settings it was opened with.
                News::Drawn if self.shown => {
                    if let Some(view) = &self.view {
                        view.run(&self.greeting(view.folder(), !self.pace.playing));
                    }
                }
                News::Drawn => self.settle(),
                News::Shot(picture) => change = self.receive(picture),
                News::Listens(on) => self.listens = on,
                News::Grip(grip) => self.grip = grip,
                News::Died => {
                    self.deaths = if self.born.elapsed() > HEALTHY { 1 } else { self.deaths + 1 };
                    tracing::warn!(item = %self.item, deaths = self.deaths, "the page crashed");
                    self.close();
                    if self.deaths > MAX_DEATHS {
                        return self.fail(CRASHING.to_string());
                    }
                    self.open(mtm);
                    break;
                }
                News::Failed(problem) => return self.fail(problem),
            }
        }
        return change;
    }

    fn fail(&mut self, problem: String) -> Change {
        tracing::warn!(item = %self.item, %problem, "cannot show the page");
        self.close();
        self.problem = Some(problem);
        return Change::Failed;
    }

    fn receive(&mut self, picture: Option<CFRetained<CGImage>>) -> Change {
        let first = self.picture.is_none();
        let opened = !std::mem::replace(&mut self.shown, true);
        self.cancel_settle();
        self.pictured = self.asked.take().unwrap_or(self.version);
        if let Some(picture) = picture {
            without_actions(|| {
                self.layers.iter().for_each(|layer| paint(layer, &picture, unsafe { kCAGravityResize }));
            });
            self.picture = Some(picture);
        }
        if let Some(view) = &self.view {
            if opened {
                view.reveal();
            } else if !self.pace.playing {
                view.hide(true);
            }
        }
        if opened && !self.pace.playing {
            self.rest(true);
        }
        self.wind();
        return if opened && first { Change::First } else { Change::Pictured };
    }

    // The page as it looks with its present settings, once there is such a picture.
    pub fn portrait(&mut self) -> Option<CFRetained<CGImage>> {
        if self.pictured != self.version {
            self.shoot();
            return None;
        }
        return self.picture.clone();
    }

    pub fn show_cover(&self, key: &SurfaceKey, max_px: usize) {
        if self.picture.is_some() {
            return;
        }
        let image = self.cover.get_or_init(|| scenes::cover(&self.folder, max_px));
        if let (Some(image), Some(layer)) = (image, self.layers.layer(key)) {
            without_actions(|| paint(&layer, image, unsafe { kCAGravityResizeAspectFill }));
        }
    }

    pub fn ready(&self) -> bool {
        return self.shown || self.picture.is_some() || self.problem.is_some();
    }

    pub fn problem(&self) -> Option<&str> {
        return self.problem.as_deref();
    }

    pub fn is_playing(&self) -> bool {
        return self.pace.playing && self.view.is_some();
    }

    pub fn loaded(&self) -> bool {
        return self.view.is_some() && self.shown;
    }

    pub fn unloaded(&self) -> bool {
        return self.view.is_none() && self.picture.is_some() && self.problem.is_none();
    }

    pub fn paused_seconds(&self) -> f64 {
        return self.paused_since.map_or(0.0, |since| since.elapsed().as_secs_f64());
    }

    pub fn close(&mut self) {
        self.view = None;
        self.shown = false;
        self.waiting = false;
        self.asked = None;
        self.listens = false;
        self.grip = None;
        self.pointer = None;
        self.heard = Instant::now();
        self.cancel_settle();
        // Keep the most recent valid picture and associated version for the paused surface.
        self.wind();
    }
}

impl Drop for PageNode {
    fn drop(&mut self) {
        self.cancel_settle();
        cancel_timer(self.timer.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn closing_a_page_invalidates_old_ticks_and_snapshot_request_but_keeps_picture() {
        let dir = tempfile::tempdir().expect("tempdir");
        let item: Item = serde_json::from_value(json!({
            "id": ItemId::nil(), "kind": "web", "path": dir.path(),
            "title": "test", "added_at": "2024-01-01T00:00:00Z"
        }))
        .expect("item");
        let mut page = PageNode::new(&item);
        page.picture = crate::media::orient::image_from_pixels(1, 1, &[10, 20, 30, 255]);
        let original = page.picture.clone().expect("picture");
        page.shown = true;
        page.waiting = true;
        page.asked = Some(2);
        page.version = 2;
        page.pictured = 1;
        page.listens = true;
        page.pointer = Some(CGPoint::new(2.0, 3.0));
        page.grip = Some([0.0, 0.0, 1.0, 1.0]);
        page.beat = Some(30);
        page.tick_token = Some(42);
        page.settle_token = Some(43);
        page.close();
        page.tick(42);
        page.tick(43);
        assert!(page.asked.is_none() && page.settle_token.is_none() && page.tick_token.is_none());
        assert!(!page.shown && !page.waiting && !page.listens);
        assert!(page.pointer.is_none() && page.grip.is_none());
        assert_eq!(page.pictured, 1);
        assert_eq!(page.version, 2);
        assert_eq!(page.picture.as_deref().map(std::ptr::from_ref), Some(std::ptr::from_ref(&*original)));
    }
}
