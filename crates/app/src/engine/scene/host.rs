use std::io::Write;
use std::path::{Path, PathBuf};

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{AVAssetReader, AVAssetReaderTrackOutput, AVAssetTrack, AVMediaTypeVideo, AVURLAsset};
use objc2_core_media::{
    CMSampleBuffer, CMTime, CMTimeRange, CMVideoFormatDescriptionGetDimensions, kCMTimePositiveInfinity,
};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use scene::render::{Film, Host};
use tempfile::NamedTempFile;

use crate::cf::file_url;
use crate::media::av::{CM_TIMESCALE, format_description, load_track};

const FONT_FOLDERS: [&str; 3] = ["/System/Library/Fonts/Supplemental", "/System/Library/Fonts", "/Library/Fonts"];
const FONT_KINDS: [&str; 3] = ["ttf", "ttc", "otf"];
const SPARE_FONTS: [&str; 3] = ["arialunicode", "applesymbols", "arial"];
const DAY: f32 = 86_400.0;
const JUMP: f64 = 1.0;

pub struct System;

struct Run {
    output: Retained<AVAssetReaderTrackOutput>,
    ahead: Option<Retained<CMSampleBuffer>>,
    turn: f64,
    last: f64,
    _reader: Retained<AVAssetReader>,
}

struct Reel {
    asset: Retained<AVURLAsset>,
    track: Retained<AVAssetTrack>,
    size: (u32, u32),
    duration: f64,
    run: Option<Run>,
    _file: NamedTempFile,
}

fn plain(name: &str) -> String {
    return name.chars().filter(|letter| letter.is_alphanumeric()).collect::<String>().to_lowercase();
}

fn alias(family: &str) -> &str {
    return match family {
        "consolas" | "monospace" | "lucidaconsole" | "cascadiacode" => "menlo",
        "cambria" | "serif" | "constantia" | "palatinolinotype" | "times" => "timesnewroman",
        "sansserif" | "segoeui" | "calibri" | "candara" | "corbel" | "microsoftsansserif" => "arial",
        "comicsans" => "comicsansms",
        "trebuchet" => "trebuchetms",
        "courier" => "couriernew",
        other => other,
    };
}

fn font_file(folders: &[&str], family: &str) -> Option<PathBuf> {
    let family = plain(family);
    let wanted = alias(&family);
    let fits = |path: &Path| {
        let kind = path.extension().and_then(|kind| kind.to_str()).unwrap_or_default().to_ascii_lowercase();
        return FONT_KINDS.contains(&kind.as_str())
            && path.file_stem().and_then(|stem| stem.to_str()).is_some_and(|stem| plain(stem) == wanted);
    };
    let entries = folders.iter().filter_map(|folder| std::fs::read_dir(folder).ok()).flatten().flatten();
    return entries.map(|entry| entry.path()).find(|path| fits(path));
}

impl Host for System {
    fn film(&self, bytes: &[u8]) -> Option<Box<dyn Film>> {
        return Reel::open(bytes).map(|reel| Box::new(reel) as Box<dyn Film>);
    }

    fn font(&self, family: &str) -> Option<Vec<u8>> {
        return std::fs::read(font_file(&FONT_FOLDERS, family)?).ok();
    }

    fn spare_fonts(&self) -> Vec<Vec<u8>> {
        return SPARE_FONTS.iter().filter_map(|family| self.font(family)).collect();
    }

    fn daytime(&self) -> f32 {
        let now = jiff::Zoned::now();
        let minutes = f32::from(now.hour()) * 60.0 + f32::from(now.minute());
        return (minutes * 60.0 + f32::from(now.second())) / DAY;
    }
}

fn settings() -> Retained<NSDictionary<NSString, AnyObject>> {
    let key = NSString::from_str("PixelFormatType");
    let value = NSNumber::numberWithUnsignedInt(kCVPixelFormatType_32BGRA);
    let keys: [&NSString; 1] = [&key];
    let values: [&AnyObject; 1] = [&value];
    return NSDictionary::from_slices(&keys, &values);
}

fn deliver(sample: &CMSampleBuffer, size: (u32, u32), show: &mut dyn FnMut(&[u8], u32)) {
    let Some(buffer) = (unsafe { sample.image_buffer() }) else { return };
    if unsafe { CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return;
    }
    let (width, height) = (CVPixelBufferGetWidth(&buffer), CVPixelBufferGetHeight(&buffer));
    let (row, base) = (CVPixelBufferGetBytesPerRow(&buffer), CVPixelBufferGetBaseAddress(&buffer).cast::<u8>());
    let expected = u32::try_from(width).ok().zip(u32::try_from(height).ok()) == Some(size);
    if let (true, false, Ok(line), Some(length)) =
        (expected, base.is_null(), u32::try_from(row), row.checked_mul(height))
        && width.checked_mul(4).is_some_and(|min| row >= min)
        && length <= 128 << 20
    {
        show(unsafe { std::slice::from_raw_parts(base, length) }, line);
    }
    unsafe { CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags::ReadOnly) };
}

