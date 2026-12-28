mod canvas;
mod host;
mod voices;
mod worker;

use std::cell::{Cell, OnceCell};
use std::path::{Path, PathBuf};
use std::time::Instant;

use objc2_core_foundation::{CFRetained, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_quartz_core::{CALayer, kCAGravityResize, kCAGravityResizeAspectFill};
use scene::bundle;
use scene::render::Still;
use serde_json::Value;

use crate::cf::object;
use crate::engine::layer::{LayerSet, set_image, without_actions};
use crate::engine::scene::canvas::{Frame, News};
use crate::engine::scene::worker::{Command, View, Worker};
pub use crate::engine::scene::worker::{Manner, Pace, Setup};
use crate::engine::source::Source;
use crate::geometry::Size;
use crate::media::orient;
use crate::model::{Item, ItemId};
use crate::platform::spaces::SurfaceKey;

const WARM_UP: f32 = 4.0;
pub const MAX_SNAPSHOT_TIME: f32 = scene::render::MAX_STILL_SECONDS - WARM_UP;
const SOURCE_CHANGED: &str = "the owned scene source changed or is unavailable";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Nothing,
    First,
    Next,
    // A page has a new picture of itself.
    Pictured,
    Failed,
}

pub struct SceneNode {
    pub size: Size,
    pub layers: LayerSet,
    item: ItemId,
    setup: Setup,
    source: Source,
    worker: Option<Worker>,
    frame: Option<Frame>,
    cover: OnceCell<Option<CFRetained<CGImage>>>,
    problem: Option<String>,
    view: Cell<Option<View>>,
    pace: Pace,
    paused_since: Option<Instant>,
}

pub fn setup(item: &Item, engine: Option<&Path>) -> Setup {
    return Setup {
        path: PathBuf::from(&item.path),
        engine: engine.map(Path::to_path_buf),
        properties: item.properties.clone(),
    };
}

pub fn cover(path: &Path, max_px: usize) -> Option<CFRetained<CGImage>> {
    let preview = bundle::cover(path).ok()?.preview?;
    return orient::image_from_bytes(&preview, max_px);
}

pub fn still(setup: &Setup, seconds: f32, longest: u32) -> Result<Still, String> {
    let (gpu, mut renderer, _) = worker::open(setup)?;
    return renderer.still(&gpu, WARM_UP + seconds, longest).map_err(|error| error.to_string());
}

impl SceneNode {
    pub(super) fn new(item: &Item, engine: Option<&Path>, source: Source) -> Self {
        let mut node = Self {
            size: Size::new(f64::from(item.width), f64::from(item.height)),
            layers: LayerSet::default(),
            item: item.id,
            setup: setup(item, engine),
            source,
            worker: None,
            frame: None,
            cover: OnceCell::new(),
            problem: None,
            view: Cell::new(None),
            pace: Pace::default(),
            paused_since: Some(Instant::now()),
        };
        node.start();
        return node;
    }

    fn start(&mut self) {
        if self.worker.is_some() || self.setup.engine.is_none() {
            return;
        }
        if !self.source.current_for_open() {
            self.problem = Some(SOURCE_CHANGED.into());
            return;
        }
        if self.problem.as_deref() == Some(SOURCE_CHANGED) {
            self.problem = None;
        }
        if self.problem.is_some() {
            return;
        }
        let worker = Worker::start(self.item, self.setup.clone(), self.source.clone());
        if let Some(view) = self.view.get() {
            worker.send(Command::View(view));
        }
        worker.send(Command::Pace(self.pace));
        self.worker = Some(worker);
    }

    pub fn attach(&mut self, key: &SurfaceKey, root: &CALayer) {
        let layer = CALayer::layer();
        layer.setMasksToBounds(true);
        layer.setContentsGravity(unsafe { kCAGravityResize });
        if let Some(frame) = &self.frame {
            unsafe { layer.setContents(Some(object(frame.surface()))) };
        }
        self.layers.add(key, layer, root);
    }

    pub fn look(&self, layer: CGRect, screen: CGSize, scale: f64) {
        let view = View::new(layer, screen, scale);
        if view.is_none() || view == self.view.get() {
            return;
        }
        self.view.set(view);
        if let (Some(worker), Some(view)) = (&self.worker, view) {
            worker.send(Command::View(view));
        }
    }

    pub fn apply(&mut self, pace: Pace) {
        if pace.playing {
            self.start();
        }
        if pace == self.pace {
            return;
        }
        if pace.playing != self.pace.playing {
            self.paused_since = (!pace.playing).then(Instant::now);
        }
        self.pace = pace;
        if let Some(worker) = &self.worker {
            worker.send(Command::Pace(pace));
        }
    }

