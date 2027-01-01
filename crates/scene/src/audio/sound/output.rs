use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use objc2_audio_toolbox::{
    AURenderCallbackStruct, AudioComponentDescription, AudioComponentFindNext,
    AudioComponentInstanceDispose, AudioComponentInstanceNew, AudioOutputUnitStart,
    AudioOutputUnitStop, AudioUnit, AudioUnitInitialize, AudioUnitRenderActionFlags,
    AudioUnitSetProperty, AudioUnitUninitialize, kAudioUnitManufacturer_Apple,
    kAudioUnitProperty_SetRenderCallback, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input,
    kAudioUnitSubType_DefaultOutput, kAudioUnitType_Output,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp,
};

use super::decode::client_format;
use super::ring::OutputRing;
use super::{OutputBackend, Shared, load_f32};

struct CallbackState {
    ring: Arc<OutputRing>,
    shared: Arc<Shared>,
}

unsafe fn zero_buffers(buffers: &mut [AudioBuffer]) {
    for buffer in buffers {
        if buffer.mData.is_null() {
            continue;
        }
        let samples = buffer.mDataByteSize as usize / size_of::<f32>();
        let data = buffer.mData.cast::<f32>();
        for index in 0..samples {
            unsafe { *data.add(index) = 0.0 };
        }
    }
}

unsafe extern "C-unwind" fn render_callback(
    ref_con: NonNull<c_void>,
    _flags: NonNull<AudioUnitRenderActionFlags>,
    _timestamp: NonNull<AudioTimeStamp>,
    _bus: u32,
    frames: u32,
    io_data: *mut AudioBufferList,
) -> i32 {
    if io_data.is_null() {
        return 0;
    }
    let list = unsafe { &mut *io_data };
    let count = list.mNumberBuffers as usize;
    if count == 0 {
        return 0;
    }
    let buffers = unsafe { std::slice::from_raw_parts_mut(list.mBuffers.as_mut_ptr(), count) };
    let frames = frames as usize;
    let state = unsafe { &*ref_con.as_ptr().cast::<CallbackState>() };
    let interleaved = buffers.len() == 1
        && buffers[0].mNumberChannels == 2
        && !buffers[0].mData.is_null()
        && buffers[0].mDataByteSize as usize >= frames * size_of::<f32>() * 2;
    if !interleaved {
        unsafe { zero_buffers(buffers) };
        return 0;
    }
    let gain = if state.shared.paused.load(Ordering::Acquire)
        || state.shared.muted.load(Ordering::Acquire)
    {
        0.0
    } else {
        load_f32(&state.shared.master_volume)
    };
    let out = unsafe { std::slice::from_raw_parts_mut(buffers[0].mData.cast::<f32>(), frames * 2) };
    if gain <= 0.0 {
        out.fill(0.0);
        return 0;
    }
    let filled = state.ring.pull_into(out, frames, gain);
    if filled < frames {
        out[filled * 2..frames * 2].fill(0.0);
    }
    return 0;
}

pub(super) struct OutputUnit {
    unit: AudioUnit,
    initialized: bool,
    running: bool,
    state: Arc<CallbackState>,
}

unsafe impl Send for OutputUnit {}

impl OutputUnit {
    pub(super) fn new(ring: Arc<OutputRing>, shared: Arc<Shared>) -> Result<Self, String> {
        let description = AudioComponentDescription {
            componentType: kAudioUnitType_Output,
            componentSubType: kAudioUnitSubType_DefaultOutput,
            componentManufacturer: kAudioUnitManufacturer_Apple,
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        let component =
            unsafe { AudioComponentFindNext(ptr::null_mut(), NonNull::from(&description)) };
        if component.is_null() {
            return Err("no default audio output".into());
        }
        let mut unit: AudioUnit = ptr::null_mut();
        let status = unsafe { AudioComponentInstanceNew(component, NonNull::from(&mut unit)) };
        if status != 0 || unit.is_null() {
            return Err(format!("cannot create audio output ({status})"));
        }
        let state = Arc::new(CallbackState { ring, shared });
        let mut output = Self {
            unit,
            initialized: false,
            running: false,
            state,
        };
        let format = client_format();
        let status = unsafe {
            AudioUnitSetProperty(
                output.unit,
                kAudioUnitProperty_StreamFormat,
                kAudioUnitScope_Input,
                0,
                ptr::from_ref(&format).cast(),
                size_of::<AudioStreamBasicDescription>() as u32,
            )
        };
        if status != 0 {
            return Err(format!("cannot set audio output format ({status})"));
        }
        let callback = AURenderCallbackStruct {
            inputProc: Some(render_callback),
            inputProcRefCon: Arc::as_ptr(&output.state).cast_mut().cast(),
        };
        let status = unsafe {
            AudioUnitSetProperty(
                output.unit,
                kAudioUnitProperty_SetRenderCallback,
                kAudioUnitScope_Input,
                0,
                ptr::from_ref(&callback).cast(),
                size_of::<AURenderCallbackStruct>() as u32,
            )
        };
        if status != 0 {
            return Err(format!("cannot install audio callback ({status})"));
        }
        let status = unsafe { AudioUnitInitialize(output.unit) };
        if status != 0 {
            return Err(format!("cannot initialize audio output ({status})"));
        }
        output.initialized = true;
        return Ok(output);
    }
}

impl OutputBackend for OutputUnit {
    fn start(&mut self) -> Result<(), String> {
        if self.running {
            return Ok(());
        }
        let status = unsafe { AudioOutputUnitStart(self.unit) };
        if status != 0 {
            return Err(format!("audio output start failed ({status})"));
        }
        self.running = true;
        return Ok(());
    }

    fn stop(&mut self) {
        if self.running {
            let status = unsafe { AudioOutputUnitStop(self.unit) };
            if status != 0 {
                tracing::warn!(status, "audio output stop failed");
            }
            self.running = false;
        }
    }

    fn is_running(&self) -> bool {
        return self.running;
    }
}

impl Drop for OutputUnit {
    fn drop(&mut self) {
        self.stop();
        unsafe {
            if self.initialized {
                AudioUnitUninitialize(self.unit);
            }
            AudioComponentInstanceDispose(self.unit);
        }
    }
}