impl Reel {
    fn open(bytes: &[u8]) -> Option<Self> {
        let mut file = tempfile::Builder::new().suffix(".mp4").tempfile().ok()?;
        file.write_all(bytes).ok()?;
        file.flush().ok()?;
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&file_url(file.path()), None) };
        let track = load_track(&asset, unsafe { AVMediaTypeVideo }?).ok().flatten()?;
        // As its pictures are stored: a film can ask to be shown wider or narrower than that.
        let stored = unsafe { CMVideoFormatDescriptionGetDimensions(&*format_description(&track)?) };
        let size = (u32::try_from(stored.width).ok()?, u32::try_from(stored.height).ok()?);
        let duration = unsafe { track.timeRange().duration.seconds() };
        let usable = duration.is_finite() && duration > 0.0 && size.0 > 0 && size.1 > 0;
        return usable.then_some(Self { asset, track, size, duration, run: None, _file: file });
    }

    fn start(&self, turn: f64, time: f64) -> Option<Run> {
        let reader = unsafe { AVAssetReader::initWithAsset_error(AVAssetReader::alloc(), &self.asset) }.ok()?;
        let output = unsafe {
            AVAssetReaderTrackOutput::initWithTrack_outputSettings(
                AVAssetReaderTrackOutput::alloc(),
                &self.track,
                Some(&settings()),
            )
        };
        unsafe { output.setAlwaysCopiesSampleData(false) };
        if !unsafe { reader.canAddOutput(&output) } {
            return None;
        }
        unsafe {
            reader.addOutput(&output);
            if time > 0.0 {
                let start = CMTime::with_seconds(time, CM_TIMESCALE);
                reader.setTimeRange(CMTimeRange::new(start, kCMTimePositiveInfinity));
            }
        }
        let started = unsafe { reader.startReading() };
        return started.then_some(Run { output, ahead: None, turn, last: time, _reader: reader });
    }
}

#[allow(clippy::float_cmp)]
fn continues(turn: f64, last: f64, next_turn: f64, next: f64) -> bool {
    return turn == next_turn && next >= last && next - last < JUMP;
}

impl Film for Reel {
    fn size(&self) -> (u32, u32) {
        return self.size;
    }

    fn frame(&mut self, seconds: f64, show: &mut dyn FnMut(&[u8], u32)) {
        let turn = (seconds / self.duration).floor();
        let time = (seconds - turn * self.duration).max(0.0);
        if self.run.as_ref().is_none_or(|run| !continues(run.turn, run.last, turn, time)) {
            let near_start = time < JUMP;
            self.run = self.start(turn, if near_start { 0.0 } else { time });
        }
        let Some(run) = &mut self.run else { return };
        run.last = time;
        let mut newest = None;
        loop {
            if run.ahead.is_none() {
                run.ahead = unsafe { run.output.copyNextSampleBuffer() };
            }
            let due = |sample: &mut Retained<CMSampleBuffer>| {
                return unsafe { sample.presentation_time_stamp().seconds() } <= time;
            };
            let Some(sample) = run.ahead.take_if(due) else { break };
            newest = Some(sample);
        }
        if let Some(sample) = newest {
            deliver(&sample, self.size, show);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::orient::tests::clip;

    #[test]
    fn a_film_with_oblong_pixels_is_shown() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut bytes = std::fs::read(clip(dir.path())).expect("read");
        let width = bytes.windows(4).position(|part| part == b"tkhd").expect("track") + 80;
        assert_eq!(bytes[width..width + 8], [0, 64, 0, 0, 0, 32, 0, 0]);
        bytes[width + 1] = 128;
        let mut film = System.film(&bytes).expect("film");
        let mut shown = 0;
        film.frame(0.0, &mut |pixels, row| shown += pixels.len() / row as usize);
        assert_eq!((film.size(), shown), ((64, 32), 32));
    }

    #[test]
    fn fonts_are_found_by_their_family() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["Times New Roman.ttf", "Menlo.ttc", "Arial.ttf", "Arial Bold.ttf", "Notes.txt"] {
            std::fs::write(dir.path().join(name), name).expect("write");
        }
        let folder = dir.path().to_string_lossy().into_owned();
        let found = |family: &str| {
            let path = font_file(&["/nowhere", &folder], family)?;
            return path.file_name().map(|name| name.to_string_lossy().into_owned());
        };
        assert_eq!(found("arial").as_deref(), Some("Arial.ttf"));
        assert_eq!(found("Times-New Roman").as_deref(), Some("Times New Roman.ttf"));
        assert_eq!(found("consolas").as_deref(), Some("Menlo.ttc"));
        assert_eq!(found("sansserif").as_deref(), Some("Arial.ttf"));
        assert_eq!(found("notes"), None);
    }

    #[test]
    fn a_film_is_read_on_until_it_loops_or_jumps() {
        assert!(continues(0.0, 1.0, 0.0, 1.04) && continues(0.0, 1.0, 0.0, 1.0));
        assert!(!continues(0.0, 9.9, 1.0, 0.1), "a new round starts over");
        assert!(!continues(0.0, 5.0, 0.0, 4.0) && !continues(0.0, 1.0, 0.0, 8.0));
    }

    #[test]
    fn the_day_goes_from_zero_to_one() {
        assert!((0.0..1.0).contains(&System.daytime()));
    }
}
