mod view;

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSEvent, NSView, NSViewLayerContentsRedrawPolicy, NSWindowOcclusionState};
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
#[cfg(feature = "test-support")]
pub use crate::engine::page::view::check_forgetting;
pub use crate::engine::page::view::forget;
use crate::engine::page::view::{Location, News, PageView};
use crate::engine::scene::{self as scenes, Change, Pace};
use crate::engine::source::Source;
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
const IDLE_POINTER_HZ: u32 = 8;
const POINTER_ACTIVE: Duration = Duration::from_millis(450);
// The original tells pages about sound about thirty times a second.
const HEAR: Duration = Duration::from_millis(30);
const HEALTHY: Duration = Duration::from_mins(1);
const MAX_DEATHS: u32 = 3;
const CRASHING: &str = "the page keeps crashing";
const NO_FILE: &str = "its page is missing";
const SOURCE_CHANGED: &str = "the files of this wallpaper have changed or cannot be read";
const MAX_SNAPSHOT_FAILURES: u8 = 2;
// Seconds until a page that found no network is opened again.
const RETRY_AFTER: [f64; 4] = [5.0, 15.0, 60.0, 120.0];
static NEXT_TICK: AtomicU64 = AtomicU64::new(1);

/// What the next `update` has to do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Next {
    #[default]
    Nothing,
    Open,
    TellProblem,
}

pub struct PageNode {
    pub layers: LayerSet,
    item: ItemId,
    folder: PathBuf,
    source: Source,
    note: Value,
    properties: BTreeMap<String, Value>,
    view: Option<PageView>,
    next: Next,
    place: Option<SurfaceKey>,
    shown: bool,
    problem: Option<String>,
    picture: Option<CFRetained<CGImage>>,
    cover: OnceCell<Option<CFRetained<CGImage>>>,
    // Settings get a new number with every change, and a picture shows the ones it was asked for with.
    version: u32,
    pictured: u32,
    asked: Option<u32>,
    snapshot_failures: Option<(u32, u8)>,
    pace: Pace,
    paused_since: Option<Instant>,
    beat: Option<u32>,
    timer: Option<Retained<NSTimer>>,
    tick_token: Option<u64>,
    settle: Option<Retained<NSTimer>>,
    settle_token: Option<u64>,
    retry: Option<(u64, Retained<NSTimer>)>,
    retries: usize,
    /// Whether the library was told that it cannot be shown.
    failed: bool,
    listens: bool,
    ear: Option<Ear>,
    heard: Instant,
    pointer: Option<CGPoint>,
    appkit_pointer: Option<CGPoint>,
    occlusion: Option<NSWindowOcclusionState>,
    moved_at: Option<Instant>,
    grip: Option<[f32; 4]>,
    born: Instant,
    deaths: u32,
}

fn tick_rate(playing: bool, fps: u32, listens: bool, moving: bool) -> Option<u32> {
    let ceiling = fps.clamp(SLOWEST, FASTEST);
    let idle = if listens { 30 } else { IDLE_POINTER_HZ };
    return playing.then_some(if moving { ceiling } else { ceiling.min(idle) });
}

fn paint(layer: &CALayer, image: &CFRetained<CGImage>, gravity: &CALayerContentsGravity) {
    layer.setContentsGravity(gravity);
    set_image(layer, image);
}

impl PageNode {
    pub(super) fn new(item: &Item, source: Source) -> Self {
        let folder = source.path.clone();
        let verified = source.current_for_open();
        return Self {
            layers: LayerSet::default(),
            item: item.id,
            note: if verified { page::note(&folder) } else { Value::Null },
            folder,
            source,
            properties: item.properties.clone(),
            view: None,
            next: Next::Nothing,
            place: None,
            shown: false,
            problem: (!verified).then(|| SOURCE_CHANGED.to_owned()),
            picture: None,
            cover: OnceCell::new(),
            version: 0,
            pictured: 0,
            asked: None,
            snapshot_failures: None,
            pace: Pace::default(),
            paused_since: Some(Instant::now()),
            beat: None,
            timer: None,
            tick_token: None,
            settle: None,
            settle_token: None,
            retry: None,
            retries: 0,
            failed: false,
            listens: false,
            ear: None,
            heard: Instant::now(),
            pointer: None,
            appkit_pointer: None,
            occlusion: None,
            moved_at: None,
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
        } else {
            self.next_is(Next::Open);
        }
    }

