use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use objc2::rc::{Retained, autoreleasepool};
use objc2_av_foundation::{AVAssetImageGenerator, AVURLAsset};
use objc2_core_foundation::{CFMutableData, CFRetained, CFString};
use objc2_core_graphics::CGImage;
use objc2_core_media::{CMTime, kCMTimeZero};
use objc2_foundation::NSError;
use objc2_image_io::{CGImageDestination, CGImageSource};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::app::{Event, post};
use crate::cf::{cf_file_url, file_url};
use crate::engine::scene::{self, Setup};
use crate::media::av::CM_TIMESCALE;
use crate::media::orient;
use crate::model::{Item, ItemId, ItemKind};

const PNG_TYPE: &str = "public.png";
const SETTLE: Duration = Duration::from_millis(1500);
const STACK: usize = 8 << 20;

const MAX_PENDING_SCENES: usize = 64;

// Different desktops can need different items, and an explicit lock-screen
// still can use a different instant even for the same item. Changing the
// time or properties of a logical target replaces its queued job, not its slot.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SceneSlot {
    Lock,
    Desktop(ItemId),
}

struct Delayed<T> {
    due: Instant,
    value: T,
}

struct SceneQueue<T> {
    pending: BTreeMap<SceneSlot, Delayed<T>>,
}

impl<T> SceneQueue<T> {
    const fn new() -> Self {
        return Self { pending: BTreeMap::new() };
    }

    fn push(&mut self, slot: SceneSlot, due: Instant, value: T) -> Vec<T> {
        let mut discarded = Vec::new();
        if let Some(old) = self.pending.insert(slot, Delayed { due, value }) {
            discarded.push(old.value);
        }
        if self.pending.len() > MAX_PENDING_SCENES {
            // Preserve the single explicit lock-screen request even if many
            // spaces are changed at once. Drop the oldest queued desktop job.
            let oldest = self
                .pending
                .iter()
                .filter(|(slot, _)| **slot != SceneSlot::Lock)
                .min_by_key(|(_, entry)| entry.due)
                .map(|(slot, _)| *slot);
            if let Some(old) = oldest.and_then(|slot| self.pending.remove(&slot)) {
                discarded.push(old.value);
            }
        }
        return discarded;
    }

    fn next_due(&self) -> Option<Instant> {
        return self.pending.values().map(|entry| entry.due).min();
    }

    fn take_due(&mut self, now: Instant) -> Option<T> {
        let slot = self
            .pending
            .iter()
            .filter(|(_, entry)| entry.due <= now)
            .min_by_key(|(_, entry)| entry.due)
            .map(|(slot, _)| *slot)?;
        return self.pending.remove(&slot).map(|entry| entry.value);
    }

    fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) -> Vec<T> {
        let obsolete: Vec<_> =
            self.pending.iter().filter(|(_, entry)| !keep(&entry.value)).map(|(slot, _)| *slot).collect();
        return obsolete.into_iter().filter_map(|slot| self.pending.remove(&slot).map(|entry| entry.value)).collect();
    }
}

struct SceneJob {
    item: ItemId,
    setup: Setup,
    time: f64,
    longest: u32,
    dest: Destination,
}

struct SceneWork {
    queue: SceneQueue<SceneJob>,
    active: bool,
}

static SCENES: Mutex<SceneWork> = Mutex::new(SceneWork { queue: SceneQueue::new(), active: false });
static SCENE_CHANGED: Condvar = Condvar::new();

const STILL_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "heic", "tif", "tiff"];

pub fn accepts(path: &str) -> bool {
    let Some(extension) = Path::new(path).extension().and_then(|value| value.to_str()) else {
        return false;
    };
    let extension = extension.to_ascii_lowercase();
    return STILL_EXTENSIONS.contains(&extension.as_str());
}

