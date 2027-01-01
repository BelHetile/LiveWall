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

use self::instance::Instance;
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
    instances: Vec<Instance>,
    snapshot: Option<CFRetained<CGImage>>,
    snapshot_version: u64,
    directories: BTreeMap<String, Directory>,
    media_cache: Vec<(MediaSlot, Value)>,
    cover: Option<CFRetained<CGImage>>,
    gave_up_logged: bool,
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
            instances: Vec::new(),
            snapshot: None,
            snapshot_version: 0,
            directories,
            media_cache: Vec::new(),
            cover: None,
            gave_up_logged: false,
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
        return self.playing && !self.all_gave_up();
    }

    fn all_gave_up(&self) -> bool {
        return !self.instances.is_empty()
            && self.instances.iter().all(|instance| instance.gave_up);
    }

    pub fn paused_seconds(&self) -> f64 {
        return self
            .paused_since
            .map_or(0.0, |since| since.elapsed().as_secs_f64());
    }

    pub fn set_frame(&mut self, key: &SurfaceKey, frame: CGRect) {
        self.layers.set_frame(key, frame);
        if let Some(instance) = self
            .instances
            .iter_mut()
            .find(|instance| instance.key == *key)
        {
            instance.frame = frame;
            if let Some(poster) = &instance.poster_layer {
                poster.setFrame(frame);
            }
        }
    }

    pub fn point(&self, key: &SurfaceKey, kind: PointerKind, point: CGPoint) {
        if !self.playing {
            return;
        }
        if let Some(instance) = self.instances.iter().find(|instance| instance.key == *key)
            && instance.loaded
            && !instance.gave_up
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
            for instance in &self.instances {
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
        if playing && self.all_gave_up() {
            return;
        }
        self.playing = playing;
        if playing {
            self.paused_since = None;
            for index in 0..self.instances.len() {
                self.resume_instance(index);
            }
        } else {
            self.paused_since = Some(Instant::now());
            for index in 0..self.instances.len() {
                self.pause_instance(index);
            }
        }
    }

    fn index_of(&self, generation: u64) -> Option<usize> {
        return self
            .instances
            .iter()
            .position(|instance| instance.generation == generation);
    }

    pub fn on_loaded(&mut self, generation: u64) {
        let Some(index) = self.index_of(generation) else {
            return;
        };
        if self.instances[index].loaded {
            return;
        }
        self.instances[index].loaded = true;
        self.push_directories_to(index);
        self.push_general_to(index);
        self.push_user_properties_to(index);
        self.push_audio_to(index);
        self.replay_media(index);
        if self.playing {
            self.request_snapshot(index, false);
        } else {
            self.pause_instance(index);
        }
    }

    pub fn on_failed(&mut self, generation: u64, message: &str) {
        if self.index_of(generation).is_none() {
            return;
        }
        tracing::warn!(item = %self.item, %message, "web wallpaper failed to load");
    }

    pub fn on_crashed(&mut self, generation: u64) {
        let Some(index) = self.index_of(generation) else {
            return;
        };
        if self.instances[index].gave_up {
            return;
        }
        tracing::warn!(item = %self.item, "web wallpaper content process ended");
        if self.playing {
            self.try_rebuild(index);
        } else {
            self.instances[index].crashed = true;
        }
    }

    fn try_rebuild(&mut self, index: usize) {
        let now = Instant::now();
        let instance = &mut self.instances[index];
        instance
            .rebuilds
            .retain(|at| now.duration_since(*at) < REBUILD_WINDOW);
        if instance.rebuilds.len() >= REBUILD_LIMIT {
            self.give_up(index);
            return;
        }
        instance.rebuilds.push(now);
        self.rebuild_instance(index);
    }

    fn give_up(&mut self, index: usize) {
        if self
            .instances
            .get(index)
            .is_none_or(|instance| instance.gave_up)
        {
            return;
        }
        let fallback = self.instances[index]
            .snapshot
            .clone()
            .or_else(|| self.snapshot.clone());
        let fallback = fallback.or_else(|| {
            if self.cover.is_none() {
                self.cover =
                    crate::media::orient::upright_image(&self.project.root.join(scene::COVER));
            }
            self.cover.clone()
        });
        let item = self.item;
        let instance = &mut self.instances[index];
        instance.gave_up = true;
        instance.crashed = true;
        instance.loaded = false;
        instance.paused = false;
        instance.detached = true;
        instance.snapshot_pending = false;
        cancel_timer(instance.detach_timer.take());
        instance.view.webview.removeFromSuperview();
        instance.view.stop();
        instance.show_poster(fallback.as_ref());
        if !self.gave_up_logged {
            self.gave_up_logged = true;
            tracing::warn!(item = %item, "web wallpaper crashed repeatedly; giving up");
        }
        if self.all_gave_up() {
            self.playing = false;
            self.paused_since = Some(Instant::now());
        }
    }

    pub fn on_message(&mut self, generation: u64, text: &str) {
        let Some(index) = self.index_of(generation) else {
            return;
        };
        if self.instances[index].gave_up {
            return;
        }
        let Some(message) = parse_message(text) else {
            return;
        };
        match message {
            PageMessage::AudioSubscribed => {
                self.instances[index].audio_listening = true;
            }
            PageMessage::AudioUnsubscribed => {
                self.instances[index].audio_listening = false;
            }
            PageMessage::MediaSubscribed => {
                if !self.instances[index].media_listening {
                    self.instances[index].media_listening = true;
                    self.replay_media(index);
                }
            }
            PageMessage::MediaUnsubscribed => {
                self.instances[index].media_listening = false;
            }
            PageMessage::Drawn => {
                if self.playing && !self.instances[index].snapshot_pending {
                    self.request_snapshot(index, false);
                }
            }
            PageMessage::RandomFile {
                request_id,
                property,
            } => self.answer_random_file(index, &request_id, &property),
        }
    }

    fn request_snapshot(&mut self, index: usize, poster: bool) {
        let item = self.item;
        let Some(instance) = self.instances.get_mut(index) else {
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
        self.instances.clear();
    }
}
