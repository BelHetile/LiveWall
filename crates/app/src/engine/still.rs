use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use objc2_av_foundation::{AVAssetImageGenerator, AVURLAsset};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_core_media::{CMTime, kCMTimeZero};
use objc2_foundation::NSError;
use scene::GpuContext;
use sha2::{Digest, Sha256};

use crate::app::{Event, post};
use crate::atomic;
use crate::cf::file_url;
use crate::media::av::CM_TIMESCALE;
use crate::model::{Item, ItemId, ItemKind};

const PNG_TYPE: &str = "public.png";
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

pub struct SceneStill {
    pub shared: Option<PathBuf>,
    pub viewport: (u32, u32),
    pub gpu: Option<Arc<GpuContext>>,
}

pub fn generate(item: &Item, still_time: f64, dest: PathBuf, scene_still: Option<SceneStill>) {
    match item.kind {
        ItemKind::Video => generate_video(item.id, &item.path, still_time, dest),
        ItemKind::Gif | ItemKind::Image => spawn_frame(item.id, Path::new(&item.path), dest),
        ItemKind::Scene => generate_scene(item, still_time, dest, scene_still),
        ItemKind::Web => {
            spawn_frame(item.id, &Path::new(&item.path).join(scene::COVER), dest);
        }
    }
}

fn generate_scene(item: &Item, still_time: f64, dest: PathBuf, config: Option<SceneStill>) {
    let item_id = item.id;
    let dir = PathBuf::from(&item.path);
    let properties = item.properties.clone();
    tokio::task::spawn_blocking(move || {
        let result = render_scene_still(&dir, &properties, still_time, config);
        match result {
            Ok(bytes) => match atomic::write(&dest, &bytes) {
                Ok(()) => post(Event::StillReady {
                    item: item_id,
                    path: dest,
                }),
                Err(error) => {
                    tracing::warn!(item = %item_id, %error, "cannot write still");
                    failed(&dest);
                }
            },
            Err(message) => {
                tracing::warn!(item = %item_id, %message, "cannot render a scene still; using the cover");
                let cover = dir.join(scene::COVER);
                match crate::media::orient::upright_image(&cover) {
                    Some(image) => finish(item_id, &image, &dest),
                    None => failed(&dest),
                }
            }
        }
    });
}

#[allow(clippy::cast_possible_truncation)]
fn render_scene_still(
    dir: &Path,
    properties: &std::collections::BTreeMap<String, serde_json::Value>,
    still_time: f64,
    config: Option<SceneStill>,
) -> Result<Vec<u8>, String> {
    let config = config.ok_or_else(|| "scene still has no settings".to_string())?;
    let gpu = match config.gpu {
        Some(gpu) => gpu,
        None => Arc::new(GpuContext::new().map_err(|error| error.to_string())?),
    };
    let storage = crate::engine::scene::read_storage(dir);
    let assets = scene::SceneAssetSource::open(dir, config.shared.as_deref())
        .map_err(|error| error.to_string())?
        .with_user_property_overrides(properties.clone())
        .with_property_files(dir.join("files"))
        .with_saved_storage(storage);
    let viewport = (config.viewport.0.max(1), config.viewport.1.max(1));
    let mut renderer = scene::SceneRenderer::load_for_viewport(
        &gpu,
        &assets,
        scene::wgpu::TextureFormat::Bgra8Unorm,
        Some(viewport),
    )
    .map_err(|error| error.to_string())?;
    let png = renderer
        .render_to_png_bytes(&gpu, viewport.0, viewport.1, still_time as f32, None)
        .map_err(|error| error.to_string())?;
    renderer.destroy();
    return Ok(png);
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
    let block = block2::RcBlock::new(
        move |image: *mut CGImage, _time: CMTime, error: *mut NSError| {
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
        },
    );
    let requested = unsafe { CMTime::with_seconds(still_time.max(0.0), CM_TIMESCALE) };
    unsafe { generator.generateCGImageAsynchronouslyForTime_completionHandler(requested, &block) };
}

fn spawn_frame(item: ItemId, path: &Path, dest: PathBuf) {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let Some(image) = crate::media::orient::upright_image(&path) else {
            failed(&dest);
            return;
        };
        finish(item, &image, &dest);
    });
}

fn finish(item: ItemId, image: &CFRetained<CGImage>, dest: &Path) {
    let written = crate::media::encode_image(image, PNG_TYPE, "still")
        .and_then(|bytes| atomic::write(dest, &bytes));
    match written {
        Ok(()) => post(Event::StillReady {
            item,
            path: dest.to_path_buf(),
        }),
        Err(error) => {
            tracing::warn!(item = %item, %error, "cannot write still");
            failed(dest);
        }
    }
}

fn failed(dest: &Path) {
    post(Event::StillFailed {
        path: dest.to_string_lossy().into_owned(),
    });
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
        assert_ne!(
            cache_key("/a.mp4", 10, 1.0),
            cache_key("/a.mp4", 10, 1.000_000_1)
        );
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
