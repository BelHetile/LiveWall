use std::cell::Cell;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderStatus, AVAssetReaderTrackOutput, AVAssetTrack, AVAssetWriter, AVAssetWriterInput,
    AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus, AVFileTypeMPEG4, AVFileTypeQuickTimeMovie,
    AVMediaTypeAudio, AVMediaTypeVideo, AVURLAsset,
};
use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType, CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGBitmapContextCreate, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo};
use objc2_core_media::{
    CMFormatDescription, CMTime, kCMFormatDescriptionExtension_ColorPrimaries,
    kCMFormatDescriptionExtension_ContentLightLevelInfo, kCMFormatDescriptionExtension_MasteringDisplayColorVolume,
    kCMFormatDescriptionExtension_TransferFunction, kCMFormatDescriptionExtension_YCbCrMatrix, kCMVideoCodecType_VP9,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferPool,
    CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString};
use objc2_image_io::CGImageSource;

use objc2_video_toolbox::{
    VTRegisterSupplementalVideoDecoderIfAvailable, kVTCompressionPropertyKey_ContentLightLevelInfo,
    kVTCompressionPropertyKey_MasteringDisplayColorVolume, kVTProfileLevel_HEVC_Main10_AutoLevel,
};

use crate::cf::{cf_file_url, cf_string, file_url, ns_string, object};
use crate::engine::gif::frame_delays;
use crate::media::av::{
    CM_TIMESCALE, TICK, asset, first_picture, format_description, image_size, load_track, thumbnail_options,
};
use crate::media::plan::{
    AAC_BITRATE, AAC_CHANNELS, AAC_SAMPLE_RATE, Audio, GifPlan, VideoPlan, bitrate, even, scale_dims,
};
use crate::media::{TranscodeError, orient};

const AAC: u32 = u32::from_be_bytes(*b"aac ");
const LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const POLL: Duration = Duration::from_millis(200);
const GRACE: Duration = Duration::from_secs(2);
const UNDRAWN: &str = "cannot draw the frames of the video";
const HD: &str = "ITU_R_709_2";
const SD: &str = "ITU_R_601_4";
const PRIMARIES: [&str; 5] = [HD, "EBU_3213", "SMPTE_C", "P3_D65", "ITU_R_2020"];
const TRANSFERS: [&str; 6] = [HD, "SMPTE_240M_1995", "SMPTE_ST_2084_PQ", "ITU_R_2100_HLG", "IEC_sRGB", "Linear"];
const MATRICES: [&str; 4] = [HD, SD, "SMPTE_240M_1995", "ITU_R_2020"];

pub type Progress = Arc<dyn Fn(f64) + Send + Sync>;
type Extra = Vec<(&'static CFString, CFRetained<CFType>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codec {
    Hevc,
    H264,
}

/// The names of the colors in a file. A writer leaves the values of the pictures as they are, so the new file has to
/// call them what the old one does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Colors {
    primaries: &'static str,
    transfer: &'static str,
    matrix: &'static str,
}

impl Colors {
    /// Pictures made on a computer.
    const SCREEN: Self = Self { primaries: HD, transfer: "IEC_sRGB", matrix: HD };

    fn of(description: Option<&CMFormatDescription>) -> Self {
        let name = |key: &CFString| cf_string(unsafe { description?.extension(key) }.as_deref());
        let (primaries, transfer, matrix) = unsafe {
            (
                name(kCMFormatDescriptionExtension_ColorPrimaries),
                name(kCMFormatDescriptionExtension_TransferFunction),
                name(kCMFormatDescriptionExtension_YCbCrMatrix),
            )
        };
        return Self::named(primaries.as_deref(), transfer.as_deref(), matrix.as_deref());
    }

