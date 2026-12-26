use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_av_foundation::{
    AVAssetReader, AVAssetReaderStatus, AVAssetReaderTrackOutput, AVAssetTrack, AVAssetWriter,
    AVAssetWriterInput, AVAssetWriterStatus, AVMediaTypeVideo, AVURLAsset,
};
use objc2_core_foundation::CGAffineTransform;
use objc2_core_media::CMTime;

use super::settings::{
    AudioPair, add_input, audio_setup, hdr_metadata, new_writer, reader_video_settings, video_input,
};
use super::{
    Codec, Progress, cancel_writing, finish_writing, ns_error, reader_error, writer_error,
};
use crate::cf::file_url;
use crate::media::av::{CM_TIMESCALE, load_track};
use crate::media::plan::{Audio, VideoPlan};
use crate::media::{TranscodeError, orient};

const POLL: Duration = Duration::from_millis(200);
const GRACE: Duration = Duration::from_secs(2);

pub(super) fn encode_video(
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
            Err(error @ (TranscodeError::Cancelled | TranscodeError::NoVideo)) => {
                return Err(error);
            }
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
    audio: Option<AudioPair>,
}

impl Pipeline {
    fn open(plan: &VideoPlan, codec: Codec, audio: Audio) -> Result<Self, TranscodeError> {
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&file_url(&plan.input), None) };
        let track = load_track(
            &asset,
            unsafe { AVMediaTypeVideo }.expect("video media type"),
        )
        .ok()
        .flatten()
        .ok_or(TranscodeError::NoVideo)?;
        let (reader, video_out) = open_reader(&asset, &track, plan, codec)?;
        let writer = new_writer(&plan.output)?;
        let video_in = add_video_input(&writer, &track, plan, codec)?;
        let audio = add_audio(&reader, &writer, &asset, audio)?;
        return Ok(Self {
            reader,
            writer,
            video_out,
            video_in,
            audio,
        });
    }

    fn start(&self) -> Result<(), TranscodeError> {
        if !unsafe { self.reader.startReading() } {
            return Err(reader_error(&self.reader));
        }
        if !unsafe { self.writer.startWriting() } {
            unsafe { self.reader.cancelReading() };
            return Err(writer_error(&self.writer));
        }
        unsafe {
            self.writer
                .startSessionAtSourceTime(CMTime::new(0, CM_TIMESCALE));
        };
        return Ok(());
    }

    fn pump(&self, plan: &VideoPlan, progress: &Progress, cancel: &Arc<AtomicBool>) {
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let video_queue = DispatchQueue::new("livewall.optimize.video", None);
        let video_block = pump_video(plan, self, progress, cancel, done_tx.clone());
        unsafe {
            self.video_in
                .requestMediaDataWhenReadyOnQueue_usingBlock(&video_queue, &video_block);
        };
        let mut pending = 1usize;
        if let Some((audio_out, audio_in)) = &self.audio {
            let audio_queue = DispatchQueue::new("livewall.optimize.audio", None);
            let audio_block = pump_audio(audio_out, audio_in, cancel, done_tx.clone());
            unsafe {
                audio_in.requestMediaDataWhenReadyOnQueue_usingBlock(&audio_queue, &audio_block);
            };
            pending += 1;
        }
        drop(done_tx);
        let mut deadline: Option<Instant> = None;
        while pending > 0 {
            match done_rx.recv_timeout(POLL) {
                Ok(()) => pending -= 1,
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    if deadline.is_some_and(|at| Instant::now() >= at) {
                        return;
                    }
                    if deadline.is_none() && self.stalled(cancel) {
                        unsafe { self.reader.cancelReading() };
                        deadline = Some(Instant::now() + GRACE);
                    }
                }
            }
        }
    }

    fn stalled(&self, cancel: &AtomicBool) -> bool {
        return cancel.load(Ordering::SeqCst)
            || unsafe { self.reader.status() } == AVAssetReaderStatus::Failed
            || unsafe { self.writer.status() } == AVAssetWriterStatus::Failed;
    }

    fn close(
        &self,
        plan: &VideoPlan,
        progress: &Progress,
        cancel: &AtomicBool,
    ) -> Result<(), TranscodeError> {
        let failure = if cancel.load(Ordering::SeqCst) {
            Some(TranscodeError::Cancelled)
        } else if unsafe { self.reader.status() } == AVAssetReaderStatus::Failed {
            Some(reader_error(&self.reader))
        } else if unsafe { self.writer.status() } == AVAssetWriterStatus::Failed {
            Some(writer_error(&self.writer))
        } else {
            None
        };
        if let Some(error) = failure {
            cancel_writing(&self.writer, &plan.output);
            return Err(error);
        }
        if plan.duration > 0.0 {
            unsafe {
                self.writer
                    .endSessionAtSourceTime(CMTime::with_seconds(plan.duration, CM_TIMESCALE));
            };
        }
        if !finish_writing(&self.writer) {
            return Err(writer_error(&self.writer));
        }
        progress(1.0);
        return Ok(());
    }
}

