pub mod rules;
mod view;

mod feed;
mod instance;
mod project;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect};
use objc2_core_graphics::CGImage;
use serde_json::Value;

use crate::engine::layer::LayerSet;
use crate::engine::page::rules::{Directory, MediaSlot, PageMessage, parse_message};
use crate::geometry::Size;
use crate::model::ItemId;
use crate::platform::cancel_timer;
use crate::platform::pointer::PointerKind;
use crate::platform::spaces::SurfaceKey;

use self::instance::{Instance, Stage};
use self::project::{PageProject, load_project};

pub use self::instance::remove_data_store;

const REBUILD_LIMIT: usize = 3;
const REBUILD_WINDOW: Duration = Duration::from_mins(1);

pub enum PageEvent {
    Loaded {
        item: ItemId,
        generation: u64,
    },
    Failed {
        item: ItemId,
        generation: u64,
        message: String,
    },
    Crashed {
        item: ItemId,
        generation: u64,
    },
    Message {
        item: ItemId,
        generation: u64,
        text: String,
    },
    Snapshot {
        item: ItemId,
        generation: u64,
        poster: bool,
        result: Result<CFRetained<CGImage>, String>,
    },
    DetachDeadline {
        item: ItemId,
        generation: u64,
    },
}

pub struct PageNode {
    mtm: MainThreadMarker,
    item: ItemId,
    pub size: Size,
    pub layers: LayerSet,
    project: PageProject,
    fps: u32,
    playing: bool,
    muted: bool,
    volume: f32,
    paused_since: Option<Instant>,
    stages: Vec<Stage>,
    live: Option<SurfaceKey>,
    instance: Option<Instance>,
    snapshot: Option<CFRetained<CGImage>>,
    snapshot_version: u64,
    directories: BTreeMap<String, Directory>,
    media_cache: Vec<(MediaSlot, Value)>,
    cover: Option<CFRetained<CGImage>>,
}

impl PageNode {
    pub fn new(
        mtm: MainThreadMarker,
        item: ItemId,
        dir: &Path,
        overrides: &BTreeMap<String, Value>,
        fps: u32,
    ) -> Option<Self> {
        let (project, directories) = load_project(dir, overrides)?;
        let directories = directories
            .into_iter()
            .map(|(property, files)| {
                let mut directory = Directory::default();
                directory.set_files(files);
                return (property, directory);
            })
            .collect();
        return Some(Self {
            mtm,
            item,
            size: Size::new(0.0, 0.0),
            layers: LayerSet::default(),
            project,
            fps,
            playing: false,
            muted: false,
            volume: 1.0,
            paused_since: Some(Instant::now()),
            stages: Vec::new(),
            live: None,
            instance: None,
            snapshot: None,
            snapshot_version: 0,
            directories,
            media_cache: Vec::new(),
            cover: None,
        });
    }

    pub fn start(&mut self) {
        self.playing = true;
        self.paused_since = None;
    }

    pub fn snapshot(&self) -> Option<(&CFRetained<CGImage>, u64)> {
        return self
            .snapshot
            .as_ref()
            .map(|image| (image, self.snapshot_version));
    }

    pub fn is_playing(&self) -> bool {
        return self.playing && !self.gave_up();
    }

    fn gave_up(&self) -> bool {
        return self
            .instance
            .as_ref()
            .is_some_and(|instance| instance.gave_up);
    }

    pub fn paused_seconds(&self) -> f64 {
        return self
            .paused_since
            .map_or(0.0, |since| since.elapsed().as_secs_f64());
    }

    pub fn set_frame(&mut self, key: &SurfaceKey, frame: CGRect) {
        self.layers.set_frame(key, frame);
        if self.live.as_ref() == Some(key) {
            self.fit_view();
        }
    }

    pub fn point(&self, key: &SurfaceKey, kind: PointerKind, point: CGPoint) {
        if !self.playing {
            return;
        }
        if self.live.as_ref() == Some(key)
            && let Some(instance) = &self.instance
            && instance.is_ready()
        {
            instance.view.point(kind, point);
        }
    }