    /// What a file leaves out is what macOS takes for it.
    fn named(primaries: Option<&str>, transfer: Option<&str>, matrix: Option<&str>) -> Self {
        let known =
            |names: &[&'static str], name: Option<&str>| names.iter().copied().find(|known| name == Some(known));
        let spare = if matrix == Some(SD) { "SMPTE_C" } else { HD };
        // The European number of the same matrix has no name of its own.
        let matrix = if matrix == Some("YCbCrMatrix#5") { Some(SD) } else { matrix };
        return Self {
            primaries: known(&PRIMARIES, primaries).unwrap_or(spare),
            transfer: known(&TRANSFERS, transfer).unwrap_or(HD),
            matrix: known(&MATRICES, matrix).unwrap_or(HD),
        };
    }
}

pub enum Task {
    Video(VideoPlan),
    Gif(GifPlan),
}

pub fn register_vp9() {
    unsafe { VTRegisterSupplementalVideoDecoderIfAvailable(kCMVideoCodecType_VP9) };
}

pub fn run(task: &Task, progress: &Progress, cancel: &Arc<AtomicBool>) -> Result<(), TranscodeError> {
    return match task {
        Task::Video(plan) => with_fallback(plan.hevc, |codec| encode_video(plan, codec, progress, cancel)),
        Task::Gif(plan) => with_fallback(true, |codec| encode_gif(plan, codec, progress, cancel)),
    };
}

pub fn reorient_video(input: &Path, output: &Path, turns: u8) -> Result<(), TranscodeError> {
    let _ = std::fs::remove_file(output);
    let asset = asset(input);
    let media = unsafe { AVMediaTypeVideo }.expect("video media type");
    let track = load_track(&asset, media).ok().flatten().ok_or(TranscodeError::NoVideo)?;
    let reader = unsafe { AVAssetReader::initWithAsset_error(AVAssetReader::alloc(), &asset) }
        .map_err(|error| ns_error(&error))?;
    let video_out = unsafe {
        AVAssetReaderTrackOutput::initWithTrack_outputSettings(AVAssetReaderTrackOutput::alloc(), &track, None)
    };
    unsafe { video_out.setAlwaysCopiesSampleData(false) };
    let hint = format_description(&track);
    let video_in = unsafe {
        AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(media, None, hint.as_deref())
    };
    let size = unsafe { track.naturalSize() };
    let transform = orient::turn(unsafe { track.preferredTransform() }, size.width.abs(), size.height.abs(), turns);
    unsafe {
        video_in.setTransform(transform);
        video_in.setExpectsMediaDataInRealTime(false);
    }
    let writer = unsafe {
        AVAssetWriter::initWithURL_fileType_error(
            AVAssetWriter::alloc(),
            &file_url(output),
            AVFileTypeQuickTimeMovie.expect("movie file type"),
        )
    }
    .map_err(|error| ns_error(&error))?;
    if !unsafe { reader.canAddOutput(&video_out) } || !unsafe { writer.canAddInput(&video_in) } {
        return Err(TranscodeError::Failed("cannot copy this video".to_string()));
    }
    unsafe {
        reader.addOutput(&video_out);
        writer.addInput(&video_in);
    }
    let audio = audio_setup(&asset, Audio::Copy)
        .filter(|(audio_out, audio_in)| unsafe { reader.canAddOutput(audio_out) && writer.canAddInput(audio_in) });
    if let Some((audio_out, audio_in)) = &audio {
        unsafe {
            audio_in.setExpectsMediaDataInRealTime(false);
            reader.addOutput(audio_out);
            writer.addInput(audio_in);
        }
    }
    if !unsafe { reader.startReading() } {
        return Err(reader_error(&reader));
    }
    if !unsafe { writer.startWriting() } {
        unsafe { reader.cancelReading() };
        return Err(writer_error(&writer));
    }
    unsafe { writer.startSessionAtSourceTime(CMTime::new(0, CM_TIMESCALE)) };
    let cancel = Arc::new(AtomicBool::new(false));
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let mut pending = 0usize;
    let mut queues = Vec::new();
    for (output_track, input_track) in std::iter::once((&video_out, &video_in))
        .chain(audio.as_ref().map(|(audio_out, audio_in)| (audio_out, audio_in)))
    {
        let queue = DispatchQueue::new("livewall.reorient", None);
        let block = pump_audio(output_track, input_track, &cancel, done_tx.clone());
        unsafe { input_track.requestMediaDataWhenReadyOnQueue_usingBlock(&queue, &block) };
        queues.push(queue);
        pending += 1;
    }
    drop(done_tx);
    await_tracks(&reader, &writer, &cancel, &done_rx, pending);
    let failure = copy_failure(&reader, &writer)
        .or_else(|| if finish_writing(&writer) { None } else { Some(writer_error(&writer)) });
    if let Some(error) = failure {
        unsafe { writer.cancelWriting() };
        let _ = std::fs::remove_file(output);
        return Err(error);
    }
    return Ok(());
}

// A writer that failed, for example on a full disk, does not ask for more samples, and its tracks never end.
fn await_tracks(
    reader: &AVAssetReader,
    writer: &AVAssetWriter,
    cancel: &AtomicBool,
    done: &mpsc::Receiver<()>,
    mut pending: usize,
) {
    let mut deadline: Option<Instant> = None;
    while pending > 0 {
        match done.recv_timeout(POLL) {
            Ok(()) => pending -= 1,
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                if deadline.is_some_and(|at| Instant::now() >= at) {
                    return;
                }
                if deadline.is_none() && (cancel.load(Ordering::SeqCst) || copy_failure(reader, writer).is_some()) {
                    unsafe { reader.cancelReading() };
                    deadline = Some(Instant::now() + GRACE);
                }
            }
        }
    }
}

fn copy_failure(reader: &AVAssetReader, writer: &AVAssetWriter) -> Option<TranscodeError> {
    if unsafe { writer.status() } == AVAssetWriterStatus::Failed {
        return Some(writer_error(writer));
    }
    if matches!(unsafe { reader.status() }, AVAssetReaderStatus::Failed | AVAssetReaderStatus::Cancelled) {
        return Some(reader_error(reader));
    }
    return None;
}

fn with_fallback(
    hevc: bool,
    mut encode: impl FnMut(Codec) -> Result<(), TranscodeError>,
) -> Result<(), TranscodeError> {
    if hevc {
        match encode(Codec::Hevc) {
            Ok(()) => return Ok(()),
            Err(error @ (TranscodeError::Cancelled | TranscodeError::NoVideo)) => return Err(error),
            Err(error) => tracing::warn!(%error, "HEVC encode failed; retrying with H.264"),
        }
    }
    return encode(Codec::H264);
}

fn encode_video(
    plan: &VideoPlan,
    codec: Codec,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
) -> Result<(), TranscodeError> {
    let chain: &[Audio] = match plan.audio {
        Audio::Copy => &[Audio::Copy, Audio::Encode, Audio::Drop],
        Audio::Encode => &[Audio::Encode, Audio::Drop],
        Audio::Drop => &[Audio::Drop],
    };
    let mut last = TranscodeError::Failed("cannot encode this video".to_string());
    for audio in chain {
        match encode_once(plan, codec, *audio, progress, cancel) {
            Ok(()) => return Ok(()),
            Err(error @ (TranscodeError::Cancelled | TranscodeError::NoVideo)) => return Err(error),
            Err(error) => {
                tracing::warn!(%error, ?audio, "encode attempt failed");
                last = error;
            }
        }
    }
    let _ = std::fs::remove_file(&plan.output);
    return Err(last);
}

fn encode_once(
    plan: &VideoPlan,
    codec: Codec,
    audio: Audio,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
) -> Result<(), TranscodeError> {
    let _ = std::fs::remove_file(&plan.output);
    let pipeline = Pipeline::open(plan, codec, audio)?;
    pipeline.start()?;
    pipeline.pump(plan, progress, cancel);
    return pipeline.close(plan, progress, cancel);
}

struct Pipeline {
    reader: Retained<AVAssetReader>,
    writer: Retained<AVAssetWriter>,
    video_out: Retained<AVAssetReaderTrackOutput>,
    video_in: Retained<AVAssetWriterInput>,
    audio: Option<(Retained<AVAssetReaderTrackOutput>, Retained<AVAssetWriterInput>)>,
    begins: f64,
}

