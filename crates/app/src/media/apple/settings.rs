use std::path::Path;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetReaderTrackOutput, AVAssetTrack, AVAssetWriter, AVAssetWriterInput, AVFileTypeMPEG4,
    AVMediaTypeAudio, AVMediaTypeVideo, AVURLAsset,
};
use objc2_core_foundation::{CFRetained, CFString, CFType};
use objc2_core_media::{
    kCMFormatDescriptionExtension_ContentLightLevelInfo,
    kCMFormatDescriptionExtension_MasteringDisplayColorVolume,
};
use objc2_core_video::{
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use objc2_video_toolbox::{
    kVTCompressionPropertyKey_ContentLightLevelInfo,
    kVTCompressionPropertyKey_MasteringDisplayColorVolume, kVTProfileLevel_HEVC_Main10_AutoLevel,
};

use super::{Codec, ns_error};
use crate::cf::{file_url, ns_string, object};
use crate::media::TranscodeError;
use crate::media::av::{format_description, load_track};
use crate::media::plan::{AAC_BITRATE, AAC_CHANNELS, AAC_SAMPLE_RATE, Audio, VideoPlan};

const AAC: u32 = u32::from_be_bytes(*b"aac ");
const LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");

pub(super) type Extra = Vec<(&'static CFString, CFRetained<CFType>)>;
pub(super) type AudioPair = (
    Retained<AVAssetReaderTrackOutput>,
    Retained<AVAssetWriterInput>,
);

pub(super) fn new_writer(output: &Path) -> Result<Retained<AVAssetWriter>, TranscodeError> {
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

pub(super) fn video_input(
    plan: &VideoPlan,
    codec: Codec,
    size: (u32, u32),
    extra: &Extra,
) -> Retained<AVAssetWriterInput> {
    let input = unsafe {
        AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
            AVMediaTypeVideo.expect("video media type"),
            Some(&writer_video_settings(plan, codec, size, extra)),
        )
    };
    unsafe { input.setExpectsMediaDataInRealTime(false) };
    return input;
}

pub(super) fn add_input(
    writer: &AVAssetWriter,
    input: &AVAssetWriterInput,
) -> Result<(), TranscodeError> {
    if !unsafe { writer.canAddInput(input) } {
        return Err(TranscodeError::Failed(
            "the video encoder is not available".to_string(),
        ));
    }
    unsafe { writer.addInput(input) };
    return Ok(());
}

pub(super) fn reader_video_settings(
    plan: &VideoPlan,
    codec: Codec,
) -> Retained<NSDictionary<NSString, AnyObject>> {
    let format = if codec == Codec::Hevc && plan.ten_bit {
        kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
    } else {
        kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
    };
    let value = NSNumber::numberWithUnsignedInt(format);
    let values: [&AnyObject; 1] = [&value];
    return dictionary(&["PixelFormatType"], &values);
}

pub(super) fn hdr_metadata(track: &AVAssetTrack) -> Extra {
    let Some(description) = format_description(track) else {
        return Vec::new();
    };
    let pairs = unsafe {
        [
            (
                kCMFormatDescriptionExtension_MasteringDisplayColorVolume,
                kVTCompressionPropertyKey_MasteringDisplayColorVolume,
            ),
            (
                kCMFormatDescriptionExtension_ContentLightLevelInfo,
                kVTCompressionPropertyKey_ContentLightLevelInfo,
            ),
        ]
    };
    return pairs
        .into_iter()
        .filter_map(|(source, target)| {
            unsafe { description.extension(source) }.map(|value| (target, value))
        })
        .collect();
}

fn compression_settings(
    plan: &VideoPlan,
    codec: Codec,
    extra: &Extra,
) -> Retained<NSDictionary<NSString, AnyObject>> {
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
    extra: &Extra,
) -> Retained<NSDictionary<NSString, AnyObject>> {
    let width = NSNumber::numberWithUnsignedInt(width);
    let height = NSNumber::numberWithUnsignedInt(height);
    let codec_type = if codec == Codec::Hevc {
        unsafe { objc2_av_foundation::AVVideoCodecTypeHEVC }.expect("hevc codec")
    } else {
        unsafe { objc2_av_foundation::AVVideoCodecTypeH264 }.expect("h264 codec")
    };
    let scaling =
        unsafe { objc2_av_foundation::AVVideoScalingModeResizeAspectFill }.expect("scaling mode");
    let colors = color_properties(plan);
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

fn color_properties(plan: &VideoPlan) -> Retained<NSDictionary<NSString, AnyObject>> {
    let wide = plan.hdr || plan.primaries.as_deref() == Some("ITU_R_2020");
    let primaries = if wide {
        unsafe { objc2_av_foundation::AVVideoColorPrimaries_ITU_R_2020 }
    } else if plan.primaries.as_deref() == Some("P3_D65") {
        unsafe { objc2_av_foundation::AVVideoColorPrimaries_P3_D65 }
    } else {
        unsafe { objc2_av_foundation::AVVideoColorPrimaries_ITU_R_709_2 }
    }
    .expect("primaries");
    let transfer = if plan
        .transfer
        .as_deref()
        .is_some_and(|value| value.contains("HLG"))
    {
        unsafe { objc2_av_foundation::AVVideoTransferFunction_ITU_R_2100_HLG }
    } else if plan.hdr {
        unsafe { objc2_av_foundation::AVVideoTransferFunction_SMPTE_ST_2084_PQ }
    } else {
        unsafe { objc2_av_foundation::AVVideoTransferFunction_ITU_R_709_2 }
    }
    .expect("transfer");
    let matrix = if wide {
        unsafe { objc2_av_foundation::AVVideoYCbCrMatrix_ITU_R_2020 }
    } else {
        unsafe { objc2_av_foundation::AVVideoYCbCrMatrix_ITU_R_709_2 }
    }
    .expect("matrix");
    let keys: [&NSString; 3] = [
        unsafe { objc2_av_foundation::AVVideoColorPrimariesKey }.expect("primaries key"),
        unsafe { objc2_av_foundation::AVVideoTransferFunctionKey }.expect("transfer key"),
        unsafe { objc2_av_foundation::AVVideoYCbCrMatrixKey }.expect("matrix key"),
    ];
    let values: [&AnyObject; 3] = [primaries, transfer, matrix];
    return NSDictionary::from_slices(&keys, &values);
}

pub(super) fn audio_setup(asset: &AVURLAsset, audio: Audio) -> Option<AudioPair> {
    let media = unsafe { AVMediaTypeAudio }?;
    let track = load_track(asset, media).ok().flatten()?;
    return match audio {
        Audio::Copy => {
            let hint = format_description(&track);
            let output = unsafe {
                AVAssetReaderTrackOutput::initWithTrack_outputSettings(
                    AVAssetReaderTrackOutput::alloc(),
                    &track,
                    None,
                )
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
                AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                    media,
                    Some(&aac_writer_settings()),
                )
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
    let values: [&AnyObject; 7] = [
        &format,
        &depth,
        &float,
        &big_endian,
        &non_interleaved,
        &rate,
        &channels,
    ];
    return dictionary(
        &[
            "AVFormatIDKey",
            "AVLinearPCMBitDepthKey",
            "AVLinearPCMIsFloatKey",
            "AVLinearPCMIsBigEndianKey",
            "AVLinearPCMIsNonInterleaved",
            "AVSampleRateKey",
            "AVNumberOfChannelsKey",
        ],
        &values,
    );
}

fn aac_writer_settings() -> Retained<NSDictionary<NSString, AnyObject>> {
    let format = NSNumber::numberWithUnsignedInt(AAC);
    let rate = NSNumber::numberWithUnsignedInt(AAC_SAMPLE_RATE);
    let channels = NSNumber::numberWithUnsignedInt(AAC_CHANNELS);
    let bit_rate = NSNumber::numberWithUnsignedInt(AAC_BITRATE);
    let values: [&AnyObject; 4] = [&format, &rate, &channels, &bit_rate];
    return dictionary(
        &[
            "AVFormatIDKey",
            "AVSampleRateKey",
            "AVNumberOfChannelsKey",
            "AVEncoderBitRateKey",
        ],
        &values,
    );
}

pub(super) fn dictionary(
    keys: &[&str],
    values: &[&AnyObject],
) -> Retained<NSDictionary<NSString, AnyObject>> {
    let names: Vec<Retained<NSString>> = keys.iter().map(|key| NSString::from_str(key)).collect();
    let keys: Vec<&NSString> = names.iter().map(|name| &**name).collect();
    return NSDictionary::from_slices(&keys, values);
}

#[allow(clippy::cast_possible_truncation)]
fn fps_integer(fps: f64) -> isize {
    if !fps.is_finite() || fps < 1.0 {
        return 30;
    }
    return fps.round().min(240.0) as isize;
}
