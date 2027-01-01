#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use std::ffi::{CStr, c_void};
use std::mem::{self, MaybeUninit};
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_audio::{
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap,
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectRemovePropertyListener, CATapDescription,
    CATapMuteBehavior, kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioAggregateDriftCompensationMediumQuality,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyTranslatePIDToProcessObject,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
    kAudioObjectUnknown, kAudioSubTapDriftCompensationKey, kAudioSubTapDriftCompensationQualityKey,
    kAudioSubTapUIDKey, kAudioTapPropertyFormat,
};
use objc2_core_audio_types::{
    AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, kAudioFormatFlagIsFloat,
    kAudioFormatLinearPCM,
};
use objc2_foundation::{
    NSArray, NSDictionary, NSNumber, NSOperatingSystemVersion, NSProcessInfo, NSString,
};

use super::pump::{AudioSource, SourceError, SourceEvents};
use super::ring::StereoRing;

static NEXT_AGGREGATE: AtomicU64 = AtomicU64::new(1);

pub fn system_supports_taps() -> bool {
    let minimum = NSOperatingSystemVersion {
        majorVersion: 14,
        minorVersion: 2,
        patchVersion: 0,
    };
    return NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(minimum);
}

fn system_object() -> AudioObjectID {
    return kAudioObjectSystemObject.cast_unsigned();
}

fn property_address(selector: u32) -> AudioObjectPropertyAddress {
    return AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
}

struct CallbackState {
    ring: Arc<StereoRing>,
}

unsafe extern "C-unwind" fn device_changed_listener(
    _object: AudioObjectID,
    _count: u32,
    _addresses: NonNull<AudioObjectPropertyAddress>,
    client_data: *mut c_void,
) -> i32 {
    if let Some(flag) = unsafe { client_data.cast::<AtomicBool>().as_ref() } {
        flag.store(true, Ordering::Release);
    }
    return 0;
}

unsafe extern "C-unwind" fn io_callback(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client_data: *mut c_void,
) -> i32 {
    let Some(state) = (unsafe { client_data.cast::<CallbackState>().as_ref() }) else {
        return 0;
    };
    let ring = &state.ring;
    ring.mark_callback();
    let list = unsafe { input.as_ref() };
    let count = list.mNumberBuffers as usize;
    if count == 0 || count > 8 {
        return 0;
    }
    let buffers = unsafe { std::slice::from_raw_parts(list.mBuffers.as_ptr(), count) };
    let alignment = mem::align_of::<f32>();
    for buffer in buffers {
        if buffer.mData.is_null() || !(buffer.mData as usize).is_multiple_of(alignment) {
            return 0;
        }
    }
    if buffers.len() == 1 {
        let buffer = &buffers[0];
        let bytes = buffer.mDataByteSize as usize;
        if buffer.mNumberChannels == 2 && bytes.is_multiple_of(8) {
            let frames = bytes / 8;
            let samples =
                unsafe { std::slice::from_raw_parts(buffer.mData.cast::<f32>(), frames * 2) };
            ring.push_stereo(samples);
        } else if buffer.mNumberChannels == 1 && bytes.is_multiple_of(4) {
            let frames = bytes / 4;
            let samples = unsafe { std::slice::from_raw_parts(buffer.mData.cast::<f32>(), frames) };
            ring.push_mono(samples);
        }
        return 0;
    }
    if buffers.len() == 2
        && buffers[0].mNumberChannels == 1
        && buffers[1].mNumberChannels == 1
        && buffers[0].mDataByteSize.is_multiple_of(4)
        && buffers[1].mDataByteSize.is_multiple_of(4)
    {
        let frames =
            (buffers[0].mDataByteSize as usize / 4).min(buffers[1].mDataByteSize as usize / 4);
        let left = unsafe { std::slice::from_raw_parts(buffers[0].mData.cast::<f32>(), frames) };
        let right = unsafe { std::slice::from_raw_parts(buffers[1].mData.cast::<f32>(), frames) };
        ring.push_planar(left, right);
    }
    return 0;
}