impl Pipeline {
    fn open(plan: &VideoPlan, codec: Codec, audio: Audio) -> Result<Self, TranscodeError> {
        let asset = asset(&plan.input);
        let track = load_track(&asset, unsafe { AVMediaTypeVideo }.expect("video media type"))
            .ok()
            .flatten()
            .ok_or(TranscodeError::NoVideo)?;
        let reader = unsafe { AVAssetReader::initWithAsset_error(AVAssetReader::alloc(), &asset) }
            .map_err(|error| ns_error(&error))?;
        let video_out = unsafe {
            AVAssetReaderTrackOutput::initWithTrack_outputSettings(
                AVAssetReaderTrackOutput::alloc(),
                &track,
                Some(&reader_video_settings(plan, codec)),
            )
        };
        unsafe { video_out.setAlwaysCopiesSampleData(false) };
        if !unsafe { reader.canAddOutput(&video_out) } {
            return Err(TranscodeError::Failed("cannot read this video".to_string()));
        }
        unsafe { reader.addOutput(&video_out) };

        let writer = new_writer(&plan.output)?;
        let transform = unsafe { track.preferredTransform() };
        let (width, height) = stored_dims(plan.width, plan.height, transform);
        let colors = Colors::of(format_description(&track).as_deref());
        let video_in = video_input(plan, codec, (width, height), colors, &hdr_metadata(&track));
        unsafe { video_in.setTransform(orient::fit(transform, f64::from(width), f64::from(height))) };
        if !unsafe { writer.canAddInput(&video_in) } {
            return Err(TranscodeError::Failed("the video encoder is not available".to_string()));
        }
        unsafe { writer.addInput(&video_in) };

        let audio = if audio == Audio::Drop { None } else { audio_setup(&asset, audio) };
        if let Some((audio_out, audio_in)) = &audio {
            if !unsafe { writer.canAddInput(audio_in) } || !unsafe { reader.canAddOutput(audio_out) } {
                return Err(TranscodeError::Failed("cannot copy the sound of this video".to_string()));
            }
            unsafe {
                audio_in.setExpectsMediaDataInRealTime(false);
                writer.addInput(audio_in);
                reader.addOutput(audio_out);
            }
        }
        let begins = first_picture(&track).map_or(f64::NEG_INFINITY, |first| first - 1.5 * TICK);
        return Ok(Self { reader, writer, video_out, video_in, audio, begins });
    }

    fn start(&self) -> Result<(), TranscodeError> {
        if !unsafe { self.reader.startReading() } {
            return Err(reader_error(&self.reader));
        }
        if !unsafe { self.writer.startWriting() } {
            unsafe { self.reader.cancelReading() };
            return Err(writer_error(&self.writer));
        }
        unsafe { self.writer.startSessionAtSourceTime(CMTime::new(0, CM_TIMESCALE)) };
        return Ok(());
    }

    fn pump(&self, plan: &VideoPlan, progress: &Progress, cancel: &Arc<AtomicBool>) {
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let video_queue = DispatchQueue::new("livewall.optimize.video", None);
        let video_block = pump_video(plan, self, progress, cancel, done_tx.clone());
        unsafe { self.video_in.requestMediaDataWhenReadyOnQueue_usingBlock(&video_queue, &video_block) };
        let mut pending = 1usize;
        if let Some((audio_out, audio_in)) = &self.audio {
            let audio_queue = DispatchQueue::new("livewall.optimize.audio", None);
            let audio_block = pump_audio(audio_out, audio_in, cancel, done_tx.clone());
            unsafe { audio_in.requestMediaDataWhenReadyOnQueue_usingBlock(&audio_queue, &audio_block) };
            pending += 1;
        }
        drop(done_tx);
        await_tracks(&self.reader, &self.writer, cancel, &done_rx, pending);
    }

    fn close(&self, plan: &VideoPlan, progress: &Progress, cancel: &AtomicBool) -> Result<(), TranscodeError> {
        let failure = if cancel.load(Ordering::SeqCst) {
            Some(TranscodeError::Cancelled)
        } else {
            copy_failure(&self.reader, &self.writer)
        };
        if let Some(error) = failure {
            unsafe { self.writer.cancelWriting() };
            let _ = std::fs::remove_file(&plan.output);
            return Err(error);
        }
        if plan.duration > 0.0 {
            unsafe { self.writer.endSessionAtSourceTime(CMTime::with_seconds(plan.duration, CM_TIMESCALE)) };
        }
        if !finish_writing(&self.writer) {
            return Err(writer_error(&self.writer));
        }
        progress(1.0);
        return Ok(());
    }
}

/// Lets only as many frames pass as the limit allows. The rate of a file says nothing here: it is an
/// average, and a recording of a screen has lively seconds with far more frames than that.
struct Pace {
    step: f64,
    next: Cell<f64>,
}

impl Pace {
    const SLACK: f64 = 0.002;

    fn new(limit: u32) -> Self {
        let step = if limit == 0 { 0.0 } else { 1.0 / f64::from(limit) - Self::SLACK };
        return Self { step: step.max(Self::SLACK), next: Cell::new(f64::NEG_INFINITY) };
    }

    fn keeps(&self, time: f64) -> bool {
        if time + 0.0001 < self.next.get() {
            return false;
        }
        self.next.set(time + self.step);
        return true;
    }
}

fn pump_video(
    plan: &VideoPlan,
    pipeline: &Pipeline,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
    done: mpsc::Sender<()>,
) -> RcBlock<dyn Fn()> {
    let reader = pipeline.reader.clone();
    let output = pipeline.video_out.clone();
    let input = pipeline.video_in.clone();
    let progress = Arc::clone(progress);
    let cancel = Arc::clone(cancel);
    let (begins, duration) = (pipeline.begins, plan.duration);
    let pace = Pace::new(plan.fps_limit);
    let pass = move || {
        while unsafe { input.isReadyForMoreMediaData() } {
            if cancel.load(Ordering::SeqCst) {
                unsafe { reader.cancelReading() };
                finish(&input, &done);
                return;
            }
            let Some(sample) = (unsafe { output.copyNextSampleBuffer() }) else {
                finish(&input, &done);
                return;
            };
            let time = unsafe { sample.presentation_time_stamp().seconds() };
            // Where a cut video has only its sound, the reader makes up black pictures.
            if time < begins || !pace.keeps(time) {
                continue;
            }
            if !unsafe { input.appendSampleBuffer(&sample) } {
                unsafe { reader.cancelReading() };
                finish(&input, &done);
                return;
            }
            if duration > 0.0 {
                progress((time / duration).clamp(0.0, 1.0));
            }
        }
    };
    return RcBlock::new(move || autoreleasepool(|_| pass()));
}