    pub fn set_property(&mut self, name: &str, value: &Value) {
        self.setup.properties.insert(name.to_string(), value.clone());
        if let Some(worker) = &self.worker {
            worker.send(Command::Set(name.to_string(), value.clone()));
        }
    }

    pub(super) fn set_source(&mut self, source: Source) {
        if self.source != source {
            self.release();
            self.setup.path.clone_from(&source.path);
            self.source = source;
            self.problem = None;
            if self.pace.playing || self.frame.is_none() {
                self.start();
            }
        }
    }

    pub fn set_engine(&mut self, engine: Option<&Path>) {
        if self.setup.engine.as_deref() == engine {
            return;
        }
        self.release();
        self.setup.engine = engine.map(Path::to_path_buf);
        self.problem = None;
        if self.pace.playing || self.frame.is_none() {
            self.start();
        }
    }

    pub fn update(&mut self) -> Change {
        match self.worker.as_ref().and_then(Worker::news) {
            None => return Change::Nothing,
            Some(News::Problem(problem)) => {
                tracing::warn!(item = %self.item, %problem, "cannot show the scene");
                self.worker = None;
                self.problem = Some(problem);
                return Change::Failed;
            }
            Some(News::Frame(frame)) => {
                let first = self.frame.is_none();
                without_actions(|| {
                    for layer in self.layers.iter() {
                        if first {
                            layer.setContentsGravity(unsafe { kCAGravityResize });
                        }
                        unsafe { layer.setContents(Some(object(frame.surface()))) };
                    }
                });
                self.frame = Some(frame);
                return if first { Change::First } else { Change::Next };
            }
        }
    }

    pub fn press(&self, down: bool) {
        if let Some(worker) = &self.worker {
            worker.send(Command::Press(down));
        }
    }

    pub fn grip(&self, screen: CGRect) -> Option<CGRect> {
        let grip = self.worker.as_ref().filter(|_| self.pace.playing)?.grip()?;
        return Some(self.view.get()?.show(grip, screen));
    }

    pub fn show_cover(&self, key: &SurfaceKey, max_px: usize) {
        if self.frame.is_some() || (self.cover.get().is_none() && !self.source.current_for_open()) {
            return;
        }
        let image = self.cover.get_or_init(|| cover(&self.setup.path, max_px));
        if let (Some(image), Some(layer)) = (image, self.layers.layer(key)) {
            without_actions(|| {
                layer.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
                set_image(&layer, image);
            });
        }
    }

    pub fn ready(&self) -> bool {
        return self.frame.is_some() || self.worker.is_none();
    }

    pub fn problem(&self) -> Option<&str> {
        return self.problem.as_deref();
    }

    pub fn covered(&self) -> bool {
        return self.problem.is_some() || self.setup.engine.is_none();
    }

    pub fn is_playing(&self) -> bool {
        return self.pace.playing && self.worker.is_some();
    }

    pub fn speed(&self) -> f32 {
        return if self.is_playing() { self.pace.speed } else { 0.0 };
    }

    pub fn loaded(&self) -> bool {
        return self.worker.is_some() && self.frame.is_some();
    }

    pub fn unloaded(&self) -> bool {
        return self.worker.is_none() && self.frame.is_some() && self.problem.is_none();
    }

    pub fn paused_seconds(&self) -> f64 {
        return self.paused_since.map_or(0.0, |since| since.elapsed().as_secs_f64());
    }

    pub fn release(&mut self) {
        self.worker = None;
    }
}

#[cfg(test)]
mod activity_tests {
    use super::*;

    #[test]
    fn scene_without_engine_assets_never_claims_active_playback() {
        let dir = tempfile::tempdir().expect("fixture");
        let paths = crate::paths::Paths::at(dir.path().join("control"));
        paths.ensure().expect("owned root");
        let id = ItemId::new_v4();
        let path = paths.wallpapers_dir().join(format!("{id}.pkg"));
        std::fs::write(&path, b"owned scene").unwrap();
        let item: Item = serde_json::from_value(serde_json::json!({
            "id":id,"kind":"scene","path":path,"title":"fixture","added_at":"1970-01-01T00:00:00Z"
        }))
        .unwrap();
        let source = Source::capture(&paths, &item, crate::paths::Visibility::Public).expect("owned scene source");
        let mut node = SceneNode::new(&item, None, source);
        node.apply(Pace { playing: true, ..Pace::default() });
        assert!(node.worker.is_none() && !node.is_playing() && !node.loaded());
        assert!(node.covered());
        node.apply(Pace::default());
        node.apply(Pace { playing: true, ..Pace::default() });
        assert!(!node.is_playing());
    }
}