struct TapParts {
    device_changed: Arc<AtomicBool>,
    tap: Option<AudioObjectID>,
    aggregate: Option<AudioObjectID>,
    io_proc: Option<AudioDeviceIOProcID>,
    callback: Option<usize>,
    started: bool,
    listening: bool,
    sample_rate: u32,
}

impl TapParts {
    fn stop(&mut self) {
        if self.started {
            if let (Some(aggregate), Some(proc)) = (self.aggregate, self.io_proc) {
                unsafe { AudioDeviceStop(aggregate, proc) };
            }
            self.started = false;
        }
        if let (Some(aggregate), Some(proc)) = (self.aggregate, self.io_proc) {
            unsafe { AudioDeviceDestroyIOProcID(aggregate, proc) };
            self.io_proc = None;
        }
        if let Some(raw) = self.callback.take() {
            drop(unsafe { Box::from_raw(raw as *mut CallbackState) });
        }
        if self.listening {
            let address = property_address(kAudioHardwarePropertyDefaultOutputDevice);
            unsafe {
                AudioObjectRemovePropertyListener(
                    system_object(),
                    NonNull::from(&address),
                    Some(device_changed_listener),
                    Arc::as_ptr(&self.device_changed).cast_mut().cast(),
                );
            }
            self.listening = false;
        }
        if let Some(aggregate) = self.aggregate.take() {
            unsafe { AudioHardwareDestroyAggregateDevice(aggregate) };
        }
        if let Some(tap) = self.tap.take() {
            unsafe { AudioHardwareDestroyProcessTap(tap) };
        }
    }
}

impl Drop for TapParts {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct TapSource {
    device_changed: Arc<AtomicBool>,
    active: Option<TapParts>,
}

impl TapSource {
    pub fn new() -> Self {
        return Self {
            device_changed: Arc::new(AtomicBool::new(false)),
            active: None,
        };
    }
}

impl Default for TapSource {
    fn default() -> Self {
        return Self::new();
    }
}

impl AudioSource for TapSource {
    fn start(&mut self, ring: Arc<StereoRing>) -> Result<u32, SourceError> {
        self.stop();
        self.device_changed.store(false, Ordering::Release);
        if !system_supports_taps() {
            return Err(SourceError::Unavailable(
                "system audio capture needs macOS 14.2 or later".into(),
            ));
        }

        let own_process = own_process_object();
        let (tap, tap_uid) = create_tap(own_process)?;
        let mut parts = TapParts {
            device_changed: Arc::clone(&self.device_changed),
            tap: Some(tap),
            aggregate: None,
            io_proc: None,
            callback: None,
            started: false,
            listening: false,
            sample_rate: 0,
        };

        let format = tap_format(tap).ok_or_else(|| {
            return SourceError::Failed("cannot read the system audio tap format".into());
        })?;
        let rate = format.mSampleRate;
        if !rate.is_finite() || !(8000.0..=192_000.0).contains(&rate) {
            return Err(SourceError::Failed(format!(
                "the system audio tap reported an unusable sample rate: {rate}"
            )));
        }
        if format.mFormatID != kAudioFormatLinearPCM
            || format.mFormatFlags & kAudioFormatFlagIsFloat == 0
            || format.mBitsPerChannel != 32
            || !(1..=2).contains(&format.mChannelsPerFrame)
            || !matches!(format.mBytesPerFrame, 4 | 8)
        {
            return Err(SourceError::Failed(
                "the system audio tap did not report 32-bit float stereo audio".into(),
            ));
        }
        let sample_rate = rate.round() as u32;
        parts.sample_rate = sample_rate;

        let aggregate = create_aggregate(&tap_uid)?;
        parts.aggregate = Some(aggregate);

        let state = Box::into_raw(Box::new(CallbackState {
            ring: Arc::clone(&ring),
        }));
        parts.callback = Some(state as usize);
        let mut io_proc: AudioDeviceIOProcID = None;
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                aggregate,
                Some(io_callback),
                state.cast::<c_void>(),
                NonNull::from(&mut io_proc),
            )
        };
        if status != 0 || io_proc.is_none() {
            return Err(SourceError::Failed(format!(
                "cannot attach the system audio callback ({status})"
            )));
        }
        parts.io_proc = Some(io_proc);