fn pump_audio(
    output: &Retained<AVAssetReaderTrackOutput>,
    input: &Retained<AVAssetWriterInput>,
    cancel: &Arc<AtomicBool>,
    done: mpsc::Sender<()>,
) -> RcBlock<dyn Fn()> {
    let output = output.clone();
    let input = input.clone();
    let cancel = Arc::clone(cancel);
    let pass = move || {
        while unsafe { input.isReadyForMoreMediaData() } {
            if cancel.load(Ordering::SeqCst) {
                finish(&input, &done);
                return;
            }
            let Some(sample) = (unsafe { output.copyNextSampleBuffer() }) else {
                finish(&input, &done);
                return;
            };
            if !unsafe { input.appendSampleBuffer(&sample) } {
                finish(&input, &done);
                return;
            }
        }
    };
    return RcBlock::new(move || autoreleasepool(|_| pass()));
}

fn finish(input: &AVAssetWriterInput, done: &mpsc::Sender<()>) {
    unsafe { input.markAsFinished() };
    let _ = done.send(());
}

fn stored_dims(width: u32, height: u32, transform: CGAffineTransform) -> (u32, u32) {
    if transform.b.abs() > 0.5 || transform.c.abs() > 0.5 {
        return (height, width);
    }
    return (width, height);
}

fn new_writer(output: &Path) -> Result<Retained<AVAssetWriter>, TranscodeError> {
    let writer = unsafe {
        AVAssetWriter::initWithURL_fileType_error(
            AVAssetWriter::alloc(),
            &file_url(output),
            AVFileTypeMPEG4.expect("mp4 file type"),
        )
    }
    .map_err(|error| ns_error(&error))?;
    unsafe { writer.setShouldOptimizeForNetworkUse(true) };
    return Ok(writer);
}

fn video_input(
    plan: &VideoPlan,
    codec: Codec,
    size: (u32, u32),
    colors: Colors,
    extra: &Extra,
) -> Retained<AVAssetWriterInput> {
    let input = unsafe {
        AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
            AVMediaTypeVideo.expect("video media type"),
            Some(&writer_video_settings(plan, codec, size, colors, extra)),
        )
    };
    unsafe { input.setExpectsMediaDataInRealTime(false) };
    return input;
}

fn reader_video_settings(plan: &VideoPlan, codec: Codec) -> Retained<NSDictionary<NSString, AnyObject>> {
    let format = if codec == Codec::Hevc && plan.ten_bit {
        kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
    } else {
        kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
    };
    let key = NSString::from_str("PixelFormatType");
    let value = NSNumber::numberWithUnsignedInt(format);
    let keys: [&NSString; 1] = [&key];
    let values: [&AnyObject; 1] = [&value];
    return NSDictionary::from_slices(&keys, &values);
}

fn hdr_metadata(track: &AVAssetTrack) -> Extra {
    let Some(description) = format_description(track) else {
        return Vec::new();
    };
    let pairs = unsafe {
        [
            (
                kCMFormatDescriptionExtension_MasteringDisplayColorVolume,
                kVTCompressionPropertyKey_MasteringDisplayColorVolume,
            ),
            (kCMFormatDescriptionExtension_ContentLightLevelInfo, kVTCompressionPropertyKey_ContentLightLevelInfo),
        ]
    };
    return pairs
        .into_iter()
        .filter_map(|(source, target)| unsafe { description.extension(source) }.map(|value| (target, value)))
        .collect();
}

fn compression_settings(plan: &VideoPlan, codec: Codec, extra: &Extra) -> Retained<NSDictionary<NSString, AnyObject>> {
    let bit_rate = NSNumber::numberWithUnsignedLongLong(plan.bitrate);
    let frame_rate = NSNumber::numberWithInteger(fps_integer(plan.fps));
    let key_interval = NSNumber::numberWithInteger(fps_integer(plan.fps) * 2);
    let mut keys: Vec<&NSString> = vec![
        unsafe { objc2_av_foundation::AVVideoAverageBitRateKey }.expect("bitrate key"),
        unsafe { objc2_av_foundation::AVVideoExpectedSourceFrameRateKey }.expect("frame rate key"),
        unsafe { objc2_av_foundation::AVVideoMaxKeyFrameIntervalKey }.expect("key frame key"),
    ];
    let mut values: Vec<&AnyObject> = vec![&bit_rate, &frame_rate, &key_interval];
    let profile = NSString::from_str(&unsafe { kVTProfileLevel_HEVC_Main10_AutoLevel }.to_string());
    if codec == Codec::Hevc && plan.ten_bit {
        keys.push(unsafe { objc2_av_foundation::AVVideoProfileLevelKey }.expect("profile key"));
        values.push(&profile);
    }
    if codec == Codec::Hevc && plan.hdr {
        for (key, value) in extra {
            keys.push(ns_string(key));
            values.push(object(&**value));
        }
    }
    return NSDictionary::from_slices(&keys, &values);
}

fn writer_video_settings(
    plan: &VideoPlan,
    codec: Codec,
    (width, height): (u32, u32),
    colors: Colors,
    extra: &Extra,
) -> Retained<NSDictionary<NSString, AnyObject>> {
    let width = NSNumber::numberWithUnsignedInt(width);
    let height = NSNumber::numberWithUnsignedInt(height);
    let codec_type = if codec == Codec::Hevc {
        unsafe { objc2_av_foundation::AVVideoCodecTypeHEVC }.expect("hevc codec")
    } else {
        unsafe { objc2_av_foundation::AVVideoCodecTypeH264 }.expect("h264 codec")
    };
    let scaling = unsafe { objc2_av_foundation::AVVideoScalingModeResizeAspectFill }.expect("scaling mode");
    let colors = color_properties(colors);
    let compression = compression_settings(plan, codec, extra);
    let keys: [&NSString; 6] = [
        unsafe { objc2_av_foundation::AVVideoCodecKey }.expect("codec key"),
        unsafe { objc2_av_foundation::AVVideoWidthKey }.expect("width key"),
        unsafe { objc2_av_foundation::AVVideoHeightKey }.expect("height key"),
        unsafe { objc2_av_foundation::AVVideoScalingModeKey }.expect("scaling key"),
        unsafe { objc2_av_foundation::AVVideoColorPropertiesKey }.expect("color key"),
        unsafe { objc2_av_foundation::AVVideoCompressionPropertiesKey }.expect("compression key"),
    ];
    let values: [&AnyObject; 6] = [codec_type, &width, &height, scaling, &colors, &compression];
    return NSDictionary::from_slices(&keys, &values);
}