pub fn cache_key(path: &str, mtime: i64, still_time: f64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(path.as_bytes());
    hasher.update([0]);
    hasher.update(mtime.to_le_bytes());
    hasher.update([0]);
    hasher.update(still_time.to_bits().to_le_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    return out;
}

pub fn item_key(item: &Item, mtime: i64, still_time: f64) -> String {
    if item.properties.is_empty() {
        return cache_key(&item.path, mtime, still_time);
    }
    let changed = serde_json::to_string(&item.properties).unwrap_or_default();
    return cache_key(&format!("{}\n{changed}", item.path), mtime, still_time);
}

pub fn cache_file(stills_dir: &Path, key: &str) -> PathBuf {
    return stills_dir.join(format!("{key}.png"));
}

pub fn mtime_secs(path: &str) -> i64 {
    return fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| i64::try_from(duration.as_secs()).unwrap_or(0));
}

// A worker may finish after the item moves into a private folder. Encode into
// a unique 0600 file under hidden private storage, and publish only on the
// main thread after the current library and cache key are checked again.
pub struct Destination {
    path: PathBuf,
    staging: PathBuf,
}

impl Destination {
    pub fn new(path: PathBuf, staging: PathBuf) -> Self {
        return Self { path, staging };
    }
}

pub fn generate(item: ItemId, kind: ItemKind, path: &str, still_time: f64, dest: Destination) {
    match kind {
        ItemKind::Video => generate_video(item, path, still_time, dest),
        ItemKind::Gif | ItemKind::Image => spawn_frame(item, path, dest),
        ItemKind::Scene | ItemKind::Web => failed(&dest.path),
    }
}

pub struct Frame(CFRetained<CGImage>);

// Images never change once they are made, so any thread may read them.
unsafe impl Send for Frame {}

impl Frame {
    pub fn into_image(self) -> CFRetained<CGImage> {
        return self.0;
    }
}

pub fn save(item: ItemId, picture: CFRetained<CGImage>, dest: Destination) {
    let carried = Frame(picture);
    tokio::task::spawn_blocking(move || {
        let picture = carried.into_image();
        finish(item, &picture, &dest);
    });
}

pub fn generate_cover(item: ItemId, path: PathBuf, longest: u32, dest: Destination) {
    tokio::task::spawn_blocking(move || match scene::cover(&path, usize::try_from(longest).unwrap_or(0)) {
        Some(image) => finish(item, &image, &dest),
        None => failed(&dest.path),
    });
}

fn generate_video(item: ItemId, path: &str, still_time: f64, dest: Destination) {
    // Desktop/lock-screen stills retain the existing lossless PNG cache.
    let _generator = video_frame(path, still_time, move |image| {
        if let Some(image) = image {
            finish(item, &image, &dest);
        } else {
            tracing::warn!(item = %item, "still generation failed");
            failed(&dest.path);
        }
    });
}

/// The paused in-app wallpaper needs one oriented picture, not a PNG encode
/// followed by another full-size decode. No temporary file or desktop still key.
pub fn freeze_video(item: ItemId, generation: ItemId, path: &str, time: f64) -> Retained<AVAssetImageGenerator> {
    return video_frame(path, time, move |image| {
        post(Event::VideoFreezeReady { item, generation, frame: image.map(Frame) });
    });
}

fn video_frame(
    path: &str,
    time: f64,
    done: impl Fn(Option<CFRetained<CGImage>>) + Send + 'static,
) -> Retained<AVAssetImageGenerator> {
    return autoreleasepool(|_| {
        let url = file_url(path);
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
        let generator = unsafe { AVAssetImageGenerator::assetImageGeneratorWithAsset(&asset) };
        unsafe {
            generator.setAppliesPreferredTrackTransform(true);
            generator.setRequestedTimeToleranceBefore(kCMTimeZero);
            generator.setRequestedTimeToleranceAfter(kCMTimeZero);
        }
        let block = block2::RcBlock::new(move |image: *mut CGImage, _time: CMTime, error: *mut NSError| {
            autoreleasepool(|_| {
                let image =
                    NonNull::new(image).filter(|_| error.is_null()).map(|image| unsafe { CFRetained::retain(image) });
                done(image);
            });
        });
        let requested = unsafe { CMTime::with_seconds(time.max(0.0), CM_TIMESCALE) };
        unsafe { generator.generateCGImageAsynchronouslyForTime_completionHandler(requested, &block) };
        return generator;
    });
}