        let address = property_address(kAudioHardwarePropertyDefaultOutputDevice);
        let status = unsafe {
            AudioObjectAddPropertyListener(
                system_object(),
                NonNull::from(&address),
                Some(device_changed_listener),
                Arc::as_ptr(&self.device_changed).cast_mut().cast(),
            )
        };
        if status != 0 {
            return Err(SourceError::Failed(format!(
                "cannot watch the default audio output ({status})"
            )));
        }
        parts.listening = true;

        let status = unsafe {
            AudioDeviceStart(
                aggregate,
                parts
                    .io_proc
                    .ok_or_else(|| return SourceError::Failed("missing audio callback".into()))?,
            )
        };
        if status != 0 {
            return Err(SourceError::Failed(format!(
                "cannot start the system audio aggregate device ({status})"
            )));
        }
        parts.started = true;
        self.active = Some(parts);
        return Ok(sample_rate);
    }

    fn stop(&mut self) {
        if let Some(mut parts) = self.active.take() {
            parts.stop();
        }
    }

    fn poll(&mut self, _now_ms: u64) -> SourceEvents {
        let mut events = SourceEvents::default();
        if self.device_changed.swap(false, Ordering::AcqRel) {
            events.device_changed = true;
        }
        if let Some(parts) = &self.active
            && let Some(tap) = parts.tap
            && let Some(rate) = tap_sample_rate(tap)
            && rate != parts.sample_rate
        {
            events.sample_rate_changed = Some(rate);
        }
        return events;
    }
}

fn own_process_object() -> Option<AudioObjectID> {
    let address = property_address(kAudioHardwarePropertyTranslatePIDToProcessObject);
    let pid = std::process::id().cast_signed();
    let mut object: AudioObjectID = kAudioObjectUnknown;
    let mut size = mem::size_of::<AudioObjectID>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            system_object(),
            NonNull::from(&address),
            mem::size_of::<i32>() as u32,
            ptr::from_ref(&pid).cast(),
            NonNull::from(&mut size),
            NonNull::from(&mut object).cast(),
        )
    };
    return (status == 0 && object != kAudioObjectUnknown).then_some(object);
}

fn create_tap(exclude: Option<AudioObjectID>) -> Result<(AudioObjectID, String), SourceError> {
    let excluded: Vec<Retained<NSNumber>> = exclude.map(NSNumber::new_u32).into_iter().collect();
    let processes = NSArray::from_retained_slice(&excluded);
    let description = unsafe {
        CATapDescription::initStereoGlobalTapButExcludeProcesses(
            CATapDescription::alloc(),
            &processes,
        )
    };
    unsafe {
        description.setName(&NSString::from_str("LiveWall system audio"));
        description.setPrivate(true);
        description.setMuteBehavior(CATapMuteBehavior::Unmuted);
    }
    let uid = unsafe { description.UUID().UUIDString().to_string() };
    let mut tap: AudioObjectID = kAudioObjectUnknown;
    let status = unsafe { AudioHardwareCreateProcessTap(Some(&description), &raw mut tap) };
    if status != 0 || tap == kAudioObjectUnknown {
        return Err(SourceError::Failed(format!(
            "AudioHardwareCreateProcessTap failed ({status})"
        )));
    }
    return Ok((tap, uid));
}