fn color_properties(colors: Colors) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: [&NSString; 3] = [
        unsafe { objc2_av_foundation::AVVideoColorPrimariesKey }.expect("primaries key"),
        unsafe { objc2_av_foundation::AVVideoTransferFunctionKey }.expect("transfer key"),
        unsafe { objc2_av_foundation::AVVideoYCbCrMatrixKey }.expect("matrix key"),
    ];
    let [primaries, transfer, matrix] = [colors.primaries, colors.transfer, colors.matrix].map(NSString::from_str);
    let values: [&AnyObject; 3] = [&primaries, &transfer, &matrix];
    return NSDictionary::from_slices(&keys, &values);
}

fn audio_setup(
    asset: &AVURLAsset,
    audio: Audio,
) -> Option<(Retained<AVAssetReaderTrackOutput>, Retained<AVAssetWriterInput>)> {
    let media = unsafe { AVMediaTypeAudio }?;
    let track = load_track(asset, media).ok().flatten()?;
    return match audio {
        Audio::Copy => {
            let hint = format_description(&track);
            let output = unsafe {
                AVAssetReaderTrackOutput::initWithTrack_outputSettings(AVAssetReaderTrackOutput::alloc(), &track, None)
            };
            let input = unsafe {
                AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(
                    media,
                    None,
                    hint.as_deref(),
                )
            };
            Some((output, input))
        }
        Audio::Encode => {
            let output = unsafe {
                AVAssetReaderTrackOutput::initWithTrack_outputSettings(
                    AVAssetReaderTrackOutput::alloc(),
                    &track,
                    Some(&pcm_reader_settings()),
                )
            };
            let input = unsafe {
                AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(media, Some(&aac_writer_settings()))
            };
            Some((output, input))
        }
        Audio::Drop => None,
    };
}

fn pcm_reader_settings() -> Retained<NSDictionary<NSString, AnyObject>> {
    let format = NSNumber::numberWithUnsignedInt(LINEAR_PCM);
    let depth = NSNumber::numberWithUnsignedInt(16);
    let float = NSNumber::numberWithBool(false);
    let big_endian = NSNumber::numberWithBool(false);
    let non_interleaved = NSNumber::numberWithBool(false);
    let rate = NSNumber::numberWithUnsignedInt(AAC_SAMPLE_RATE);
    let channels = NSNumber::numberWithUnsignedInt(AAC_CHANNELS);
    let keys: [&NSString; 7] = [
        &NSString::from_str("AVFormatIDKey"),
        &NSString::from_str("AVLinearPCMBitDepthKey"),
        &NSString::from_str("AVLinearPCMIsFloatKey"),
        &NSString::from_str("AVLinearPCMIsBigEndianKey"),
        &NSString::from_str("AVLinearPCMIsNonInterleaved"),
        &NSString::from_str("AVSampleRateKey"),
        &NSString::from_str("AVNumberOfChannelsKey"),
    ];
    let values: [&AnyObject; 7] = [&format, &depth, &float, &big_endian, &non_interleaved, &rate, &channels];
    return NSDictionary::from_slices(&keys, &values);
}

fn aac_writer_settings() -> Retained<NSDictionary<NSString, AnyObject>> {
    let format = NSNumber::numberWithUnsignedInt(AAC);
    let rate = NSNumber::numberWithUnsignedInt(AAC_SAMPLE_RATE);
    let channels = NSNumber::numberWithUnsignedInt(AAC_CHANNELS);
    let bit_rate = NSNumber::numberWithUnsignedInt(AAC_BITRATE);
    let keys: [&NSString; 4] = [
        &NSString::from_str("AVFormatIDKey"),
        &NSString::from_str("AVSampleRateKey"),
        &NSString::from_str("AVNumberOfChannelsKey"),
        &NSString::from_str("AVEncoderBitRateKey"),
    ];
    let values: [&AnyObject; 4] = [&format, &rate, &channels, &bit_rate];
    return NSDictionary::from_slices(&keys, &values);
}

fn ns_error(error: &NSError) -> TranscodeError {
    return TranscodeError::Failed(error.localizedDescription().to_string());
}

fn reader_error(reader: &AVAssetReader) -> TranscodeError {
    return unsafe { reader.error() }
        .map_or_else(|| TranscodeError::Failed("cannot read this video".to_string()), |error| ns_error(&error));
}

fn writer_error(writer: &AVAssetWriter) -> TranscodeError {
    return unsafe { writer.error() }.map_or_else(
        || TranscodeError::Failed("cannot write the optimized video".to_string()),
        |error| ns_error(&error),
    );
}

fn finish_writing(writer: &AVAssetWriter) -> bool {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(move || {
        let _ = sender.send(());
    });
    unsafe { writer.finishWritingWithCompletionHandler(&handler) };
    let _ = receiver.recv();
    return unsafe { writer.status() } == AVAssetWriterStatus::Completed;
}

struct Gif {
    source: CFRetained<CGImageSource>,
    delays: Vec<f64>,
    plan: VideoPlan,
}

impl Gif {
    #[allow(clippy::cast_precision_loss)]
    fn open(plan: &GifPlan) -> Result<Self, TranscodeError> {
        let source = open_image(&plan.input)?;
        let count = unsafe { source.count() };
        if count == 0 {
            return Err(TranscodeError::Failed("the GIF has no frames".to_string()));
        }
        let (source_width, source_height) = image_size(&source);
        if source_width == 0 || source_height == 0 {
            return Err(TranscodeError::Failed("cannot open the GIF".to_string()));
        }
        let (width, height) = scale_dims(source_width, source_height, plan.max_pixels)
            .unwrap_or_else(|| (even(f64::from(source_width)), even(f64::from(source_height))));
        let delays = frame_delays(&source);
        let duration: f64 = delays.iter().sum();
        let fps = if duration > 0.0 { (count as f64 / duration).clamp(1.0, 50.0) } else { 10.0 };
        let plan = VideoPlan {
            input: plan.input.clone(),
            output: plan.output.clone(),
            width,
            height,
            fps,
            fps_limit: 0,
            bitrate: bitrate(width, height, fps, false, None),
            hevc: true,
            ten_bit: false,
            hdr: false,
            audio: Audio::Drop,
            duration,
        };
        return Ok(Self { source, delays, plan });
    }

