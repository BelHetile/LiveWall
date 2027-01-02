use std::path::Path;
use std::ptr::NonNull;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, msg_send};
use objc2_av_foundation::{
    AVAsynchronousKeyValueLoading, AVKeyValueStatus, AVLayerVideoGravityResize, AVPlayerItem,
    AVPlayerItemDidPlayToEndTimeNotification, AVPlayerLayer, AVPlayerLooper, AVQueuePlayer, AVURLAsset,
};
use objc2_core_media::{CMTime, kCMTimeZero};
use objc2_foundation::{
    NSArray, NSError, NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue, NSString,
};
use objc2_quartz_core::CALayer;

use crate::app::{Event, post};
use crate::cf::file_url;
use crate::engine::layer::LayerSet;
use crate::geometry::Size;
use crate::media::av::CM_TIMESCALE;
use crate::model::ItemId;
use crate::platform::spaces::SurfaceKey;

// Loading callbacks outlive removed nodes. A wallpaper UUID identifies the
// library entry, not a particular AVAsset/AVQueuePlayer instance.
struct Loading {
    generation: ItemId,
    ready: bool,
}

impl Loading {
    fn new() -> Self {
        return Self { generation: ItemId::new_v4(), ready: false };
    }

    fn complete(&mut self, generation: ItemId) -> bool {
        if self.ready || self.generation != generation {
            return false;
        }
        self.ready = true;
        return true;
    }
}

/// One object-scoped end notification for a particular `AVQueuePlayer` clone.
/// Dropping the watch removes the observer; an already-enqueued event still
/// carries its unique wait token and must be revalidated by the scheduler.
pub struct VideoEndWatch {
    pub item: ItemId,
    pub token: ItemId,
    player_generation: ItemId,
    player_item: Retained<AVPlayerItem>,
    center: Retained<NSNotificationCenter>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    pub initial_remaining: f64,
}