    fn next_is(&mut self, next: Next) {
        if std::mem::replace(&mut self.next, next) != next {
            post(Event::WallpaperChanged { item: self.item });
        }
    }

    fn verify_open_source(&mut self) -> bool {
        if !self.source.current_for_open() {
            self.problem = Some(SOURCE_CHANGED.into());
            return false;
        }
        if self.problem.as_deref() == Some(SOURCE_CHANGED) {
            self.note = page::note(&self.folder);
            self.problem = None;
        }
        true
    }

    fn start(&mut self, mtm: MainThreadMarker) {
        if self.view.is_some() {
            return;
        }
        let known = self.problem.is_some();
        self.create(mtm);
        if !known && self.problem.is_some() {
            // The wallpaper it replaces may still wait for it.
            self.next_is(Next::TellProblem);
        }
    }

    fn create(&mut self, mtm: MainThreadMarker) {
        if !self.verify_open_source() || self.problem.is_some() {
            return;
        }
        let Some(location) = Location::resolve(&self.folder, &self.note) else {
            self.problem = Some(NO_FILE.to_string());
            return;
        };
        // It may rest only after it has drawn itself once.
        let greeting = self.greeting(location.folder(), false);
        if !self.verify_open_source() {
            return;
        }
        let Some(host) = self.place.as_ref().and_then(|place| self.layers.view(place)) else { return };
        let Some(view) = PageView::open(mtm, self.item, host, location, &greeting) else {
            self.problem = Some("Web wallpaper rendering is unavailable in staging.".into());
            return;
        };
        view.mute(self.pace.volume <= 0.0);
        self.view = Some(view);
        self.born = Instant::now();
        self.snapshot_failures = None;
        self.appkit_pointer = None;
        self.moved_at = None;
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
            self.appkit_pointer = None;
            view.show_in(host);
            self.shoot();
        }
        let Some(view) = &self.view else { return };
        if pace.volume.to_bits() != old.volume.to_bits() {
            view.run(&page::volume(pace.volume));
            view.mute(pace.volume <= 0.0);
        }
        if pace.manner.fps != old.manner.fps {
            view.run(&page::rate(pace.manner.fps));
        }
        if self.shown && pace.playing != old.playing {
            self.rest(!pace.playing);
        }
        self.coverage_changed();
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

    fn failed_current_snapshot(&self) -> bool {
        self.snapshot_failures
            .is_some_and(|(version, failures)| version == self.version && failures >= MAX_SNAPSHOT_FAILURES)
    }

    // Before it has drawn itself a page is white. The first picture is taken by `tick`, and then the page can be seen.
    fn shoot(&mut self) {
        if self.shown {
            self.take_picture();
        }
    }

    fn take_picture(&mut self) {
        if let Some(view) = self.view.as_ref().filter(|_| self.asked.is_none() && !self.failed_current_snapshot()) {
            self.asked = Some(self.version);
            view.shoot();
        }
    }

    pub(super) fn coverage_changed(&mut self) {
        self.occlusion = self
            .place
            .as_ref()
            .and_then(|place| self.layers.view(place))
            .and_then(NSView::window)
            .map(|window| window.occlusionState());
        if !self.pointer_visible() {
            self.appkit_pointer = None;
        }
        self.wind();
    }

    fn pointer_visible(&self) -> bool {
        self.occlusion.is_none_or(|state| state.contains(NSWindowOcclusionState::Visible))
    }

