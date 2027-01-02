use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2_av_foundation::{AVAssetImageGenerator, AVAssetTrack, AVError, AVMediaType, AVMediaTypeVideo, AVURLAsset};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::CGImage;
use objc2_core_media::{CMFormatDescription, CMTime};
use objc2_foundation::{NSArray, NSError, NSInteger, NSString, NSURL};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceThumbnailMaxPixelSize,
};

use crate::cf::{cf_i64, file_url};

pub const CM_TIMESCALE: i32 = 600;
pub const TICK: f64 = 1.0 / 600.0;

static MARK: AtomicU32 = AtomicU32::new(0);

/// Opens a video.
pub fn asset(path: impl AsRef<Path>) -> Retained<AVURLAsset> {
    let url = marked(file_url(path), mark());
    return unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
}

/// Videos opened from now on share nothing with the ones that are open. When a disk is pulled out, macOS hands out its
/// dead files for the same address as long as anything holds one of them, even if the disk is back.
pub fn open_anew() {
    MARK.fetch_add(1, Ordering::Relaxed);
}

pub fn mark() -> u32 {
    return MARK.load(Ordering::Relaxed);
}

// The mark changes the address, but not the file it leads to.
fn marked(url: Retained<NSURL>, mark: u32) -> Retained<NSURL> {
    if mark == 0 {
        return url;
    }
    let address = url.absoluteString().map(|address| NSString::from_str(&format!("{address}#{mark}")));
    return address.and_then(|address| NSURL::URLWithString(&address)).unwrap_or(url);
}

/// A picture of a video and the second it belongs to.
pub struct Picture {
    pub image: CFRetained<CGImage>,
    pub time: f64,
}

// Images never change once they are made, so any thread may read them.
unsafe impl Send for Picture {}

/// Asks for the picture of a moment. In a cut video the sound often begins before the pictures or goes on after them:
/// there the answer is the nearest picture.
pub fn picture_at(
    generator: &Retained<AVAssetImageGenerator>,
    time: f64,
    done: impl Fn(Result<Picture, String>) + Send + Sync + 'static,
) {
    let (again, done) = (generator.clone(), Arc::new(done));
    ask(generator, time, move |answer| match answer {
        Err((code, _)) if code == AVError::NoImageAtTime.0 => ask_nearest(&again, time, &done),
        answer => done(answer.map_err(|(_, reason)| reason)),
    });
}

fn ask(generator: &AVAssetImageGenerator, time: f64, done: impl Fn(Result<Picture, (NSInteger, String)>) + 'static) {
    let block = RcBlock::new(move |image: *mut CGImage, actual: CMTime, error: *mut NSError| {
        autoreleasepool(|_| {
            done(match (NonNull::new(image), unsafe { error.as_ref() }) {
                (Some(image), None) => {
                    Ok(Picture { image: unsafe { CFRetained::retain(image) }, time: unsafe { actual.seconds() } })
                }
                (_, Some(error)) => Err((error.code(), error.localizedDescription().to_string())),
                (None, None) => Err((0, "no image produced".to_string())),
            });
        });
    });
    let requested = unsafe { CMTime::with_seconds(time.max(0.0), CM_TIMESCALE) };
    unsafe { generator.generateCGImageAsynchronouslyForTime_completionHandler(requested, &block) };
}

fn ask_nearest(
    generator: &Retained<AVAssetImageGenerator>,
    time: f64,
    done: &Arc<impl Fn(Result<Picture, String>) + Send + Sync + 'static>,
) {
    const NONE: &str = "the video has no pictures";
    let Some(media) = (unsafe { AVMediaTypeVideo }) else { return done(Err(NONE.to_string())) };
    let (again, done) = (generator.clone(), Arc::clone(done));
    let block = RcBlock::new(move |tracks: *mut NSArray<AVAssetTrack>, _error: *mut NSError| {
        let track = unsafe { tracks.as_ref() }.and_then(NSArray::firstObject);
        let Some(near) = track.and_then(|track| nearest(&pictured(&track), time)) else {
            return done(Err(NONE.to_string()));
        };
        let done = Arc::clone(&done);
        ask(&again, near, move |answer| done(answer.map_err(|(_, reason)| reason)));
    });
    unsafe { generator.asset().loadTracksWithMediaType_completionHandler(media, &block) };
}

/// When a cut video shows its first picture, if only its sound runs before.
pub fn first_picture(track: &AVAssetTrack) -> Option<f64> {
    return pictured(track).first().map(|(start, _)| *start).filter(|start| *start > 0.0).map(|start| start + TICK);
}

/// From when to when a video has pictures.
fn pictured(track: &AVAssetTrack) -> Vec<(f64, f64)> {
    let parts = unsafe { track.segments() };
    return parts
        .iter()
        .filter(|part| !unsafe { part.isEmpty() })
        .map(|part| unsafe { part.timeMapping() }.target)
        .map(|shown| unsafe { (shown.start.seconds(), shown.end().seconds()) })
        .collect();
}

fn nearest(parts: &[(f64, f64)], time: f64) -> Option<f64> {
    return parts
        .iter()
        .map(|(start, end)| time.min(end - TICK).max(start + TICK))
        .min_by(|left, right| (left - time).abs().total_cmp(&(right - time).abs()));
}

