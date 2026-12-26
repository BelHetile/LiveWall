use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus,
};
use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_core_media::CMTime;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferPool, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyGIFDelayTime, kCGImagePropertyGIFDictionary,
    kCGImagePropertyGIFUnclampedDelayTime,
};

use super::settings::{add_input, dictionary, new_writer, video_input};
use super::{Codec, Progress, cancel_writing, finish_writing, writer_error};
use crate::cf::{cf_f64, cf_file_url, downcast_dict};
use crate::media::TranscodeError;
use crate::media::av::{CM_TIMESCALE, image_size, thumbnail_options};
use crate::media::plan::{
    Audio, GIF_DEFAULT_DELAY, GIF_MIN_DELAY, GifPlan, VideoPlan, bitrate, even, scale_dims,
};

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
            return Err(TranscodeError::Failed(
                "cannot read the GIF size".to_string(),
            ));
        }
        let (width, height) = scale_dims(source_width, source_height, plan.max_pixels)
            .unwrap_or_else(|| {
                (
                    even(f64::from(source_width)),
                    even(f64::from(source_height)),
                )
            });
        let delays: Vec<f64> = (0..count)
            .map(|index| frame_delay(&source, index))
            .collect();
        let duration: f64 = delays.iter().sum();
        let fps = if duration > 0.0 {
            (count as f64 / duration).clamp(1.0, 50.0)
        } else {
            10.0
        };
        let plan = VideoPlan {
            input: plan.input.clone(),
            output: plan.output.clone(),
            width,
            height,
            fps,
            bitrate: bitrate(width, height, fps, false, None),
            hevc: true,
            ten_bit: false,
            hdr: false,
            primaries: None,
            transfer: None,
            audio: Audio::Drop,
            duration,
        };
        return Ok(Self {
            source,
            delays,
            plan,
        });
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
            return Err(TranscodeError::Failed(
                "cannot allocate video frames".to_string(),
            ));
        };
        let (width, height) = (self.plan.width, self.plan.height);
        let mut elapsed = 0.0f64;
        for (index, delay) in self.delays.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(TranscodeError::Cancelled);
            }
            let image = thumbnail(&self.source, index, width.max(height))?;
            let buffer = pooled_buffer(&pool)?;
            draw(&buffer, &image)?;
            wait_ready(writer, input, cancel)?;
            let time = unsafe { CMTime::with_seconds(elapsed, CM_TIMESCALE) };
            if !unsafe { adaptor.appendPixelBuffer_withPresentationTime(&buffer, time) } {
                return Err(writer_error(writer));
            }
            elapsed += delay;
            if self.plan.duration > 0.0 {
                progress((elapsed / self.plan.duration).clamp(0.0, 1.0));
            }
        }
        return Ok(());
    }
}

pub(super) fn encode_gif(
    plan: &GifPlan,
    codec: Codec,
    progress: &Progress,
    cancel: &Arc<AtomicBool>,
) -> Result<(), TranscodeError> {
    let _ = std::fs::remove_file(&plan.output);
    let gif = Gif::open(plan)?;
    let writer = new_writer(&plan.output)?;
    let input = video_input(
        &gif.plan,
        codec,
        (gif.plan.width, gif.plan.height),
        &Vec::new(),
    );
    add_input(&writer, &input)?;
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
        cancel_writing(&writer, &plan.output);
        return Err(error);
    }
    unsafe { input.markAsFinished() };
    if gif.plan.duration > 0.0 {
        unsafe {
            writer.endSessionAtSourceTime(CMTime::with_seconds(gif.plan.duration, CM_TIMESCALE));
        };
    }
    if !finish_writing(&writer) {
        return Err(writer_error(&writer));
    }
    progress(1.0);
    return Ok(());
}

fn wait_ready(
    writer: &AVAssetWriter,
    input: &AVAssetWriterInput,
    cancel: &AtomicBool,
) -> Result<(), TranscodeError> {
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
    let Some(url) = cf_file_url(path) else {
        return Err(TranscodeError::Failed("invalid GIF path".to_string()));
    };
    return unsafe { CGImageSource::with_url(&url, None) }
        .ok_or_else(|| TranscodeError::Failed("cannot open the GIF".to_string()));
}

fn frame_delay(source: &CGImageSource, index: usize) -> f64 {
    let Some(properties) = (unsafe { source.properties_at_index(index, None) }) else {
        return GIF_DEFAULT_DELAY;
    };
    let properties: &CFDictionary<CFString, CFType> = unsafe { properties.cast_unchecked() };
    let Some(gif) = properties.get(unsafe { kCGImagePropertyGIFDictionary }) else {
        return GIF_DEFAULT_DELAY;
    };
    let Some(gif) = downcast_dict(Some(&gif)) else {
        return GIF_DEFAULT_DELAY;
    };
    let delay = cf_f64(
        gif.get(unsafe { kCGImagePropertyGIFUnclampedDelayTime })
            .as_deref(),
    )
    .or_else(|| cf_f64(gif.get(unsafe { kCGImagePropertyGIFDelayTime }).as_deref()));
    return delay
        .filter(|value| *value > 0.0)
        .map_or(GIF_DEFAULT_DELAY, |value| value.max(GIF_MIN_DELAY));
}

fn thumbnail(
    source: &CGImageSource,
    index: usize,
    max_pixel: u32,
) -> Result<CFRetained<CGImage>, TranscodeError> {
    let options = thumbnail_options(max_pixel as usize);
    let options: &CFDictionary = unsafe { options.cast_unchecked() };
    return unsafe { source.thumbnail_at_index(index, Some(options)) }
        .ok_or_else(|| TranscodeError::Failed("cannot decode a GIF frame".to_string()));
}

fn pixel_buffer_attributes(width: u32, height: u32) -> Retained<NSDictionary<NSString, AnyObject>> {
    let format = NSNumber::numberWithUnsignedInt(kCVPixelFormatType_32BGRA);
    let width = NSNumber::numberWithUnsignedInt(width);
    let height = NSNumber::numberWithUnsignedInt(height);
    let values: [&AnyObject; 3] = [&format, &width, &height];
    return dictionary(&["PixelFormatType", "Width", "Height"], &values);
}

fn pooled_buffer(pool: &CVPixelBufferPool) -> Result<CFRetained<CVPixelBuffer>, TranscodeError> {
    let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
    let status =
        unsafe { CVPixelBufferPool::create_pixel_buffer(None, pool, NonNull::from(&mut out)) };
    let Some(buffer) = NonNull::new(out).filter(|_| status == 0) else {
        return Err(TranscodeError::Failed(
            "cannot allocate a video frame".to_string(),
        ));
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
            return Err(TranscodeError::Failed(
                "cannot create a color space".to_string(),
            ));
        };
        let info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::PremultipliedFirst.0;
        let Some(context) =
            (unsafe { CGBitmapContextCreate(base, width, height, 8, bytes, Some(&space), info) })
        else {
            return Err(TranscodeError::Failed(
                "cannot create a drawing context".to_string(),
            ));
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