    fn write(
        &self,
        writer: &AVAssetWriter,
        input: &AVAssetWriterInput,
        adaptor: &AVAssetWriterInputPixelBufferAdaptor,
        progress: &Progress,
        cancel: &AtomicBool,
    ) -> Result<(), TranscodeError> {
        let Some(pool) = (unsafe { adaptor.pixelBufferPool() }) else {
            return Err(TranscodeError::Failed(UNDRAWN.to_string()));
        };
        let (width, height) = (self.plan.width, self.plan.height);
        let mut elapsed = 0.0f64;
        for (index, delay) in self.delays.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(TranscodeError::Cancelled);
            }
            autoreleasepool(|_| {
                let image = thumbnail(&self.source, index, width.max(height))?;
                let buffer = pooled_buffer(&pool)?;
                draw(&buffer, &image)?;
                wait_ready(writer, input, cancel)?;
                let time = unsafe { CMTime::with_seconds(elapsed, CM_TIMESCALE) };
                if !unsafe { adaptor.appendPixelBuffer_withPresentationTime(&buffer, time) } {
                    return Err(writer_error(writer));
                }
                return Ok(());
            })?;
            elapsed += delay;
            if self.plan.duration > 0.0 {
                progress((elapsed / self.plan.duration).clamp(0.0, 1.0));
            }
        }
        return Ok(());
    }
}

fn encode_gif(
    plan: &GifPlan,
    codec: Codec,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
) -> Result<(), TranscodeError> {
    let _ = std::fs::remove_file(&plan.output);
    let gif = Gif::open(plan)?;
    let writer = new_writer(&plan.output)?;
    let input = video_input(&gif.plan, codec, (gif.plan.width, gif.plan.height), Colors::SCREEN, &Vec::new());
    if !unsafe { writer.canAddInput(&input) } {
        return Err(TranscodeError::Failed("the video encoder is not available".to_string()));
    }
    unsafe { writer.addInput(&input) };
    let adaptor = unsafe {
        AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
            &input,
            Some(&pixel_buffer_attributes(gif.plan.width, gif.plan.height)),
        )
    };
    if !unsafe { writer.startWriting() } {
        return Err(writer_error(&writer));
    }
    unsafe { writer.startSessionAtSourceTime(CMTime::new(0, CM_TIMESCALE)) };
    if let Err(error) = gif.write(&writer, &input, &adaptor, progress, cancel) {
        unsafe { writer.cancelWriting() };
        let _ = std::fs::remove_file(&plan.output);
        return Err(error);
    }
    unsafe { input.markAsFinished() };
    if gif.plan.duration > 0.0 {
        unsafe { writer.endSessionAtSourceTime(CMTime::with_seconds(gif.plan.duration, CM_TIMESCALE)) };
    }
    if !finish_writing(&writer) {
        return Err(writer_error(&writer));
    }
    progress(1.0);
    return Ok(());
}

fn wait_ready(writer: &AVAssetWriter, input: &AVAssetWriterInput, cancel: &AtomicBool) -> Result<(), TranscodeError> {
    while !unsafe { input.isReadyForMoreMediaData() } {
        if cancel.load(Ordering::SeqCst) {
            return Err(TranscodeError::Cancelled);
        }
        if unsafe { writer.status() } == AVAssetWriterStatus::Failed {
            return Err(writer_error(writer));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    return Ok(());
}

fn open_image(path: &Path) -> Result<CFRetained<CGImageSource>, TranscodeError> {
    return cf_file_url(path)
        .and_then(|url| unsafe { CGImageSource::with_url(&url, None) })
        .ok_or_else(|| TranscodeError::Failed("cannot open the GIF".to_string()));
}

fn thumbnail(source: &CGImageSource, index: usize, max_pixel: u32) -> Result<CFRetained<CGImage>, TranscodeError> {
    let options = thumbnail_options(max_pixel as usize);
    let options: &CFDictionary = unsafe { options.cast_unchecked() };
    return unsafe { source.thumbnail_at_index(index, Some(options)) }
        .ok_or_else(|| TranscodeError::Failed("cannot decode a GIF frame".to_string()));
}

fn pixel_buffer_attributes(width: u32, height: u32) -> Retained<NSDictionary<NSString, AnyObject>> {
    let format = NSNumber::numberWithUnsignedInt(kCVPixelFormatType_32BGRA);
    let width = NSNumber::numberWithUnsignedInt(width);
    let height = NSNumber::numberWithUnsignedInt(height);
    let keys: [&NSString; 3] =
        [&NSString::from_str("PixelFormatType"), &NSString::from_str("Width"), &NSString::from_str("Height")];
    let values: [&AnyObject; 3] = [&format, &width, &height];
    return NSDictionary::from_slices(&keys, &values);
}

fn pooled_buffer(pool: &CVPixelBufferPool) -> Result<CFRetained<CVPixelBuffer>, TranscodeError> {
    let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
    let status = unsafe { CVPixelBufferPool::create_pixel_buffer(None, pool, NonNull::from(&mut out)) };
    let Some(buffer) = NonNull::new(out).filter(|_| status == 0) else {
        return Err(TranscodeError::Failed(UNDRAWN.to_string()));
    };
    return Ok(unsafe { CFRetained::from_raw(buffer) });
}

#[allow(clippy::cast_precision_loss)]
fn draw(buffer: &CVPixelBuffer, image: &CGImage) -> Result<(), TranscodeError> {
    unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::empty()) };
    let result = (|| {
        let width = CVPixelBufferGetWidth(buffer);
        let height = CVPixelBufferGetHeight(buffer);
        let bytes = CVPixelBufferGetBytesPerRow(buffer);
        let base = CVPixelBufferGetBaseAddress(buffer);
        let Some(space) = objc2_core_graphics::CGColorSpace::new_device_rgb() else {
            return Err(TranscodeError::Failed(UNDRAWN.to_string()));
        };
        let info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::PremultipliedFirst.0;
        let Some(context) = (unsafe { CGBitmapContextCreate(base, width, height, 8, bytes, Some(&space), info) })
        else {
            return Err(TranscodeError::Failed(UNDRAWN.to_string()));
        };
        let rect = CGRect::new(CGPoint::ZERO, CGSize::new(width as f64, height as f64));
        CGContext::set_rgb_fill_color(Some(&context), 0.0, 0.0, 0.0, 1.0);
        CGContext::fill_rect(Some(&context), rect);
        CGContext::draw_image(Some(&context), rect, Some(image));
        return Ok(());
    })();
    unsafe { CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::empty()) };
    return result;
}