pub fn load_track(asset: &AVURLAsset, media: &AVMediaType) -> Result<Option<Retained<AVAssetTrack>>, String> {
    let (sender, receiver) = mpsc::channel();
    let block = RcBlock::new(move |tracks: *mut NSArray<AVAssetTrack>, error: *mut NSError| {
        let result = if error.is_null() {
            Ok(NonNull::new(tracks)
                .map(|tracks| unsafe { tracks.as_ref() })
                .and_then(|tracks| if tracks.count() == 0 { None } else { Some(tracks.objectAtIndex(0)) }))
        } else {
            Err(unsafe { error.as_ref() }
                .map_or_else(|| "cannot load tracks".to_string(), |error| error.localizedDescription().to_string()))
        };
        let _ = sender.send(result);
    });
    unsafe { asset.loadTracksWithMediaType_completionHandler(media, &block) };
    return receiver.recv().unwrap_or_else(|_| Err("track load was dropped".to_string()));
}

pub fn format_description(track: &AVAssetTrack) -> Option<CFRetained<CMFormatDescription>> {
    let descriptions = unsafe { track.formatDescriptions() };
    if descriptions.count() == 0 {
        return None;
    }
    let object = descriptions.objectAtIndex(0);
    let pointer = NonNull::from(&*object).cast::<CMFormatDescription>();
    return Some(unsafe { CFRetained::retain(pointer) });
}

pub fn image_size(source: &CGImageSource) -> (u32, u32) {
    let Some(properties) = (unsafe { source.properties_at_index(0, None) }) else {
        return (0, 0);
    };
    let properties: &CFDictionary<CFString, CFType> = unsafe { properties.cast_unchecked() };
    let width = cf_i64(properties.get(unsafe { kCGImagePropertyPixelWidth }).as_deref())
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0);
    let height = cf_i64(properties.get(unsafe { kCGImagePropertyPixelHeight }).as_deref())
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0);
    if crate::media::orient::swaps_axes(crate::media::orient::orientation(source)) {
        return (height, width);
    }
    return (width, height);
}

pub fn thumbnail_options(max_px: usize) -> CFRetained<CFDictionary<CFString, CFType>> {
    let keys: [&CFString; 3] = [
        unsafe { kCGImageSourceCreateThumbnailFromImageAlways },
        unsafe { kCGImageSourceCreateThumbnailWithTransform },
        unsafe { kCGImageSourceThumbnailMaxPixelSize },
    ];
    let truthy: &CFType = CFBoolean::new(true).as_ref();
    let max = CFNumber::new_i64(i64::try_from(max_px).unwrap_or(i64::MAX));
    let max_ref: &CFType = max.as_ref();
    let values: [&CFType; 3] = [truthy, truthy, max_ref];
    return CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
}

#[cfg(test)]
mod tests {
    use objc2_core_media::kCMTimeZero;

    use super::*;

    // Two seconds of sound, and pictures from 0.5 to 1.5 s, like a video that was cut without converting it.
    const CUT: &[u8] = include_bytes!("cut.mp4");

    #[test]
    fn a_moment_without_a_picture_gets_the_nearest_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cut.mp4");
        std::fs::write(&path, CUT).unwrap();
        open_anew();
        let asset = asset(&path);
        assert!(unsafe { asset.URL() }.fragment().is_some(), "a mark");
        for (moment, expected) in [(0.0, 0.5), (0.3, 0.5), (1.0, 1.0), (1.45, 1.4), (1.9, 1.4), (5.0, 1.4)] {
            let generator = unsafe { AVAssetImageGenerator::assetImageGeneratorWithAsset(&asset) };
            unsafe {
                generator.setRequestedTimeToleranceBefore(kCMTimeZero);
                generator.setRequestedTimeToleranceAfter(kCMTimeZero);
            }
            let (sender, receiver) = mpsc::channel();
            picture_at(&generator, moment, move |answer| sender.send(answer).unwrap());
            let picture = receiver.recv_timeout(std::time::Duration::from_secs(20)).expect("an answer");
            let time = picture.expect("a picture").time;
            assert!((time - expected).abs() < 0.01, "at {moment} there is the picture of {time}");
        }
    }

    #[test]
    fn the_nearest_moment_is_just_inside_of_a_part_with_pictures() {
        let parts = [(0.5, 1.5), (3.0, 4.0)];
        for (moment, expected) in
            [(0.0, 0.5 + TICK), (1.0, 1.0), (2.0, 1.5 - TICK), (2.9, 3.0 + TICK), (9.0, 4.0 - TICK)]
        {
            assert!((nearest(&parts, moment).unwrap() - expected).abs() < 1e-9, "{moment}");
        }
        assert_eq!(nearest(&[], 1.0), None);
    }

    #[test]
    fn a_mark_changes_only_the_address() {
        let parts = |url: &NSURL| [url.path(), url.fragment()].map(|part| part.map(|part| part.to_string()));
        for path in ["/Volumes/My Films/100% #1, why?.mp4", "/Volumes/Фильмы/ё й.mov", "/Volumes/a/./b//c.mp4"]
        {
            let [place, none] = parts(&file_url(path));
            assert!(place.is_some() && none.is_none(), "{path}");
            assert_eq!(parts(&marked(file_url(path), 7)), [place.clone(), Some("7".into())]);
            assert_eq!(parts(&marked(file_url(path), 0)), [place, None]);
        }
    }

    #[test]
    fn thumbnail_options_carry_three_keys() {
        let options = thumbnail_options(480);
        let options: &CFDictionary<CFString, CFType> = &options;
        assert_eq!(options.len(), 3);
    }
}