fn spawn_frame(item: ItemId, path: &str, dest: Destination) {
    let path = path.to_string();
    tokio::task::spawn_blocking(move || {
        let Some(url) = cf_file_url(&path) else {
            failed(&dest.path);
            return;
        };
        let Some(source) = (unsafe { CGImageSource::with_url(&url, None) }) else {
            failed(&dest.path);
            return;
        };
        let Some(image) = (unsafe { source.image_at_index(0, None) }) else {
            failed(&dest.path);
            return;
        };
        finish(item, &image, &dest);
    });
}

/// One worker and at most one queued still per logical target. Return the
/// displaced cache paths so the main-thread pending set is settled immediately.
pub fn generate_scene(
    item: ItemId,
    slot: SceneSlot,
    setup: Setup,
    time: f64,
    longest: u32,
    dest: Destination,
) -> Vec<PathBuf> {
    let (start, mut discarded) = {
        let mut work = SCENES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let job = SceneJob { item, setup, time, longest, dest };
        let discarded = work.queue.push(slot, Instant::now() + SETTLE, job);
        let start = !std::mem::replace(&mut work.active, true);
        (start, discarded)
    };
    SCENE_CHANGED.notify_one();
    if start
        && std::thread::Builder::new().name("scene still".to_string()).stack_size(STACK).spawn(scene_worker).is_err()
    {
        let mut work = SCENES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        work.active = false;
        discarded.extend(work.queue.retain(|_| false));
    }
    return discarded.into_iter().map(|job| job.dest.path).collect();
}

// A full desktop resolution pass tells us which cache keys are still needed.
// A render already running may finish safely; no obsolete queued scenes start.
pub fn retain_scene_requests(desired: &HashSet<PathBuf>) -> Vec<PathBuf> {
    let discarded = SCENES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .queue
        .retain(|job| desired.contains(&job.dest.path));
    SCENE_CHANGED.notify_one();
    return discarded.into_iter().map(|job| job.dest.path).collect();
}

fn next_scene_job() -> Option<SceneJob> {
    let mut work = SCENES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    loop {
        let now = Instant::now();
        if let Some(job) = work.queue.take_due(now) {
            return Some(job);
        }
        let Some(due) = work.queue.next_due() else {
            work.active = false;
            return None;
        };
        let (next, _) = SCENE_CHANGED
            .wait_timeout(work, due.saturating_duration_since(now))
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        work = next;
    }
}

fn scene_worker() {
    while let Some(job) = next_scene_job() {
        let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match scene_image(&job.setup, job.time, job.longest) {
                Some(image) => finish(job.item, &image, &job.dest),
                None => failed(&job.dest.path),
            }
        }));
        if drawn.is_err() {
            tracing::warn!(item = %job.item, "scene still worker caught a failure");
            failed(&job.dest.path);
        }
    }
}

#[allow(clippy::cast_possible_truncation)]
fn scene_image(setup: &Setup, still_time: f64, longest: u32) -> Option<CFRetained<CGImage>> {
    let drawn = std::panic::catch_unwind(|| scene::still(setup, still_time as f32, longest));
    return match drawn.unwrap_or_else(|_| Err("the scene crashed".to_string())) {
        Ok(still) => orient::image_from_pixels(still.width, still.height, &still.pixels),
        Err(error) => {
            tracing::warn!(%error, "cannot draw a still of the scene, its preview is used");
            scene::cover(&setup.path, usize::try_from(longest).unwrap_or(0))
        }
    };
}

fn finish(item: ItemId, image: &CFRetained<CGImage>, dest: &Destination) {
    match write_png(image, &dest.staging) {
        Ok(staged) => post(Event::StillReady { item, path: dest.path.clone(), staged }),
        Err(error) => {
            tracing::warn!(item = %item, %error, "cannot write still");
            failed(&dest.path);
        }
    }
}

fn failed(dest: &Path) {
    post(Event::StillFailed { path: dest.to_string_lossy().into_owned() });
}