#[allow(clippy::cast_possible_truncation)]
fn fps_integer(fps: f64) -> isize {
    if !fps.is_finite() || fps < 1.0 {
        return 30;
    }
    return fps.round().min(240.0) as isize;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::orient::tests::clip;
    use crate::media::plan::{Source, Target, build_args, video_plan};
    use crate::media::probe;
    use crate::model::ItemKind;
    use std::path::PathBuf;
    use std::process::Command;

    fn fixtures() -> PathBuf {
        return Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures");
    }

    fn scratch() -> PathBuf {
        return std::env::temp_dir().join("livewall-apple-smoke");
    }

    fn probe_output(path: &Path) -> (String, u32, u32, f64, f64, u64) {
        let text = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=codec_name,width,height,r_frame_rate",
                "-show_entries",
                "format=duration,size",
                "-of",
                "default=nw=1",
            ])
            .arg(path)
            .output()
            .expect("ffprobe");
        let text = String::from_utf8_lossy(&text.stdout).into_owned();
        let field = |name: &str| -> String {
            return text
                .lines()
                .find_map(|line| line.strip_prefix(name).and_then(|value| value.strip_prefix('=')))
                .unwrap_or_default()
                .to_string();
        };
        let rate = field("r_frame_rate");
        let (num, den) = rate.split_once('/').unwrap_or(("0", "1"));
        let fps = num.parse::<f64>().unwrap_or(0.0) / den.parse::<f64>().unwrap_or(1.0);
        return (
            field("codec_name"),
            field("width").parse().unwrap_or(0),
            field("height").parse().unwrap_or(0),
            fps,
            field("duration").parse().unwrap_or(0.0),
            field("size").parse().unwrap_or(0),
        );
    }

    fn audio_codec(path: &Path) -> String {
        let text = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=codec_name",
                "-of",
                "default=nw=1",
            ])
            .arg(path)
            .output()
            .expect("ffprobe");
        return String::from_utf8_lossy(&text.stdout).trim().trim_start_matches("codec_name=").to_string();
    }

    fn pix_fmt(path: &Path) -> String {
        let text = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=pix_fmt", "-of", "default=nw=1"])
            .arg(path)
            .output()
            .expect("ffprobe");
        return String::from_utf8_lossy(&text.stdout).trim().to_string();
    }

    fn transcode_video(input: &Path, output: &Path, max_pixels: u32, fps_limit: u32) {
        let probe = probe::inspect(input, ItemKind::Video);
        let source = Source::from(&probe);
        let target = Target { fps_limit, max_pixels, hevc: true };
        let plan = video_plan(input, output, Some(&probe), &source, &target, probe.duration);
        let progress: Arc<dyn Fn(f64) + Send + Sync> = Arc::new(|_| {});
        let cancel = Arc::new(AtomicBool::new(false));
        run(&Task::Video(plan), &progress, &cancel).expect("transcode");
    }

    fn kept(limit: u32, times: &[f64]) -> Vec<f64> {
        let pace = Pace::new(limit);
        return times.iter().copied().filter(|time| pace.keeps(*time)).collect();
    }

    #[test]
    fn only_the_limit_takes_frames_away() {
        let steady =
            |rate: u32, count: u32| (0..count).map(|index| f64::from(index) / f64::from(rate)).collect::<Vec<_>>();
        assert_eq!(kept(30, &steady(60, 60)).len(), 30);
        assert_eq!(kept(30, &steady(30, 30)).len(), 30);
        assert_eq!(kept(24, &steady(60, 120)).len(), 40);
        assert_eq!(kept(0, &steady(240, 240)).len(), 240);
        // Ten frames a second on average, but thirty while something moves.
        let lively = [0.0, 0.0333, 0.0667, 0.1, 0.1333, 1.0, 1.0333, 1.0667, 2.0];
        assert_eq!(kept(30, &lively), lively);
        assert_eq!(kept(60, &lively), lively);
        assert_eq!(kept(0, &[0.0, 0.0, 0.5, 0.4, 0.6]), [0.0, 0.5, 0.6]);
    }

    fn colors_of(path: &Path) -> Colors {
        let track = load_track(&asset(path), unsafe { AVMediaTypeVideo }.expect("media type")).expect("tracks");
        return Colors::of(format_description(&track.expect("video")).as_deref());
    }

    #[test]
    fn a_converted_video_names_the_colors_of_its_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (source, new) = (clip(dir.path()), dir.path().join("new.mp4"));
        // From here on the addresses have a mark.
        crate::media::av::open_anew();
        assert_eq!(colors_of(&source), Colors::SCREEN, "a GIF looks the same as a video");
        // The numbers a file has for its primaries, gamma and matrix: a phone, two kinds of television, and HDR.
        for (numbers, primaries, transfer, matrix) in [
            ([12, 1, 1], "P3_D65", HD, HD),
            ([6, 6, 6], "SMPTE_C", HD, SD),
            ([5, 6, 5], "EBU_3213", HD, SD),
            ([9, 16, 9], "ITU_R_2020", "SMPTE_ST_2084_PQ", "ITU_R_2020"),
            ([9, 18, 9], "ITU_R_2020", "ITU_R_2100_HLG", "ITU_R_2020"),
        ] {
            let mut bytes = std::fs::read(&source).expect("read");
            let at = bytes.windows(4).position(|part| part == b"nclx").expect("names of colors") + 4;
            bytes[at..at + 6].copy_from_slice(&numbers.map(|number| [0, number]).concat());
            std::fs::write(&source, bytes).expect("write");
            let colors = Colors { primaries, transfer, matrix };
            assert_eq!(colors_of(&source), colors);
            transcode_video(&source, &new, 2560, 30);
            assert_eq!(colors_of(&new), colors);
        }
    }

    #[test]
    fn a_converted_cut_video_gets_no_black_pictures() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (source, new) = (dir.path().join("cut.mp4"), dir.path().join("new.mp4"));
        // Two seconds of sound, and pictures from 0.5 to 1.5 s.
        std::fs::write(&source, include_bytes!("cut.mp4")).expect("write");
        transcode_video(&source, &new, 2560, 30);
        let track = load_track(&asset(&new), unsafe { AVMediaTypeVideo }.expect("media type")).expect("tracks");
        let track = track.expect("video");
        let (begins, end) = (first_picture(&track).expect("only sound"), unsafe { track.timeRange().end().seconds() });
        assert!((begins - 0.5).abs() < 0.01 && (end - 1.5).abs() < 0.01, "pictures from {begins} to {end}");
    }

    #[test]
    fn colors_a_file_leaves_out_are_those_macos_takes() {
        assert_eq!(Colors::named(None, None, None), Colors { primaries: HD, transfer: HD, matrix: HD });
        assert_eq!(Colors::named(None, None, Some(SD)), Colors { primaries: "SMPTE_C", transfer: HD, matrix: SD });
        let european = Colors { primaries: HD, transfer: HD, matrix: SD };
        assert_eq!(Colors::named(None, Some("UseGamma"), Some("YCbCrMatrix#5")), european);
    }

    #[test]
    #[ignore = "requires local target/fixtures and writes to a scratch dir"]
    #[allow(clippy::too_many_lines)]
    fn smoke_apple_transcodes() {
        let dir = scratch();
        std::fs::create_dir_all(&dir).expect("scratch");
        let fixtures = fixtures();
        if !fixtures.join("clip-4k-hevc-60.mp4").exists() {
            eprintln!("skipping smoke test: fixtures not found at {}", fixtures.display());
            return;
        }
        let only = std::env::var("SMOKE_CASE").unwrap_or_default();

        if only.is_empty() || only == "fourk" {
            let four_k = dir.join("fourk.mp4");
            transcode_video(&fixtures.join("clip-4k-hevc-60.mp4"), &four_k, 2560, 30);
            let (codec, width, height, fps, _, size) = probe_output(&four_k);
            assert_eq!(codec, "hevc");
            assert_eq!((width, height), (2560, 1440));
            assert!(fps <= 30.0, "fps {fps}");
            assert!(size > 0);
            assert!(probe::inspect(&four_k, ItemKind::Video).decodable);
        }

        if only.is_empty() || only == "hevc" {
            let hevc = dir.join("hevc.mp4");
            transcode_video(&fixtures.join("clip-hevc-1080p30.mp4"), &hevc, 2560, 30);
            let (codec, width, height, fps, duration, _) = probe_output(&hevc);
            assert_eq!(codec, "hevc");
            assert_eq!((width, height), (1920, 1080));
            assert!(fps <= 30.0, "fps {fps}");
            assert!((duration - 3.0).abs() < 0.5, "duration {duration}");
            assert!(probe::inspect(&hevc, ItemKind::Video).decodable);
        }

        if only.is_empty() || only == "sixty" {
            let sixty = dir.join("sixty.mp4");
            transcode_video(&fixtures.join("clip-h264-720p60.mp4"), &sixty, 2560, 30);
            let (codec, width, height, fps, _, _) = probe_output(&sixty);
            assert_eq!(codec, "hevc");
            assert_eq!((width, height), (1280, 720));
            assert!(fps <= 30.0, "fps {fps}");
            assert!(probe::inspect(&sixty, ItemKind::Video).decodable);
        }

        if only.is_empty() || only == "tenbit" {
            let input = dir.join("tenbit-src.mp4");
            if input.exists() {
                let out = dir.join("tenbit.mp4");
                transcode_video(&input, &out, 2560, 30);
                let (codec, width, height, _, _, _) = probe_output(&out);
                assert_eq!(codec, "hevc");
                assert_eq!((width, height), (1920, 1080));
                assert!(pix_fmt(&out).contains("10"), "pix_fmt {}", pix_fmt(&out));
                assert!(probe::inspect(&out, ItemKind::Video).decodable);
            }
        }

        if only.is_empty() || only == "audio" {
            let input = dir.join("audio-src.mp4");
            if input.exists() {
                let out = dir.join("audio.mp4");
                transcode_video(&input, &out, 2560, 30);
                let (codec, _, _, _, _, _) = probe_output(&out);
                assert_eq!(codec, "hevc");
                assert_eq!(audio_codec(&out), "aac");
                assert!(probe::inspect(&out, ItemKind::Video).decodable);
            }
        }

        if only.is_empty() || only == "h264" {
            let input = fixtures.join("clip-hevc-1080p30.mp4");
            let out = dir.join("h264.mp4");
            let probe = probe::inspect(&input, ItemKind::Video);
            let source = Source::from(&probe);
            let target = Target { fps_limit: 30, max_pixels: 2560, hevc: false };
            let plan = video_plan(&input, &out, Some(&probe), &source, &target, probe.duration);
            let progress: Arc<dyn Fn(f64) + Send + Sync> = Arc::new(|_| {});
            let cancel = Arc::new(AtomicBool::new(false));
            run(&Task::Video(plan), &progress, &cancel).expect("h264 transcode");
            let (codec, width, height, _, _, _) = probe_output(&out);
            assert_eq!(codec, "h264");
            assert_eq!((width, height), (1920, 1080));
            assert!(probe::inspect(&out, ItemKind::Video).decodable);
        }

        if only.is_empty() || only == "webm" {
            let input = fixtures.join("clip-vp9.webm");
            if input.exists() {
                let out = dir.join("webm.mp4");
                let probe = probe::inspect(&input, ItemKind::Video);
                let source = Source::from(&probe);
                let target = Target { fps_limit: 30, max_pixels: 2560, hevc: true };
                let args = build_args(&input, &out, &source, &target);
                let status = Command::new("ffmpeg").args(&args).status().expect("ffmpeg");
                assert!(status.success());
                let (codec, width, height, _, _, _) = probe_output(&out);
                assert_eq!(codec, "hevc");
                assert!(width > 0 && height > 0);
                assert!(probe::inspect(&out, ItemKind::Video).decodable);
            }
        }

        if only.is_empty() || only == "gif" {
            let gif = dir.join("gif.mp4");
            let gif_plan = GifPlan { input: fixtures.join("anim.gif"), output: gif.clone(), max_pixels: 2560 };
            let progress: Arc<dyn Fn(f64) + Send + Sync> = Arc::new(|_| {});
            let cancel = Arc::new(AtomicBool::new(false));
            run(&Task::Gif(gif_plan), &progress, &cancel).expect("gif transcode");
            let (codec, width, height, _, duration, size) = probe_output(&gif);
            assert_eq!(codec, "hevc");
            assert!(width > 0 && height > 0);
            assert!(duration > 0.0);
            assert!(size > 0);
            assert!(probe::inspect(&gif, ItemKind::Video).decodable);
        }
    }
}