fn open_reader(
    asset: &AVURLAsset,
    track: &AVAssetTrack,
    plan: &VideoPlan,
    codec: Codec,
) -> Result<(Retained<AVAssetReader>, Retained<AVAssetReaderTrackOutput>), TranscodeError> {
    let reader = unsafe { AVAssetReader::initWithAsset_error(AVAssetReader::alloc(), asset) }
        .map_err(|error| ns_error(&error))?;
    let video_out = unsafe {
        AVAssetReaderTrackOutput::initWithTrack_outputSettings(
            AVAssetReaderTrackOutput::alloc(),
            track,
            Some(&reader_video_settings(plan, codec)),
        )
    };
    unsafe { video_out.setAlwaysCopiesSampleData(false) };
    if !unsafe { reader.canAddOutput(&video_out) } {
        return Err(TranscodeError::Failed("cannot read this video".to_string()));
    }
    unsafe { reader.addOutput(&video_out) };
    return Ok((reader, video_out));
}

fn add_video_input(
    writer: &AVAssetWriter,
    track: &AVAssetTrack,
    plan: &VideoPlan,
    codec: Codec,
) -> Result<Retained<AVAssetWriterInput>, TranscodeError> {
    let transform = unsafe { track.preferredTransform() };
    let (width, height) = stored_dims(plan.width, plan.height, transform);
    let video_in = video_input(plan, codec, (width, height), &hdr_metadata(track));
    unsafe {
        video_in.setTransform(orient::fit(transform, f64::from(width), f64::from(height)));
    };
    add_input(writer, &video_in)?;
    return Ok(video_in);
}

fn add_audio(
    reader: &AVAssetReader,
    writer: &AVAssetWriter,
    asset: &AVURLAsset,
    audio: Audio,
) -> Result<Option<AudioPair>, TranscodeError> {
    if audio == Audio::Drop {
        return Ok(None);
    }
    let Some((audio_out, audio_in)) = audio_setup(asset, audio) else {
        return Ok(None);
    };
    if !unsafe { writer.canAddInput(&audio_in) } || !unsafe { reader.canAddOutput(&audio_out) } {
        return Err(TranscodeError::Failed(
            "cannot transfer the audio track".to_string(),
        ));
    }
    unsafe {
        audio_in.setExpectsMediaDataInRealTime(false);
        writer.addInput(&audio_in);
        reader.addOutput(&audio_out);
    }
    return Ok(Some((audio_out, audio_in)));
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
    let duration = plan.duration;
    let min_step = (1.0 / plan.fps) - 0.002;
    let next_keep = Cell::new(f64::NEG_INFINITY);
    return RcBlock::new(move || {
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
            if time + 0.0001 < next_keep.get() {
                continue;
            }
            if !unsafe { input.appendSampleBuffer(&sample) } {
                unsafe { reader.cancelReading() };
                finish(&input, &done);
                return;
            }
            next_keep.set(time + min_step);
            if duration > 0.0 {
                progress((time / duration).clamp(0.0, 1.0));
            }
        }
    });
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
    return RcBlock::new(move || {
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
    });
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
