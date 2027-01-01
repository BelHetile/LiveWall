use std::cell::Cell;
use std::io::{Cursor, Write};
use std::ptr::NonNull;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use block2::RcBlock;
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, Frames, ImageDecoder, RgbaImage};
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderTrackOutput, AVAssetTrack, AVMediaTypeVideo, AVURLAsset,
};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeRange, kCMTimePositiveInfinity};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString, NSURL};
use tempfile::NamedTempFile;

use crate::render::context::GpuContext;
use crate::render::texture::{GpuTexture, upload_raw_2d};

const IDLE_DECODER: Duration = Duration::from_secs(2);
const FIRST_FRAME_WAIT: Duration = Duration::from_millis(2500);
const SEEK_AHEAD: f64 = 1.0;
const TIMESCALE: i32 = 60_000;
const MAX_GIF_DIM: u32 = 8192;

pub enum Movie<'a> {
    Mp4(&'a [u8]),
    Gif(&'a [u8]),
}

#[derive(Default)]
struct Slot {
    target: f64,
    asked: u64,
    served: u64,
    frame: Option<Vec<u8>>,
    stop: bool,
}

#[derive(Default)]
struct Shared {
    slot: Mutex<Slot>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Slot> {
        return self.slot.lock().unwrap_or_else(PoisonError::into_inner);
    }
}

struct Opened {
    size: (u32, u32),
    natural_size: (u32, u32),
    duration: f64,
    format: wgpu::TextureFormat,
    pixels: Vec<u8>,
}

pub struct VideoTexturePlayer {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    size: (u32, u32),
    duration: f64,
    started: Cell<bool>,
    wait_for: Cell<Option<u64>>,
    script_time: Cell<Option<f64>>,
}

impl VideoTexturePlayer {
    pub fn open(
        gpu: &GpuContext,
        movie: &Movie,
        flags_raw: u32,
        label: &str,
        max_dim: Option<u32>,
    ) -> Result<(Self, GpuTexture), String> {
        let source = Source::new(movie)?;
        let shared = Arc::new(Shared::default());
        let (sender, receiver) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("scene-video".to_string())
            .spawn({
                let shared = Arc::clone(&shared);
                move || run(source, max_dim, &shared, &sender)
            })
            .map_err(|error| error.to_string())?;
        let opened = receiver
            .recv()
            .unwrap_or_else(|_| Err("the video decoder stopped".to_string()))?;
        let (width, height) = opened.size;
        let mut texture = upload_raw_2d(
            gpu,
            label,
            opened.format,
            opened.size,
            opened.size,
            &opened.pixels,
            width * 4,
            height,
            flags_raw,
            false,
            0,
        );
        texture.natural_size = opened.natural_size;
        let player = Self {
            shared,
            worker: Some(worker),
            size: opened.size,
            duration: opened.duration,
            started: Cell::new(false),
            wait_for: Cell::new(None),
            script_time: Cell::new(None),
        };
        return Ok((player, texture));
    }

    pub fn duration(&self) -> f64 {
        return self.duration;
    }

    pub fn has_started(&self) -> bool {
        return self.started.get();
    }

    pub fn set_time(&self, time_sec: f64) {
        self.script_time.set(Some(time_sec));
    }

    pub fn request_time(&self, time_sec: f64) {
        let time_sec = self.script_time.get().unwrap_or(time_sec);
        let mut slot = self.shared.lock();
        slot.target = time_sec;
        slot.asked += 1;
        if !self.started.replace(true) {
            self.wait_for.set(Some(slot.asked));
        }
        self.shared.changed.notify_all();
    }

    pub fn upload_ready(&self, gpu: &GpuContext, target: &GpuTexture) {
        let mut slot = self.shared.lock();
        if let Some(asked) = self.wait_for.take() {
            slot = self
                .shared
                .changed
                .wait_timeout_while(slot, FIRST_FRAME_WAIT, |slot| slot.served < asked)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let Some(frame) = slot.frame.take() else {
            return;
        };
        drop(slot);
        let (width, height) = self.size;
        gpu.queue().write_texture(
            target.texture.as_image_copy(),
            &frame,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
}

impl Drop for VideoTexturePlayer {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.changed.notify_all();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::warn!("a scene video decoder crashed");
        }
    }
}

enum Source {
    File(NamedTempFile),
    Gif(Arc<[u8]>),
}

impl Source {
    fn new(movie: &Movie) -> Result<Self, String> {
        let bytes = match movie {
            Movie::Gif(bytes) => return Ok(Self::Gif(Arc::from(*bytes))),
            Movie::Mp4(bytes) => bytes,
        };
        let mut file = tempfile::Builder::new()
            .prefix("livewall-")
            .suffix(".mp4")
            .tempfile()
            .map_err(|error| error.to_string())?;
        file.write_all(bytes).map_err(|error| error.to_string())?;
        return Ok(Self::File(file));
    }
}

enum Decoder {
    Video(VideoDecoder),
    Gif(GifFrames),
}

impl Decoder {
    fn open(source: Source, max_dim: Option<u32>) -> Result<Self, String> {
        match source {
            Source::File(file) => return VideoDecoder::open(file, max_dim).map(Self::Video),
            Source::Gif(bytes) => return GifFrames::open(bytes).map(Self::Gif),
        }
    }

    fn opened(&mut self) -> Result<Opened, String> {
        let pixels = self
            .frame_at(0.0)?
            .ok_or_else(|| "the video has no frames".to_string())?;
        let (size, natural_size, duration, format) = match self {
            Self::Video(video) => (
                video.size,
                video.natural_size,
                video.duration,
                wgpu::TextureFormat::Bgra8Unorm,
            ),
            Self::Gif(gif) => (
                gif.size,
                gif.size,
                gif.duration,
                wgpu::TextureFormat::Rgba8Unorm,
            ),
        };
        return Ok(Opened {
            size,
            natural_size,
            duration,
            format,
            pixels,
        });
    }

    fn frame_at(&mut self, time: f64) -> Result<Option<Vec<u8>>, String> {
        match self {
            Self::Video(video) => return video.frame_at(time),
            Self::Gif(gif) => return gif.frame_at(time),
        }
    }

    fn close(&mut self) {
        match self {
            Self::Video(video) => video.reading = None,
            Self::Gif(gif) => gif.reading = None,
        }
    }
}

struct GifFrames {
    bytes: Arc<[u8]>,
    size: (u32, u32),
    duration: f64,
    reading: Option<GifReading>,
}

struct GifReading {
    frames: Frames<'static>,
    next: Option<RgbaImage>,
    next_at: f64,
    after_next: f64,
    position: f64,
}

impl GifFrames {
    fn open(bytes: Arc<[u8]>) -> Result<Self, String> {
        let decoder =
            GifDecoder::new(Cursor::new(Arc::clone(&bytes))).map_err(|error| error.to_string())?;
        let size = decoder.dimensions();
        if size.0 == 0 || size.1 == 0 || size.0.max(size.1) > MAX_GIF_DIM {
            return Err("the GIF has an unusable size".to_string());
        }
        let duration = decoder
            .into_frames()
            .map_while(Result::ok)
            .map(|frame| gif_delay(&frame))
            .sum();
        return Ok(Self {
            bytes,
            size,
            duration,
            reading: None,
        });
    }

    fn start(&self) -> Result<GifReading, String> {
        let decoder = GifDecoder::new(Cursor::new(Arc::clone(&self.bytes)))
            .map_err(|error| error.to_string())?;
        let mut reading = GifReading {
            frames: decoder.into_frames(),
            next: None,
            next_at: 0.0,
            after_next: 0.0,
            position: 0.0,
        };
        reading.read();
        return Ok(reading);
    }

    fn frame_at(&mut self, time: f64) -> Result<Option<Vec<u8>>, String> {
        let time = if self.duration > 0.0 {
            time.rem_euclid(self.duration)
        } else {
            0.0
        };
        let mut reading = match self.reading.take() {
            Some(reading) if time >= reading.position => reading,
            _ => self.start()?,
        };
        reading.position = time;
        let mut chosen = None;
        while reading.next.is_some() && reading.next_at <= time {
            chosen = reading.next.take();
            reading.read();
        }
        self.reading = Some(reading);
        return Ok(chosen.map(RgbaImage::into_raw));
    }
}

impl GifReading {
    fn read(&mut self) {
        self.next_at = self.after_next;
        self.next = self.frames.next().and_then(Result::ok).map(|frame| {
            self.after_next += gif_delay(&frame);
            return frame.into_buffer();
        });
    }
}

fn gif_delay(frame: &image::Frame) -> f64 {
    let delay = Duration::from(frame.delay()).as_secs_f64();
    return if delay > 0.011 { delay } else { 0.1 };
}

fn run(
    source: Source,
    max_dim: Option<u32>,
    shared: &Shared,
    opened: &mpsc::Sender<Result<Opened, String>>,
) {
    let result = autoreleasepool(|_| {
        let mut decoder = Decoder::open(source, max_dim)?;
        let opened = decoder.opened()?;
        return Ok((decoder, opened));
    });
    let mut decoder = match result {
        Ok((decoder, first)) => {
            let _ = opened.send(Ok(first));
            decoder
        }
        Err(error) => {
            let _ = opened.send(Err(error));
            return;
        }
    };
    let mut slot = shared.lock();
    loop {
        if slot.stop {
            return;
        }
        if slot.asked == slot.served {
            let (guard, timeout) = shared
                .changed
                .wait_timeout_while(slot, IDLE_DECODER, |slot| {
                    !slot.stop && slot.asked == slot.served
                })
                .unwrap_or_else(PoisonError::into_inner);
            slot = guard;
            if timeout.timed_out() {
                decoder.close();
                slot = shared
                    .changed
                    .wait_while(slot, |slot| !slot.stop && slot.asked == slot.served)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            continue;
        }
        let (target, asked) = (slot.target, slot.asked);
        drop(slot);
        let frame = autoreleasepool(|_| decoder.frame_at(target));
        slot = shared.lock();
        match frame {
            Ok(Some(frame)) => slot.frame = Some(frame),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "a scene video stopped");
                slot.served = u64::MAX;
                shared.changed.notify_all();
                return;
            }
        }
        slot.served = asked;
        shared.changed.notify_all();
    }
}

struct VideoDecoder {
    _file: NamedTempFile,
    asset: Retained<AVURLAsset>,
    track: Retained<AVAssetTrack>,
    natural_size: (u32, u32),
    size: (u32, u32),
    duration: f64,
    reading: Option<Reading>,
}

struct Reading {
    reader: Retained<AVAssetReader>,
    output: Retained<AVAssetReaderTrackOutput>,
    next: Option<(f64, CFRetained<CMSampleBuffer>)>,
    ended: bool,
    fresh: bool,
    position: f64,
}

impl Drop for Reading {
    fn drop(&mut self) {
        unsafe { self.reader.cancelReading() };
    }
}

impl VideoDecoder {
    fn open(file: NamedTempFile, max_dim: Option<u32>) -> Result<Self, String> {
        let path = NSString::from_str(&file.path().to_string_lossy());
        let url = NSURL::fileURLWithPath(&path);
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
        let track = video_track(&asset)?;
        let natural = unsafe { track.naturalSize() };
        let natural_size = (
            natural.width.abs().round() as u32,
            natural.height.abs().round() as u32,
        );
        if natural_size.0 == 0 || natural_size.1 == 0 {
            return Err("the video has no size".to_string());
        }
        let range = unsafe { track.timeRange() };
        let duration = unsafe { range.duration.seconds() };
        return Ok(Self {
            _file: file,
            asset,
            track,
            natural_size,
            size: fit(natural_size, max_dim),
            duration: if duration.is_finite() { duration } else { 0.0 },
            reading: None,
        });
    }

    fn start(&self, time: f64) -> Result<Reading, String> {
        let reader =
            unsafe { AVAssetReader::initWithAsset_error(AVAssetReader::alloc(), &self.asset) }
                .map_err(|error| error.localizedDescription().to_string())?;
        let output = unsafe {
            AVAssetReaderTrackOutput::initWithTrack_outputSettings(
                AVAssetReaderTrackOutput::alloc(),
                &self.track,
                Some(&output_settings(self.size)),
            )
        };
        unsafe { output.setAlwaysCopiesSampleData(false) };
        if !unsafe { reader.canAddOutput(&output) } {
            return Err("cannot read this video".to_string());
        }
        unsafe {
            reader.addOutput(&output);
            if time > 0.0 {
                reader.setTimeRange(CMTimeRange {
                    start: CMTime::with_seconds(time, TIMESCALE),
                    duration: kCMTimePositiveInfinity,
                });
            }
        }
        if !unsafe { reader.startReading() } {
            return Err(unsafe { reader.error() }.map_or_else(
                || "cannot start reading this video".to_string(),
                |error| error.localizedDescription().to_string(),
            ));
        }
        return Ok(Reading {
            reader,
            output,
            next: None,
            ended: false,
            fresh: true,
            position: time,
        });
    }

    fn frame_at(&mut self, time: f64) -> Result<Option<Vec<u8>>, String> {
        let time = if self.duration > 0.0 {
            time.rem_euclid(self.duration)
        } else {
            0.0
        };
        let mut reading = match self.reading.take() {
            Some(reading) if time >= reading.position && time <= reading.position + SEEK_AHEAD => {
                reading
            }
            _ => self.start(time)?,
        };
        let sample = reading.advance(time);
        self.reading = Some(reading);
        return sample.map(|sample| self.pixels(&sample)).transpose();
    }

    fn pixels(&self, sample: &CMSampleBuffer) -> Result<Vec<u8>, String> {
        let buffer = unsafe { sample.image_buffer() }.ok_or("a video frame is empty")?;
        return copy_pixels(&buffer, self.size);
    }
}

impl Reading {
    fn advance(&mut self, time: f64) -> Option<CFRetained<CMSampleBuffer>> {
        self.position = time;
        let mut chosen = None;
        loop {
            if self.next.is_none() && !self.ended {
                self.next = self.read();
                self.ended = self.next.is_none();
            }
            let due = self
                .next
                .as_ref()
                .is_some_and(|(at, _)| *at <= time + 0.001 || self.fresh);
            if !due {
                return chosen;
            }
            self.fresh = false;
            chosen = self.next.take().map(|(_, sample)| sample);
        }
    }

    fn read(&self) -> Option<(f64, CFRetained<CMSampleBuffer>)> {
        loop {
            let sample = unsafe { self.output.copyNextSampleBuffer() }?;
            if unsafe { sample.image_buffer() }.is_some() {
                let at = unsafe { sample.presentation_time_stamp().seconds() };
                return Some((at, sample.into()));
            }
        }
    }
}

fn fit((width, height): (u32, u32), max_dim: Option<u32>) -> (u32, u32) {
    let longest = width.max(height);
    let Some(max_dim) = max_dim.filter(|max_dim| longest > *max_dim) else {
        return (width, height);
    };
    let scale = f64::from(max_dim) / f64::from(longest);
    return (
        ((f64::from(width) * scale).round() as u32).max(1),
        ((f64::from(height) * scale).round() as u32).max(1),
    );
}

fn video_track(asset: &AVURLAsset) -> Result<Retained<AVAssetTrack>, String> {
    let media = unsafe { AVMediaTypeVideo }.ok_or("video is not supported here")?;
    let (sender, receiver) = mpsc::channel();
    let loaded = RcBlock::new(
        move |tracks: *mut NSArray<AVAssetTrack>, error: *mut NSError| {
            let track = NonNull::new(tracks)
                .and_then(|tracks| unsafe { tracks.as_ref() }.firstObject())
                .ok_or_else(|| {
                    return unsafe { error.as_ref() }.map_or_else(
                        || "the file has no video".to_string(),
                        |error| error.localizedDescription().to_string(),
                    );
                });
            let _ = sender.send(track);
        },
    );
    unsafe { asset.loadTracksWithMediaType_completionHandler(media, &loaded) };
    return receiver
        .recv()
        .unwrap_or_else(|_| Err("cannot open the video".to_string()));
}

fn output_settings((width, height): (u32, u32)) -> Retained<NSDictionary<NSString, AnyObject>> {
    let key = |key: &'static CFString| NSString::from_str(&key.to_string());
    let keys = unsafe {
        [
            key(kCVPixelBufferPixelFormatTypeKey),
            key(kCVPixelBufferWidthKey),
            key(kCVPixelBufferHeightKey),
        ]
    };
    let values = [
        NSNumber::new_u32(kCVPixelFormatType_32BGRA),
        NSNumber::new_u32(width),
        NSNumber::new_u32(height),
    ];
    let keys: [&NSString; 3] = [&keys[0], &keys[1], &keys[2]];
    let values: [&AnyObject; 3] = [&values[0], &values[1], &values[2]];
    return NSDictionary::from_slices(&keys, &values);
}

fn copy_pixels(buffer: &CVPixelBuffer, (width, height): (u32, u32)) -> Result<Vec<u8>, String> {
    let row = width as usize * 4;
    let rows = height as usize;
    let stride = CVPixelBufferGetBytesPerRow(buffer);
    if CVPixelBufferGetWidth(buffer) != width as usize
        || CVPixelBufferGetHeight(buffer) != rows
        || stride < row
    {
        return Err("a video frame has the wrong size".to_string());
    }
    if unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return Err("cannot read a video frame".to_string());
    }
    let base = CVPixelBufferGetBaseAddress(buffer).cast::<u8>();
    let mut pixels = Vec::with_capacity(row * rows);
    if !base.is_null() {
        for y in 0..rows {
            let line = unsafe { std::slice::from_raw_parts(base.add(y * stride), row) };
            pixels.extend_from_slice(line);
        }
    }
    unsafe { CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) };
    if pixels.is_empty() {
        return Err("a video frame is empty".to_string());
    }
    return Ok(pixels);
}