impl Drop for VideoEndWatch {
    fn drop(&mut self) {
        unsafe { self.center.removeObserver(AsRef::<AnyObject>::as_ref(&*self.observer)) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VideoEndState {
    Pending(f64),
    Ended,
    Invalid,
}

pub struct VideoNode {
    pub item: ItemId,
    pub size: Size,
    pub layers: LayerSet,
    loading: Loading,
    problem: Option<&'static str>,
    playing: bool,
    paused_since: Option<Instant>,
    speed: f32,
    pending_seek: Option<f64>,
    player: Retained<AVQueuePlayer>,
    player_generation: ItemId,
    asset: Retained<AVURLAsset>,
    looper: Option<Retained<AVPlayerLooper>>,
}

impl VideoNode {
    pub fn new(mtm: MainThreadMarker, item: ItemId, path: &str) -> Option<Self> {
        if crate::staging_active() {
            return None;
        }
        let url = file_url(path);
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
        let player = unsafe { AVQueuePlayer::new(mtm) };
        unsafe {
            player.setAutomaticallyWaitsToMinimizeStalling(false);
            player.setRate(0.0);
        }
        let node = Self {
            item,
            size: Size::new(0.0, 0.0),
            layers: LayerSet::default(),
            loading: Loading::new(),
            problem: None,
            playing: false,
            paused_since: Some(Instant::now()),
            speed: 1.0,
            pending_seek: None,
            player,
            player_generation: ItemId::new_v4(),
            asset,
            looper: None,
        };
        node.load();
        return Some(node);
    }

    fn load(&self) {
        let item = self.item;
        let generation = self.loading.generation;
        let keys = asset_keys();
        let block = block2::RcBlock::new(move || {
            post(Event::VideoLoaded { item, generation });
        });
        unsafe { self.asset.loadValuesAsynchronouslyForKeys_completionHandler(&keys, Some(&block)) };
    }

    pub fn on_loaded(&mut self, mtm: MainThreadMarker, generation: ItemId) -> bool {
        if !self.loading.complete(generation) {
            return false;
        }
        // Completion also runs for failed or cancelled key loads. AVPlayerLooper
        // raises NSInvalidArgumentException for a zero-duration template.
        let Some(size) = loaded_video(&self.asset) else {
            self.problem = Some("The video is missing, damaged, or has no playable duration.");
            tracing::warn!(item = %self.item, "video asset could not be loaded");
            return true;
        };
        self.size = size;
        let player_item = unsafe { AVPlayerItem::playerItemWithAsset(&self.asset, mtm) };
        let looper = unsafe { AVPlayerLooper::playerLooperWithPlayer_templateItem(&self.player, &player_item) };
        self.looper = Some(looper);
        if let Some(seconds) = self.pending_seek.take() {
            let zero = unsafe { kCMTimeZero };
            unsafe {
                self.player.seekToTime_toleranceBefore_toleranceAfter(
                    CMTime::with_seconds(seconds.max(0.0), CM_TIMESCALE),
                    zero,
                    zero,
                );
            }
        }
        return true;
    }

    pub fn loaded(&self) -> bool {
        return self.loading.ready && self.problem.is_none();
    }

    pub fn problem(&self) -> Option<&str> {
        return self.problem;
    }

    pub fn attach(&mut self, key: &SurfaceKey, root: &CALayer) {
        let layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(Some(&self.player)) };
        if let Some(gravity) = unsafe { AVLayerVideoGravityResize } {
            unsafe { layer.setVideoGravity(gravity) };
        }
        self.layers.add(key, layer.into_super(), root);
    }

    pub fn apply_playback(&mut self, playing: bool, muted: bool, volume: f32, speed: f32) {
        if crate::staging_active() {
            return;
        }
        let paced = speed.to_bits() != std::mem::replace(&mut self.speed, speed).to_bits();
        unsafe {
            self.player.setMuted(muted);
            self.player.setVolume(volume.clamp(0.0, 1.0));
            if paced && playing && self.playing {
                self.player.setRate(speed);
            }
        }
        self.set_playing(playing);
    }

    fn set_playing(&mut self, playing: bool) {
        if playing == self.playing {
            return;
        }
        self.playing = playing;
        if playing {
            self.paused_since = None;
            unsafe {
                self.player.play();
                self.player.setRate(self.speed);
            }
        } else {
            self.paused_since = Some(Instant::now());
            unsafe { self.player.pause() };
        }
    }

    pub fn is_playing(&self) -> bool {
        return self.playing;
    }

    pub fn paused_seconds(&self) -> f64 {
        return self.paused_since.map_or(0.0, |since| since.elapsed().as_secs_f64());
    }

    pub fn current_time(&self) -> f64 {
        return unsafe { self.player.currentTime().seconds() };
    }

    pub fn nudge(&mut self) {
        let time = self.current_time();
        let zero = unsafe { kCMTimeZero };
        unsafe {
            self.player.seekToTime_toleranceBefore_toleranceAfter(
                CMTime::with_seconds(time.max(0.0), CM_TIMESCALE),
                zero,
                zero,
            );
            if self.playing {
                self.player.play();
                self.player.setRate(self.speed);
            }
        }
    }

    pub fn rebuild(&mut self, mtm: MainThreadMarker) {
        if !self.loaded() || valid_video_size(&self.asset).is_none() {
            return;
        }
        let time = self.current_time();
        if let Some(looper) = self.looper.take() {
            unsafe { looper.disableLooping() };
        }
        let player = unsafe { AVQueuePlayer::new(mtm) };
        unsafe {
            self.player.pause();
            self.player.removeAllItems();
            player.setAutomaticallyWaitsToMinimizeStalling(false);
            player.setRate(0.0);
            player.setMuted(self.player.isMuted());
            player.setVolume(self.player.volume());
        }
        for layer in self.layers.iter().filter_map(|layer| layer.downcast_ref::<AVPlayerLayer>()) {
            unsafe { layer.setPlayer(Some(&player)) };
        }
        self.player = player;
        self.player_generation = ItemId::new_v4();
        let player_item = unsafe { AVPlayerItem::playerItemWithAsset(&self.asset, mtm) };
        self.looper = Some(unsafe { AVPlayerLooper::playerLooperWithPlayer_templateItem(&self.player, &player_item) });
        unsafe {
            self.player.seekToTime(CMTime::with_seconds(time.max(0.0), CM_TIMESCALE));
            if self.playing {
                self.player.play();
                self.player.setRate(self.speed);
            }
        }
    }

    // Once a paused frame covers the video, disconnect all layer and looper
    // references to the decoder before dropping the old node.
    pub(super) fn release(&mut self) {
        self.player_generation = ItemId::new_v4();
        if let Some(looper) = self.looper.take() {
            unsafe { looper.disableLooping() };
        }
        unsafe { self.player.pause() };
        for layer in self.layers.iter().filter_map(|layer| layer.downcast_ref::<AVPlayerLayer>()) {
            unsafe { layer.setPlayer(None) };
        }
        unsafe { self.player.removeAllItems() };
    }

    pub fn set_pending_seek(&mut self, seconds: f64) {
        self.pending_seek = Some(seconds);
    }

    fn remaining(&self, player_item: &AVPlayerItem) -> Option<f64> {
        let duration = unsafe { player_item.duration().seconds() };
        let time = self.current_time();
        let rate = f64::from(self.rate());
        if !duration.is_finite()
            || duration <= 0.0
            || !time.is_finite()
            || time < 0.0
            || !rate.is_finite()
            || rate <= 0.0
        {
            return None;
        }
        Some((duration - time).max(0.0) / rate)
    }

    pub fn watch_end(&self, token: ItemId) -> Option<VideoEndWatch> {
        if !self.is_ready() || !self.is_playing() {
            return None;
        }
        let player_item = unsafe { self.player.currentItem() }?;
        let initial_remaining = self.remaining(&player_item)?;
        let center = NSNotificationCenter::defaultCenter();
        let block = block2::RcBlock::new(move |_notification: NonNull<NSNotification>| {
            post(Event::PlaylistVideoEnded { token });
        });
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(AVPlayerItemDidPlayToEndTimeNotification),
                Some(&player_item),
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
        };
        let watch = VideoEndWatch {
            item: self.item,
            token,
            player_generation: self.player_generation,
            player_item,
            center,
            observer,
            initial_remaining,
        };
        // AVPlayer can advance between obtaining currentItem and adding the
        // observer. Treat that completed boundary exactly like its notification.
        if self.end_state(&watch) == VideoEndState::Ended {
            post(Event::PlaylistVideoEnded { token });
        }
        Some(watch)
    }

    pub fn end_state(&self, watch: &VideoEndWatch) -> VideoEndState {
        if self.item != watch.item
            || self.player_generation != watch.player_generation
            || !self.is_ready()
            || !self.is_playing()
            || self.rate() <= 0.0
        {
            return VideoEndState::Invalid;
        }
        let Some(current) = (unsafe { self.player.currentItem() }) else { return VideoEndState::Invalid };
        if Retained::as_ptr(&current) != Retained::as_ptr(&watch.player_item) {
            return VideoEndState::Ended;
        }
        self.remaining(&current).map_or(VideoEndState::Invalid, VideoEndState::Pending)
    }

    pub fn rate(&self) -> f32 {
        return unsafe { self.player.rate() };
    }

    pub fn is_ready(&self) -> bool {
        return self.loaded() && self.looper.is_some();
    }

    pub fn shows_frame(&self, key: &SurfaceKey) -> bool {
        let layer = self.layers.layer(key);
        let layer = layer.as_ref().and_then(|layer| layer.downcast_ref::<AVPlayerLayer>());
        return layer.is_some_and(|layer| unsafe { layer.isReadyForDisplay() });
    }
}

fn asset_keys() -> Retained<NSArray<NSString>> {
    return NSArray::from_retained_slice(&[
        NSString::from_str("duration"),
        NSString::from_str("tracks"),
        NSString::from_str("playable"),
    ]);
}

fn keys_loaded(asset: &AVURLAsset) -> bool {
    asset_keys().iter().all(|key| {
        // Objective-C's deprecated-for-Swift API still exists in the SDK, but the
        // binding omits this autoreleasing NSError** method; pass null for no error payload.
        let status: AVKeyValueStatus =
            unsafe { msg_send![asset, statusOfValueForKey: &*key, error: std::ptr::null_mut::<*mut NSError>()] };
        status == AVKeyValueStatus::Loaded
    })
}

fn loaded_video(asset: &AVURLAsset) -> Option<Size> {
    if !keys_loaded(asset) {
        return None;
    }
    valid_video_size(asset)
}

fn valid_video_size(asset: &AVURLAsset) -> Option<Size> {
    let duration = unsafe { asset.duration().seconds() };
    if !duration.is_finite() || duration <= 0.0 || !unsafe { asset.isPlayable() } {
        return None;
    }
    let size = video_size(asset);
    (size.w.is_finite() && size.h.is_finite() && size.w > 0.0 && size.h > 0.0).then_some(size)
}

// Preview creation already loads local asset metadata synchronously in AVPlayerLooper.
// Preflight that same asset before constructing a looper so stale library paths are safe.
pub fn preview_asset(path: &Path) -> Option<Retained<AVURLAsset>> {
    if !path.is_file() {
        return None;
    }
    let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&file_url(path), None) };
    valid_video_size(&asset)?;
    Some(asset)
}