    pub fn apply_playback(&mut self, playing: bool, muted: bool, volume: f32, fps: u32) {
        if fps != self.fps {
            self.fps = fps;
            self.push_general();
        }
        let volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let audio = (volume - self.volume).abs() > 1e-4 || muted != self.muted;
        if muted != self.muted {
            self.muted = muted;
            if let Some(instance) = &self.instance {
                instance.view.set_muted(muted);
            }
        }
        if audio {
            self.volume = volume;
            self.push_audio();
        }
        if playing == self.playing {
            return;
        }
        if playing && self.gave_up() {
            return;
        }
        self.playing = playing;
        if playing {
            self.paused_since = None;
            self.resume_instance();
        } else {
            self.paused_since = Some(Instant::now());
            self.pause_instance();
        }
    }

    fn current(&mut self, generation: u64) -> Option<&mut Instance> {
        return self
            .instance
            .as_mut()
            .filter(|instance| instance.generation == generation);
    }

    pub fn on_loaded(&mut self, generation: u64) {
        let Some(instance) = self.current(generation) else {
            return;
        };
        if instance.loaded {
            return;
        }
        instance.loaded = true;
        self.push_directories();
        self.push_general();
        self.push_user_properties();
        self.push_audio();
        self.replay_media();
        if self.playing {
            self.request_snapshot(false);
        } else {
            self.pause_instance();
        }
    }

    pub fn on_failed(&mut self, generation: u64, message: &str) {
        if self.current(generation).is_none() {
            return;
        }
        tracing::warn!(item = %self.item, %message, "web wallpaper failed to load");
    }

    pub fn on_crashed(&mut self, generation: u64) {
        let playing = self.playing;
        let Some(instance) = self.current(generation) else {
            return;
        };
        if instance.gave_up {
            return;
        }
        instance.crashed = true;
        tracing::warn!(item = %self.item, "web wallpaper content process ended");
        if playing {
            self.try_rebuild();
        }
    }

    fn try_rebuild(&mut self) {
        let Some(instance) = &mut self.instance else {
            return;
        };
        let now = Instant::now();
        instance
            .rebuilds
            .retain(|at| now.duration_since(*at) < REBUILD_WINDOW);
        if instance.rebuilds.len() >= REBUILD_LIMIT {
            self.give_up();
            return;
        }
        instance.rebuilds.push(now);
        self.rebuild_instance();
    }

    fn give_up(&mut self) {
        let Some(instance) = self.instance.as_mut().filter(|instance| !instance.gave_up) else {
            return;
        };
        instance.gave_up = true;
        instance.crashed = true;
        instance.loaded = false;
        instance.paused = false;
        instance.detached = true;
        instance.snapshot_pending = false;
        cancel_timer(instance.detach_timer.take());
        instance.view.webview.removeFromSuperview();
        instance.view.stop();
        if self.snapshot.is_none() {
            self.cover = crate::media::orient::upright_image(&self.project.root.join(scene::COVER));
        }
        self.sync_stages();
        tracing::warn!(item = %self.item, "web wallpaper crashed repeatedly; giving up");
        self.playing = false;
        self.paused_since = Some(Instant::now());
    }

    pub fn on_message(&mut self, generation: u64, text: &str) {
        let playing = self.playing;
        let Some(instance) = self.current(generation) else {
            return;
        };
        if instance.gave_up {
            return;
        }
        let Some(message) = parse_message(text) else {
            return;
        };
        match message {
            PageMessage::AudioSubscribed => instance.audio_listening = true,
            PageMessage::AudioUnsubscribed => instance.audio_listening = false,
            PageMessage::MediaSubscribed => {
                if !instance.media_listening {
                    instance.media_listening = true;
                    self.replay_media();
                }
            }
            PageMessage::MediaUnsubscribed => instance.media_listening = false,
            PageMessage::Drawn => {
                if playing {
                    self.request_snapshot(false);
                }
            }
            PageMessage::RandomFile {
                request_id,
                property,
            } => self.answer_random_file(&request_id, &property),
        }
    }

    fn request_snapshot(&mut self, poster: bool) {
        let item = self.item;
        let Some(instance) = &mut self.instance else {
            return;
        };
        if instance.snapshot_pending {
            return;
        }
        instance.snapshot_pending = true;
        instance.view.snapshot(item, instance.generation, poster);
    }
}

impl Drop for PageNode {
    fn drop(&mut self) {
        self.instance = None;
    }
}
