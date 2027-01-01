use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::Arc;

use objc2_audio_toolbox::{
    AudioFileClose, AudioFileID, AudioFileOpenWithCallbacks, AudioFileTypeID, ExtAudioFileDispose,
    ExtAudioFileRead, ExtAudioFileRef, ExtAudioFileSetProperty, ExtAudioFileWrapAudioFileID,
    kAudioFileAAC_ADTSType, kAudioFileAIFCType, kAudioFileAIFFType, kAudioFileCAFType,
    kAudioFileEndOfFileError, kAudioFileFLACType, kAudioFileM4AType, kAudioFileMP2Type,
    kAudioFileMP3Type, kAudioFileMPEG4Type, kAudioFilePositionError, kAudioFileWAVEType,
    kExtAudioFileProperty_ClientDataFormat,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, kAudioFormatFlagIsFloat,
    kAudioFormatFlagIsPacked, kAudioFormatFlagsNativeEndian, kAudioFormatLinearPCM,
};

use super::MIX_RATE;

pub(super) fn client_format() -> AudioStreamBasicDescription {
    return AudioStreamBasicDescription {
        mSampleRate: MIX_RATE as f64,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat
            | kAudioFormatFlagIsPacked
            | kAudioFormatFlagsNativeEndian,
        mBytesPerPacket: 8,
        mFramesPerPacket: 1,
        mBytesPerFrame: 8,
        mChannelsPerFrame: 2,
        mBitsPerChannel: 32,
        mReserved: 0,
    };
}

unsafe extern "C-unwind" fn read_proc(
    client_data: NonNull<c_void>,
    position: i64,
    request: u32,
    buffer: NonNull<c_void>,
    actual: NonNull<u32>,
) -> i32 {
    let bytes = unsafe { &*client_data.as_ptr().cast::<Vec<u8>>() };
    let Ok(start) = usize::try_from(position) else {
        unsafe { *actual.as_ptr() = 0 };
        return kAudioFilePositionError;
    };
    if start >= bytes.len() {
        unsafe { *actual.as_ptr() = 0 };
        return kAudioFileEndOfFileError;
    }
    let count = (request as usize).min(bytes.len() - start);
    if count > 0 {
        unsafe {
            ptr::copy_nonoverlapping(
                bytes.as_ptr().add(start),
                buffer.as_ptr().cast::<u8>(),
                count,
            );
        }
    }
    unsafe { *actual.as_ptr() = u32::try_from(count).unwrap_or(u32::MAX) };
    return 0;
}

unsafe extern "C-unwind" fn size_proc(client_data: NonNull<c_void>) -> i64 {
    let bytes = unsafe { &*client_data.as_ptr().cast::<Vec<u8>>() };
    return i64::try_from(bytes.len()).unwrap_or(i64::MAX);
}

pub(super) struct TrackDecoder {
    ext: ExtAudioFileRef,
    file: AudioFileID,
    pub(super) produced_any: bool,
    _bytes: Arc<Vec<u8>>,
}

impl TrackDecoder {
    pub(super) fn open(bytes: &Arc<Vec<u8>>) -> Result<Self, String> {
        if bytes.is_empty() {
            return Err("empty track".into());
        }
        const HINTS: [AudioFileTypeID; 11] = [
            0,
            kAudioFileMP3Type,
            kAudioFileWAVEType,
            kAudioFileFLACType,
            kAudioFileAIFFType,
            kAudioFileAIFCType,
            kAudioFileCAFType,
            kAudioFileM4AType,
            kAudioFileMPEG4Type,
            kAudioFileAAC_ADTSType,
            kAudioFileMP2Type,
        ];
        let data = NonNull::from(Arc::as_ref(bytes)).cast::<c_void>();
        let mut file: AudioFileID = ptr::null_mut();
        let mut last_status: i32 = 0;
        for hint in HINTS {
            let status = unsafe {
                AudioFileOpenWithCallbacks(
                    data,
                    Some(read_proc),
                    None,
                    Some(size_proc),
                    None,
                    hint,
                    NonNull::from(&mut file),
                )
            };
            if status == 0 && !file.is_null() {
                last_status = 0;
                break;
            }
            last_status = status;
            file = ptr::null_mut();
        }
        if file.is_null() {
            return Err(format!("unsupported or damaged audio ({last_status})"));
        }
        let mut ext: ExtAudioFileRef = ptr::null_mut();
        let status = unsafe { ExtAudioFileWrapAudioFileID(file, false, NonNull::from(&mut ext)) };
        if status != 0 || ext.is_null() {
            unsafe { AudioFileClose(file) };
            return Err(format!("cannot open the audio stream ({status})"));
        }
        let decoder = Self {
            ext,
            file,
            produced_any: false,
            _bytes: Arc::clone(bytes),
        };
        let format = client_format();
        let status = unsafe {
            ExtAudioFileSetProperty(
                decoder.ext,
                kExtAudioFileProperty_ClientDataFormat,
                size_of::<AudioStreamBasicDescription>() as u32,
                NonNull::from(&format).cast(),
            )
        };
        if status != 0 {
            return Err(format!("cannot convert audio ({status})"));
        }
        return Ok(decoder);
    }

    pub(super) fn read(&mut self, out: &mut [f32]) -> Result<usize, String> {
        let frames = out.len() / 2;
        if frames == 0 {
            return Ok(0);
        }
        let mut list = AudioBufferList {
            mNumberBuffers: 1,
            mBuffers: [AudioBuffer {
                mNumberChannels: 2,
                mDataByteSize: (frames * size_of::<f32>() * 2) as u32,
                mData: out.as_mut_ptr().cast::<c_void>(),
            }],
        };
        let mut count = frames as u32;
        let status = unsafe {
            ExtAudioFileRead(
                self.ext,
                NonNull::from(&mut count),
                NonNull::from(&mut list),
            )
        };
        if status != 0 {
            return Err(format!("decode failed ({status})"));
        }
        let produced = (count as usize).min(frames);
        if produced > 0 {
            self.produced_any = true;
        }
        for sample in &mut out[..produced * 2] {
            *sample = if sample.is_finite() {
                sample.clamp(-4.0, 4.0)
            } else {
                0.0
            };
        }
        return Ok(produced);
    }
}

impl Drop for TrackDecoder {
    fn drop(&mut self) {
        unsafe {
            ExtAudioFileDispose(self.ext);
            AudioFileClose(self.file);
        }
    }
}
