//! A disk that is pulled out takes the open files of its wallpapers along. They can only be read again after they were
//! opened again, even if the disk was back a moment later.
use std::path::Path;

use crate::engine::Engine;
use crate::engine::layer::without_actions;
use crate::engine::node::Node;
use crate::engine::video::VideoNode;
use crate::media::av::open_anew;
use crate::model::{ItemId, Library};

impl Engine {
    /// A disk is there, maybe again.
    pub fn on_mounted(&mut self, volume: &Path, library: &Library) {
        if self.staging_unsupported() {
            return;
        }
        let on_it = |item: &ItemId| {
            return self.media_source(library, *item).is_some_and(|source| source.path.starts_with(volume));
        };
        let back: Vec<ItemId> = self.nodes.keys().copied().filter(on_it).collect();
        for item in back {
            self.open_again(item, library);
        }
    }

    /// macOS gave up on a video. Returns whether it is one of the wallpapers.
    pub fn on_video_failed(&mut self, library: &Library) -> bool {
        let failed = |node: &Node| node.video().is_some_and(VideoNode::failed);
        let broken: Vec<ItemId> = self.nodes.iter().filter(|(_, node)| failed(node)).map(|(item, _)| *item).collect();
        for item in &broken {
            self.on_broken(*item, library);
        }
        return !broken.is_empty();
    }

    /// The file of a wallpaper cannot be read any more. Without it the picture of macOS is better than a black screen.
    pub fn on_broken(&mut self, item: ItemId, library: &Library) {
        if self.media_source(library, item).is_none() {
            tracing::info!(%item, "the file of a wallpaper is gone");
            self.lose(item);
        } else if self.wake.may_rebuild(item) {
            tracing::info!(%item, "opening the file of a wallpaper again");
            open_anew();
            self.open_again(item, library);
        } else if self.nodes.get(&item).is_some_and(|node| node.video().is_some()) {
            self.lose(item);
        }
    }

    fn open_again(&mut self, item: ItemId, library: &Library) {
        self.finish_transitions_over(|_| true);
        match self.nodes.get(&item) {
            Some(Node::Video(video)) => {
                let time = video.current_time();
                without_actions(|| self.reload_video(item, time, library));
            }
            Some(Node::Gif(_)) => {
                let max_px = self.picture_sizes.get(&item).copied().unwrap_or_else(|| self.display.max_px());
                without_actions(|| {
                    self.draw_again(item, max_px, library);
                    self.apply_frames(library);
                });
            }
            // It may still read its files, a video for example.
            Some(Node::Page(_)) => self.lose(item),
            Some(Node::Scene(scene)) if scene.problem().is_some() => self.lose(item),
            Some(Node::Scene(_)) => self.follow_disk(item, library),
            _ => {}
        }
    }

    /// A scene has all it needs until its memory is released. It is opened again only if its file is still the same one,
    /// and a disk can have another number now.
    fn follow_disk(&mut self, item: ItemId, library: &Library) {
        let source = self.media_source(library, item);
        if let (Some(source), Some(Node::Scene(scene))) = (source, self.nodes.get_mut(&item)) {
            scene.set_source(source);
        }
    }
}