fn tap_format(tap: AudioObjectID) -> Option<AudioStreamBasicDescription> {
    let address = property_address(kAudioTapPropertyFormat);
    let mut format = MaybeUninit::<AudioStreamBasicDescription>::zeroed();
    let mut size = mem::size_of::<AudioStreamBasicDescription>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            tap,
            NonNull::from(&address),
            0,
            ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut format).cast(),
        )
    };
    if status != 0 || (size as usize) < mem::size_of::<AudioStreamBasicDescription>() {
        return None;
    }
    return Some(unsafe { format.assume_init() });
}

fn tap_sample_rate(tap: AudioObjectID) -> Option<u32> {
    let format = tap_format(tap)?;
    let rate = format.mSampleRate;
    if !rate.is_finite() || !(8000.0..=192_000.0).contains(&rate) {
        return None;
    }
    return Some(rate.round() as u32);
}

fn key(name: &CStr) -> Retained<NSString> {
    return NSString::from_str(&name.to_string_lossy());
}

fn object(value: Retained<impl objc2::Message>) -> Retained<AnyObject> {
    return unsafe { Retained::cast_unchecked(value) };
}

fn create_aggregate(tap_uid: &str) -> Result<AudioObjectID, SourceError> {
    let sub_keys = [
        key(kAudioSubTapUIDKey),
        key(kAudioSubTapDriftCompensationKey),
        key(kAudioSubTapDriftCompensationQualityKey),
    ];
    let sub_key_refs: [&NSString; 3] = [&sub_keys[0], &sub_keys[1], &sub_keys[2]];
    let sub_tap = NSDictionary::<NSString, AnyObject>::from_retained_objects(
        &sub_key_refs,
        &[
            object(NSString::from_str(tap_uid)),
            object(NSNumber::new_bool(true)),
            object(NSNumber::new_u32(
                kAudioAggregateDriftCompensationMediumQuality,
            )),
        ],
    );
    let taps = NSArray::from_retained_slice(&[sub_tap]);
    let unique = format!(
        "io.github.belhetile.livewall.system-audio.{}-{}",
        std::process::id(),
        NEXT_AGGREGATE.fetch_add(1, Ordering::Relaxed)
    );
    let keys = [
        key(kAudioAggregateDeviceNameKey),
        key(kAudioAggregateDeviceUIDKey),
        key(kAudioAggregateDeviceIsPrivateKey),
        key(kAudioAggregateDeviceTapAutoStartKey),
        key(kAudioAggregateDeviceTapListKey),
    ];
    let key_refs: [&NSString; 5] = [&keys[0], &keys[1], &keys[2], &keys[3], &keys[4]];
    let description = NSDictionary::<NSString, AnyObject>::from_retained_objects(
        &key_refs,
        &[
            object(NSString::from_str("LiveWall system audio")),
            object(NSString::from_str(&unique)),
            object(NSNumber::new_bool(true)),
            object(NSNumber::new_bool(false)),
            object(taps),
        ],
    );
    let bridged: &objc2_core_foundation::CFDictionary =
        unsafe { &*ptr::from_ref(&*description).cast() };
    let mut aggregate: AudioObjectID = kAudioObjectUnknown;
    let status =
        unsafe { AudioHardwareCreateAggregateDevice(bridged, NonNull::from(&mut aggregate)) };
    if status != 0 || aggregate == kAudioObjectUnknown {
        return Err(SourceError::Failed(format!(
            "AudioHardwareCreateAggregateDevice failed ({status})"
        )));
    }
    return Ok(aggregate);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_version_gate_is_clear() {
        assert!(system_supports_taps(), "this Mac runs macOS 14.2 or later");
    }

    #[test]
    #[ignore = "creates a real system audio tap; may show the macOS audio recording prompt"]
    fn real_tap_starts_and_stops() {
        let mut source = TapSource::new();
        let ring = Arc::new(StereoRing::new());
        let rate = source.start(Arc::clone(&ring)).expect("real tap start");
        assert!(rate >= 8000);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(ring.callbacks() > 0, "no audio callbacks arrived");
        source.stop();
        let mut out = Vec::new();
        assert_eq!(ring.pull(&mut out), 0);
    }
}