#[allow(deprecated)]
fn video_size(asset: &AVURLAsset) -> Size {
    let Some(media_type) = (unsafe { objc2_av_foundation::AVMediaTypeVideo }) else {
        return Size::new(0.0, 0.0);
    };
    let tracks = unsafe { asset.tracksWithMediaType(media_type) };
    let Some(track) = tracks.firstObject() else {
        return Size::new(0.0, 0.0);
    };
    let size = unsafe { track.naturalSize() };
    let transform = unsafe { track.preferredTransform() };
    let rotated = transform.b.abs() > 0.5 || transform.c.abs() > 0.5;
    if rotated {
        return Size::new(size.height, size.width);
    }
    return Size::new(size.width, size.height);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_corrupt_video_are_rejected_before_creating_a_looper() {
        let directory = tempfile::tempdir().expect("fixture");
        let missing = directory.path().join("missing.mp4");
        let corrupt = directory.path().join("corrupt.mp4");
        std::fs::write(&corrupt, b"not a video").expect("corrupt fixture");
        for path in [&missing, &corrupt] {
            assert!(preview_asset(path).is_none(), "bad preview asset");
            let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&file_url(path), None) };
            let (send, receive) = std::sync::mpsc::channel();
            let block = block2::RcBlock::new(move || {
                let _ = send.send(());
            });
            unsafe { asset.loadValuesAsynchronouslyForKeys_completionHandler(&asset_keys(), Some(&block)) };
            receive.recv_timeout(std::time::Duration::from_secs(10)).expect("native asset completion");
            assert!(loaded_video(&asset).is_none(), "bad asynchronous asset");
        }
    }

    #[test]
    fn valid_native_fixture_still_loads_after_validation() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/clip-h264-720p60.mp4");
        if !path.is_file() {
            eprintln!("skipping AV fixture test: run scripts/fixtures.sh");
            return;
        }
        let asset = preview_asset(&path).expect("working preview");
        let (send, receive) = std::sync::mpsc::channel();
        let block = block2::RcBlock::new(move || {
            let _ = send.send(());
        });
        unsafe { asset.loadValuesAsynchronouslyForKeys_completionHandler(&asset_keys(), Some(&block)) };
        receive.recv_timeout(std::time::Duration::from_secs(10)).expect("native asset completion");
        let size = loaded_video(&asset).expect("valid native video should not be rejected");
        assert!(size.w > 0.0 && size.h > 0.0);
    }

    #[test]
    fn old_or_duplicate_asset_load_cannot_initialize_new_video() {
        let first = Loading::new();
        let mut replacement = Loading::new();
        assert_ne!(replacement.generation, first.generation);
        assert!(!replacement.complete(first.generation));
        assert!(!replacement.ready);
        let current = replacement.generation;
        assert!(replacement.complete(current));
        assert!(replacement.ready);
        assert!(!replacement.complete(current), "only initialize the asset once");
    }
}