fn write_png(image: &CFRetained<CGImage>, staging: &Path) -> io::Result<NamedTempFile> {
    let data = CFMutableData::new(None, 0).ok_or_else(|| io::Error::other("cannot allocate still data"))?;
    let kind = CFString::from_str(PNG_TYPE);
    let destination = unsafe { CGImageDestination::with_data(&data, &kind, 1, None) }
        .ok_or_else(|| io::Error::other("cannot create image destination"))?;
    unsafe { destination.add_image(image, None) };
    if !unsafe { destination.finalize() } {
        return Err(io::Error::other("cannot finalize still"));
    }
    let bytes = unsafe { std::slice::from_raw_parts(data.byte_ptr(), usize::try_from(data.length()).unwrap_or(0)) };
    let mut file = tempfile::Builder::new().prefix(".pending-still-").tempfile_in(staging)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    return Ok(file);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_still_debouncing_keeps_distinct_desktop_and_lock_frames() {
        let mut queue = SceneQueue::new();
        let desktop = SceneSlot::Desktop(ItemId::from_u128(1));
        let start = Instant::now();
        let early = start + Duration::from_secs(2);
        let latest = start + Duration::from_secs(3);
        assert!(queue.push(desktop, early, 1).is_empty());
        assert_eq!(queue.push(desktop, latest, 2), [1]);
        assert!(queue.push(SceneSlot::Lock, early, 3).is_empty());
        assert_eq!(queue.take_due(start), None);
        assert_eq!(queue.take_due(early), Some(3), "an explicit lock frame has its own slot");
        assert_eq!(queue.take_due(early), None, "the desktop debounce was renewed");
        assert_eq!(queue.take_due(latest), Some(2));
        assert!(queue.pending.is_empty());
    }

    #[test]
    fn scene_still_bursts_coalesce_and_global_queue_is_bounded() {
        let mut queue = SceneQueue::new();
        let now = Instant::now();
        let desktop = SceneSlot::Desktop(ItemId::from_u128(1));
        for step in 0..10_000_usize {
            let discarded = queue.push(desktop, now, step);
            assert_eq!(discarded.len(), usize::from(step > 0));
            assert_eq!(queue.pending.len(), 1);
        }
        assert_eq!(queue.take_due(now), Some(9_999));
        assert!(queue.push(SceneSlot::Lock, now, usize::MAX).is_empty());
        for index in 0..(MAX_PENDING_SCENES * 3) {
            let slot = SceneSlot::Desktop(ItemId::from_u128(u128::try_from(index).expect("index") + 1));
            let _ = queue.push(slot, now, index);
            assert!(queue.pending.len() <= MAX_PENDING_SCENES);
        }
        assert!(queue.pending.contains_key(&SceneSlot::Lock));
        let obsolete = queue.retain(|value| *value == usize::MAX);
        assert_eq!(obsolete.len(), MAX_PENDING_SCENES - 1);
        assert_eq!(queue.take_due(now), Some(usize::MAX));
        assert!(queue.pending.is_empty());
    }

    #[test]
    fn key_is_stable_for_the_same_inputs() {
        assert_eq!(cache_key("/a.mp4", 10, 0.0), cache_key("/a.mp4", 10, 0.0));
        assert_eq!(cache_key("/a.mp4", 10, 0.0).len(), 64);
    }

    #[test]
    fn key_changes_with_every_component() {
        let base = cache_key("/a.mp4", 10, 0.0);
        assert_ne!(base, cache_key("/b.mp4", 10, 0.0));
        assert_ne!(base, cache_key("/a.mp4", 11, 0.0));
        assert_ne!(base, cache_key("/a.mp4", 10, 1.0));
    }

    #[test]
    fn key_distinguishes_close_still_times() {
        assert_ne!(cache_key("/a.mp4", 10, 1.0), cache_key("/a.mp4", 10, 1.000_000_1));
    }

    #[test]
    fn accepts_desktop_image_formats() {
        assert!(accepts("/a.png"));
        assert!(accepts("/a.JPG"));
        assert!(accepts("/a.jpeg"));
        assert!(accepts("/a.heic"));
        assert!(accepts("/a.tiff"));
        assert!(!accepts("/a.gif"));
        assert!(!accepts("/a.webp"));
        assert!(!accepts("/a.mp4"));
        assert!(!accepts("/no-extension"));
    }
}