    fn wind(&mut self) {
        let playing = self.shown && self.is_playing() && self.pointer_visible();
        let moving = self.moved_at.is_some_and(|last| last.elapsed() < POINTER_ACTIVE);
        let beat = tick_rate(playing, self.pace.manner.fps, self.listens, moving);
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

    fn retry_later(&mut self) {
        let item = self.item;
        let token = NEXT_TICK.fetch_add(1, Ordering::Relaxed);
        let pause = RETRY_AFTER[self.retries.min(RETRY_AFTER.len() - 1)];
        self.retries += 1;
        self.cancel_retry();
        self.retry = Some((token, schedule_timer(pause, false, move || Event::PageTick { item, token })));
    }

    fn cancel_retry(&mut self) {
        cancel_timer(self.retry.take().map(|(_, timer)| timer));
    }

    /// The network often comes back a moment after the Mac does.
    pub fn on_wake(&mut self) {
        if self.retry.is_some() {
            self.retries = 0;
            self.retry_later();
        }
    }

    pub fn tick(&mut self, token: u64) {
        if self.retry.as_ref().is_some_and(|(known, _)| *known == token) {
            self.cancel_retry();
            self.problem = None;
            // A paused one with a picture is opened when it plays again.
            if self.pace.playing || self.picture.is_none() {
                self.next_is(Next::Open);
            }
            return;
        }
        if self.settle_token == Some(token) {
            self.cancel_settle();
            if !self.shown {
                self.take_picture();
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
            if self.pace.manner.listen && self.ear.is_none() {
                self.ear = Ear::open();
            }
            let levels = if self.pace.manner.listen {
                self.ear
                    .as_mut()
                    .map_or_else(|| page::hear(&Levels::default()), |ear| page::hear(ear.levels(passed.as_secs_f32())))
            } else {
                page::hear(&Levels::default())
            };
            script.push_str(&levels);
        }
        // AppKit's location does not allocate a CGEvent. Translate to the page's coordinate system only after motion.
        let mouse = NSEvent::mouseLocation();
        if self.appkit_pointer != Some(mouse)
            && let Some(point) = pointer::location()
        {
            self.appkit_pointer = Some(mouse);
            self.moved_at = Some(Instant::now());
            self.pointer = Some(point);
            let _ = write!(script, ";{}", page::point(Touch::Move, point.x, point.y));
        }
        if !script.is_empty() {
            view.run(&script);
        }
        self.wind();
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

    pub fn update(&mut self, mtm: MainThreadMarker) -> Change {
        if self.next == Next::Open {
            self.next = Next::Nothing;
            self.start(mtm);
        }
        if std::mem::take(&mut self.next) == Next::TellProblem {
            return Change::Failed;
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
                News::Listens(on) => {
                    self.listens = on;
                    self.wind();
                }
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
                News::Failed { problem, offline } => {
                    let change = self.fail(problem);
                    if offline {
                        self.retry_later();
                    }
                    return change;
                }
            }
        }
        return change;
    }

    fn fail(&mut self, problem: String) -> Change {
        tracing::warn!(item = %self.item, %problem, "cannot show the page");
        self.close();
        self.problem = Some(problem);
        self.failed = true;
        return Change::Failed;
    }

    fn receive(&mut self, picture: Option<CFRetained<CGImage>>) -> Change {
        let first = self.picture.is_none();
        let opened = !std::mem::replace(&mut self.shown, true);
        self.cancel_settle();
        let requested = self.asked.take().unwrap_or(self.version);
        if let Some(picture) = picture {
            self.pictured = requested;
            self.snapshot_failures = None;
            without_actions(|| {
                self.layers.iter().for_each(|layer| paint(layer, &picture, unsafe { kCAGravityResize }));
            });
            self.picture = Some(picture);
        } else {
            // A failed screenshot must not mark the previous image as the new
            // property revision. The old frame can stay on screen, but never
            // publish it under a new still cache key. Bound retries per view/revision.
            let failures = self
                .snapshot_failures
                .filter(|(version, _)| *version == requested)
                .map_or(1, |(_, attempts)| attempts.saturating_add(1));
            self.snapshot_failures = Some((requested, failures));
        }
        if let Some(view) = &self.view {
            if opened {
                view.reveal();
            } else if !self.pace.playing && self.picture.is_some() {
                view.hide(true);
            }
        }
        if opened && !self.pace.playing {
            self.rest(true);
        }
        self.retries = 0;
        self.wind();
        // The library still shows the problem of a page that is there again.
        let back = opened && std::mem::take(&mut self.failed);
        return if opened && first || back { Change::First } else { Change::Pictured };
    }

    // The page as it looks with its present settings, once there is such a picture.
    pub fn portrait(&mut self) -> Option<CFRetained<CGImage>> {
        if self.picture.is_none() || self.pictured != self.version {
            self.shoot();
            return None;
        }
        return self.picture.clone();
    }

    // An unloaded page cannot generate a new portrait until it is opened;
    // after bounded snapshot failures fall back to the separately keyed author cover.
    pub(super) fn portrait_unavailable(&self) -> bool {
        self.view.is_none() || self.failed_current_snapshot()
    }

    pub fn show_cover(&self, key: &SurfaceKey, max_px: usize) {
        if self.picture.is_some() || (self.cover.get().is_none() && !self.source.current_for_open()) {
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
        self.next = Next::Nothing;
        self.asked = None;
        self.snapshot_failures = None;
        self.listens = false;
        self.grip = None;
        self.pointer = None;
        self.appkit_pointer = None;
        self.moved_at = None;
        self.heard = Instant::now();
        self.cancel_settle();
        // Keep the most recent valid picture and associated version for the paused surface.
        self.wind();
    }
}

impl Drop for PageNode {
    fn drop(&mut self) {
        self.cancel_settle();
        self.cancel_retry();
        cancel_timer(self.timer.take());
    }
}

#[cfg(any(test, feature = "test-support"))]
fn sample(html: &str) -> (tempfile::TempDir, PageNode) {
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = crate::paths::Paths::at(dir.path().join("control"));
    paths.ensure().expect("owned root");
    let id = ItemId::new_v4();
    let folder = paths.wallpapers_dir().join(id.to_string());
    std::fs::create_dir(&folder).expect("owned page");
    std::fs::write(folder.join("project.json"), br#"{"type":"web","file":"index.html"}"#).unwrap();
    std::fs::write(folder.join("index.html"), html).unwrap();
    let item: Item = serde_json::from_value(serde_json::json!({
        "id": id, "kind": "web", "path": folder,
        "title": "test", "added_at": "2024-01-01T00:00:00Z"
    }))
    .expect("item");
    let source = Source::capture(&paths, &item, crate::paths::Visibility::Public).expect("owned page source");
    return (dir, PageNode::new(&item, source));
}

/// A page is white until it has drawn itself. The desktop asks for its picture at once and must not get that one. Nobody
/// has to see the page for it, this window has never been on the screen as far as `AppKit` knows.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn check_first_picture(mtm: MainThreadMarker) {
    use objc2_core_foundation::CGSize;
    use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, kCGColorSpaceSRGB};
    use objc2_foundation::{NSDate, NSRunLoop};

    use crate::model::scoped_assignment::DisplayKey;

    let (_dir, mut page) = sample("<!doctype html><style>html { background: #103060 }</style>");
    let frame = CGRect::new(CGPoint::ZERO, CGSize::new(320.0, 200.0));
    let window = WallpaperWindow::create(mtm, frame, false).expect("a window");
    window.show();
    let display = DisplayKey::parse("12345678-abcd-4abc-8abc-000000000001").expect("a display");
    let key = SurfaceKey::new(display, "one");
    page.attach(&key, &window);
    page.place = Some(key);
    page.start(mtm);
    let end = Instant::now() + Duration::from_secs(20);
    let picture = loop {
        if let Some(picture) = page.portrait() {
            break picture;
        }
        assert!(Instant::now() < end, "the page does not draw itself");
        NSRunLoop::mainRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
        page.update(mtm);
        if let Some(token) = page.settle_token {
            page.tick(token);
        }
    };
    let mut pixel = [0_u8; 4];
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).expect("a color space");
    let info = CGImageAlphaInfo::PremultipliedLast.0;
    let canvas = unsafe { CGBitmapContextCreate(pixel.as_mut_ptr().cast(), 1, 1, 8, 4, Some(&space), info) };
    let canvas = canvas.expect("a canvas");
    CGContext::draw_image(Some(&canvas), CGRect::new(CGPoint::ZERO, CGSize::new(1.0, 1.0)), Some(&picture));
    drop(canvas);
    let near = pixel.iter().zip([16_u8, 48, 96, 255]).all(|(is, wanted)| is.abs_diff(wanted) < 8);
    assert!(near && page.loaded(), "the first picture of the page is {pixel:?}");
    page.close();
    window.close();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resting_pages_do_not_poll_and_stationary_pages_need_fewer_ticks() {
        assert_eq!(tick_rate(false, 60, true, true), None);
        assert_eq!(tick_rate(true, 60, false, false), Some(IDLE_POINTER_HZ));
        assert_eq!(tick_rate(true, 60, true, false), Some(30));
        assert_eq!(tick_rate(true, 60, false, true), Some(60));
        assert_eq!(tick_rate(true, 20, true, false), Some(20));
    }

    fn fixture() -> (tempfile::TempDir, PageNode) {
        return sample("<html></html>");
    }

    #[test]
    fn unloaded_page_rejects_replaced_root_but_allows_owned_property_asset_changes() {
        let (dir, mut page) = fixture();
        std::fs::write(page.folder.join("asset.png"), b"copied property asset").unwrap();
        assert!(page.verify_open_source());
        page.close();
        let owned = dir.path().join("parked");
        let foreign = dir.path().join("foreign");
        std::fs::create_dir(&foreign).unwrap();
        std::fs::write(foreign.join("index.html"), b"foreign sentinel").unwrap();
        std::fs::rename(&page.folder, &owned).unwrap();
        std::os::unix::fs::symlink(&foreign, &page.folder).unwrap();
        assert!(!page.verify_open_source());
        assert_eq!(page.problem(), Some(SOURCE_CHANGED));
        std::fs::remove_file(&page.folder).unwrap();
        std::fs::rename(owned, &page.folder).unwrap();
        assert!(page.verify_open_source());
        assert!(page.problem().is_none());
        assert_eq!(std::fs::read(foreign.join("index.html")).unwrap(), b"foreign sentinel");
    }

    #[test]
    fn failed_snapshots_do_not_publish_old_pixels_as_new_properties() {
        let (_dir, mut page) = fixture();
        page.picture = crate::media::orient::image_from_pixels(1, 1, &[10, 20, 30, 255]);
        page.shown = true;
        page.pictured = 1;
        page.version = 2;
        for _ in 0..MAX_SNAPSHOT_FAILURES {
            page.asked = Some(2);
            page.receive(None);
        }
        assert_eq!(page.pictured, 1);
        assert!(page.picture.is_some());
        assert!(page.failed_current_snapshot());
        assert!(page.portrait().is_none());
        assert!(page.portrait_unavailable());
        page.version = 3;
        assert!(!page.failed_current_snapshot(), "an intentional new setting can request a fresh snapshot");
    }

    #[test]
    fn a_page_that_found_no_network_is_opened_again() {
        let (_dir, mut page) = fixture();
        page.picture = crate::media::orient::image_from_pixels(1, 1, &[10, 20, 30, 255]);
        (page.shown, page.pace.playing) = (true, true);
        assert!(matches!(page.fail("offline".into()), Change::Failed));
        page.retry_later();
        let first = page.retry.as_ref().expect("timer").0;
        page.retry_later();
        assert_eq!(page.retries, 2);
        page.on_wake();
        assert_eq!(page.retries, 1, "soon after the Mac wakes up");
        let last = page.retry.as_ref().expect("timer").0;
        page.tick(first);
        assert!(page.problem().is_some(), "an old timer does nothing");
        page.tick(last);
        assert!(page.problem().is_none() && page.next == Next::Open && page.retry.is_none());
        page.on_wake();
        assert!(page.retry.is_none(), "a page without a problem is left alone");
        assert!(matches!(page.receive(None), Change::First), "the library hears that it is back");
        assert!(matches!(page.receive(None), Change::Pictured));
    }

    #[test]
    fn a_page_without_its_file_lets_go_of_what_waits_for_it() {
        let (_dir, mut page) = fixture();
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        std::fs::remove_file(page.folder.join("index.html")).unwrap();
        page.start(mtm);
        assert_eq!(page.problem(), Some(NO_FILE));
        assert!(matches!(page.update(mtm), Change::Failed));
        page.start(mtm);
        assert!(matches!(page.update(mtm), Change::Nothing), "told once");
    }

    #[test]
    fn closing_a_page_invalidates_old_ticks_and_snapshot_request_but_keeps_picture() {
        let (_dir, mut page) = fixture();
        page.picture = crate::media::orient::image_from_pixels(1, 1, &[10, 20, 30, 255]);
        let original = page.picture.clone().expect("picture");
        page.shown = true;
        page.next = Next::Open;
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
        assert!(!page.shown && page.next == Next::Nothing && !page.listens);
        assert!(page.pointer.is_none() && page.grip.is_none());
        assert_eq!(page.pictured, 1);
        assert_eq!(page.version, 2);
        assert_eq!(page.picture.as_deref().map(std::ptr::from_ref), Some(std::ptr::from_ref(&*original)));
    }
}
