use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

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

static WANTED: Mutex<BTreeMap<(ItemId, u64), PathBuf>> = Mutex::new(BTreeMap::new());
static TURN: Mutex<()> = Mutex::new(());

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

pub fn generate(item: ItemId, kind: ItemKind, path: &str, still_time: f64, dest: PathBuf) {
    match kind {
        ItemKind::Video => generate_video(item, path, still_time, dest),
        ItemKind::Gif | ItemKind::Image => spawn_frame(item, path, dest),
        ItemKind::Scene | ItemKind::Web => failed(&dest),
    }
}

struct Carried(CFRetained<CGImage>);

// Images never change once they are made, so any thread may read them.
unsafe impl Send for Carried {}

pub fn save(item: ItemId, picture: CFRetained<CGImage>, dest: PathBuf) {
    let carried = Carried(picture);
    tokio::task::spawn_blocking(move || {
        let Carried(picture) = { carried };
        finish(item, &picture, &dest);
    });
}

pub fn generate_cover(item: ItemId, path: PathBuf, longest: u32, dest: PathBuf) {
    tokio::task::spawn_blocking(move || match scene::cover(&path, usize::try_from(longest).unwrap_or(0)) {
        Some(image) => finish(item, &image, &dest),
        None => failed(&dest),
    });
}

fn generate_video(item: ItemId, path: &str, still_time: f64, dest: PathBuf) {
    let url = file_url(path);
    let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
    let generator = unsafe { AVAssetImageGenerator::assetImageGeneratorWithAsset(&asset) };
    unsafe {
        generator.setAppliesPreferredTrackTransform(true);
        generator.setRequestedTimeToleranceBefore(kCMTimeZero);
        generator.setRequestedTimeToleranceAfter(kCMTimeZero);
    }
    let block = block2::RcBlock::new(move |image: *mut CGImage, _time: CMTime, error: *mut NSError| {
        if !error.is_null() {
            tracing::warn!(item = %item, "still generation failed");
            failed(&dest);
            return;
        }
        let Some(image) = NonNull::new(image) else {
            failed(&dest);
            return;
        };
        let image = unsafe { CFRetained::retain(image) };
        finish(item, &image, &dest);
    });
    let requested = unsafe { CMTime::with_seconds(still_time.max(0.0), CM_TIMESCALE) };
    unsafe { generator.generateCGImageAsynchronouslyForTime_completionHandler(requested, &block) };
}

fn spawn_frame(item: ItemId, path: &str, dest: PathBuf) {
    let path = path.to_string();
    tokio::task::spawn_blocking(move || {
        let Some(url) = cf_file_url(&path) else {
            failed(&dest);
            return;
        };
        let Some(source) = (unsafe { CGImageSource::with_url(&url, None) }) else {
            failed(&dest);
            return;
        };
        let Some(image) = (unsafe { source.image_at_index(0, None) }) else {
            failed(&dest);
            return;
        };
        finish(item, &image, &dest);
    });
}

// A slider in the inspector asks for many stills in a row: only the last one is drawn, one scene at a time.
pub fn generate_scene(item: ItemId, setup: Setup, still_time: f64, longest: u32, dest: PathBuf) {
    let slot = (item, still_time.to_bits());
    if let Ok(mut wanted) = WANTED.lock() {
        wanted.insert(slot, dest.clone());
    }
    let current =
        move |dest: &Path| WANTED.lock().is_ok_and(|wanted| wanted.get(&slot).is_some_and(|last| last == dest));
    let target = dest.clone();
    let body = move || {
        std::thread::sleep(SETTLE);
        let turn = if current(&dest) { TURN.lock().ok() } else { None };
        if turn.is_none() || !current(&dest) {
            failed(&dest);
            return;
        }
        match scene_image(&setup, still_time, longest) {
            Some(image) => finish(item, &image, &dest),
            None => failed(&dest),
        }
    };
    if std::thread::Builder::new().name("scene still".to_string()).stack_size(STACK).spawn(body).is_err() {
        failed(&target);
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

fn finish(item: ItemId, image: &CFRetained<CGImage>, dest: &Path) {
    match write_png(image, dest) {
        Ok(()) => post(Event::StillReady { item, path: dest.to_path_buf() }),
        Err(error) => {
            tracing::warn!(item = %item, %error, "cannot write still");
            failed(dest);
        }
    }
}

fn failed(dest: &Path) {
    post(Event::StillFailed { path: dest.to_string_lossy().into_owned() });
}

fn write_png(image: &CFRetained<CGImage>, dest: &Path) -> io::Result<()> {
    let data = CFMutableData::new(None, 0).ok_or_else(|| io::Error::other("cannot allocate still data"))?;
    let kind = CFString::from_str(PNG_TYPE);
    let destination = unsafe { CGImageDestination::with_data(&data, &kind, 1, None) }
        .ok_or_else(|| io::Error::other("cannot create image destination"))?;
    unsafe { destination.add_image(image, None) };
    if !unsafe { destination.finalize() } {
        return Err(io::Error::other("cannot finalize still"));
    }
    let bytes = unsafe { std::slice::from_raw_parts(data.byte_ptr(), usize::try_from(data.length()).unwrap_or(0)) };
    let dir = dest.parent().unwrap_or_else(|| Path::new("."));
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(dest).map_err(|error| error.error)?;
    return Ok(());
}

#[cfg(test)]
mod tests {
    use super::*;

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
