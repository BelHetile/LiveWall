use std::ffi::{CStr, c_void};
use std::process::{Command, ExitCode, Stdio};
use std::ptr::NonNull;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_audio::{
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop,
    AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice,
    AudioHardwareDestroyProcessTap, AudioObjectGetPropertyData, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertySelector, CATapDescription, kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey,
    kAudioDevicePropertyDeviceIsAlive, kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey, kAudioTapPropertyFormat,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp};
use objc2_core_foundation::{CFDictionary, CFString};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use scene::spectrum::{Analyzer, Levels};

const NAME: &str = "LiveWall";
const PERMISSIONS: &CStr = c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC";
const RECORDING: &str = "kTCCServiceAudioCapture";
const UNANSWERED: i32 = 2;
// The question may stay on the screen for long.
const QUICK_LOOKS: u32 = 30;
const SLOWER: u32 = 10;
pub const QUESTION: &str = "--may-record-sound";
const SYSTEM: AudioObjectID = 1;
const KEPT: usize = 32_768;
const CHECK: Duration = Duration::from_secs(2);
const FRESH: Duration = Duration::from_millis(250);

static RECORDER: Mutex<Weak<Recorder>> = Mutex::new(Weak::new());

#[derive(Default)]
struct Tape {
    frames: Vec<[f32; 2]>,
    next: usize,
    rate: f32,
    heard: Option<Instant>,
}

type Shared = Arc<Mutex<Tape>>;

// One recording serves everything that listens and ends with its last listener.
struct Recorder {
    tape: Shared,
    stop: Sender<()>,
}

pub struct Ear {
    recorder: Arc<Recorder>,
    analyzer: Analyzer,
    rate: f32,
    frames: Vec<[f32; 2]>,
}

struct Session {
    tap: AudioObjectID,
    device: AudioObjectID,
    process: AudioDeviceIOProcID,
    // The callback reads it until `process` is destroyed.
    _tape: Shared,
}

impl Tape {
    fn record(&mut self, frames: impl Iterator<Item = [f32; 2]>) {
        self.frames.resize(KEPT, [0.0; 2]);
        for frame in frames {
            self.frames[self.next] = frame;
            self.next = (self.next + 1) % KEPT;
        }
        self.heard = Some(Instant::now());
    }

    // Nothing is delivered while nothing plays, so an old recording means silence.
    fn copy(&self, count: usize, out: &mut Vec<[f32; 2]>) {
        out.clear();
        if self.frames.len() == KEPT && self.heard.is_some_and(|heard| heard.elapsed() < FRESH) {
            let start = self.next + KEPT - count.min(KEPT);
            out.extend((start..self.next + KEPT).map(|index| self.frames[index % KEPT]));
        }
    }
}

impl Recorder {
    fn shared() -> Option<Arc<Self>> {
        if crate::staging_active() {
            return None;
        }
        let mut known = RECORDER.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(recorder) = known.upgrade() {
            return Some(recorder);
        }
        let (stop, stopped) = channel();
        let recorder = Arc::new(Self { tape: Shared::default(), stop });
        let tape = Arc::clone(&recorder.tape);
        let body = move || run(&tape, &stopped);
        if let Err(error) = std::thread::Builder::new().name("sound".to_string()).spawn(body) {
            tracing::warn!(%error, "cannot listen to the sound of the computer");
        }
        *known = Arc::downgrade(&recorder);
        return Some(recorder);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

impl Ear {
    pub fn open() -> Option<Self> {
        let recorder = Recorder::shared()?;
        let analyzer = Analyzer::new(0.0);
        return Some(Self { recorder, analyzer, rate: 0.0, frames: Vec::new() });
    }

    pub fn levels(&mut self, seconds: f32) -> &Levels {
        let mut rate = self.rate;
        if let Ok(tape) = self.recorder.tape.lock() {
            rate = tape.rate;
            tape.copy(if (rate - self.rate).abs() < 1.0 { self.analyzer.size() } else { 0 }, &mut self.frames);
        }
        if (rate - self.rate).abs() >= 1.0 {
            self.rate = rate;
            self.analyzer = Analyzer::new(rate);
        }
        return self.analyzer.hear(&self.frames, seconds);
    }
}

type Preflight = unsafe extern "C" fn(&CFString, Option<&CFDictionary>) -> isize;

// Whether the user lets LiveWall record sound. macOS has no public question for it, and none is needed to record.
fn permission() -> Option<isize> {
    if crate::staging_active() {
        return None;
    }
    unsafe {
        let handle = libc::dlopen(PERMISSIONS.as_ptr(), libc::RTLD_LAZY);
        let ask = if handle.is_null() { handle } else { libc::dlsym(handle, c"TCCAccessPreflight".as_ptr()) };
        let ask = (!ask.is_null()).then(|| std::mem::transmute::<*mut c_void, Preflight>(ask));
        return ask.map(|ask| ask(&CFString::from_static_str(RECORDING), None));
    }
}

// A process keeps the first answer it gets, so a new one has to look whether the user has answered meanwhile.
pub fn answer() -> ExitCode {
    return ExitCode::from(permission().and_then(|answer| u8::try_from(answer).ok()).unwrap_or(u8::MAX));
}

fn is_unanswered() -> bool {
    if crate::staging_active() {
        return false;
    }
    let Ok(program) = std::env::current_exe() else { return false };
    let mut look = Command::new(program);
    look.arg(QUESTION).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    return look.status().is_ok_and(|status| status.code() == Some(UNANSWERED));
}

// The recording belongs to the output it was made for, and one begun before the user allowed it may stay silent.
fn run(tape: &Shared, stopped: &Receiver<()>) {
    if crate::staging_active() {
        return;
    }
    let (mut told, mut looks) = (false, 0u32);
    let mut unanswered = permission() == Some(UNANSWERED as isize);
    loop {
        let output = default_output();
        tracing::info!(?output, unanswered, "listening to the sound of the computer");
        let session = Session::open(tape);
        if let Err(problem) = &session
            && !std::mem::replace(&mut told, true)
        {
            tracing::warn!(%problem, "cannot listen to the sound of the computer");
        }
        loop {
            match stopped.recv_timeout(CHECK) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout)
                    if default_output() != output || session.as_ref().is_ok_and(Session::ended) =>
                {
                    break;
                }
                Err(RecvTimeoutError::Timeout) if unanswered => {
                    looks += 1;
                    if looks > QUICK_LOOKS && !looks.is_multiple_of(SLOWER) {
                        continue;
                    }
                    unanswered = is_unanswered();
                    if !unanswered {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn read<T: Copy>(object: AudioObjectID, selector: AudioObjectPropertySelector, mut value: T) -> Option<T> {
    let mut address = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut size = u32::try_from(size_of::<T>()).ok()?;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    return (status == 0).then_some(value);
}

fn default_output() -> Option<AudioObjectID> {
    return read(SYSTEM, kAudioHardwarePropertyDefaultOutputDevice, 0);
}

fn note(entries: &[(&CStr, &AnyObject)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<Retained<NSString>> =
        entries.iter().map(|(key, _)| NSString::from_str(&key.to_string_lossy())).collect();
    let keys: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
    let values: Vec<&AnyObject> = entries.iter().map(|(_, value)| *value).collect();
    return NSDictionary::from_slices(&keys, &values);
}

fn checked(status: i32, step: &str) -> Result<(), String> {
    return if status == 0 { Ok(()) } else { Err(format!("{step} failed with {status}")) };
}

unsafe extern "C-unwind" fn heard(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    let tape = unsafe { &*client.cast::<Mutex<Tape>>() };
    // This runs on the audio thread: a listener reading right now costs one buffer, waiting for it could cost a glitch.
    let Ok(mut tape) = tape.try_lock() else { return 0 };
    let count = unsafe { input.as_ref() }.mNumberBuffers as usize;
    let first = unsafe { (&raw const (*input.as_ptr()).mBuffers).cast::<AudioBuffer>() };
    let buffers = unsafe { std::slice::from_raw_parts(first, count) };
    let samples = |buffer: &AudioBuffer| {
        let length = buffer.mDataByteSize as usize / size_of::<f32>();
        return if buffer.mData.is_null() {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(buffer.mData.cast::<f32>().cast_const(), length) }
        };
    };
    match buffers {
        [both] if both.mNumberChannels >= 2 => {
            let frames = samples(both).chunks_exact(both.mNumberChannels as usize);
            tape.record(frames.map(|frame| [frame[0], frame[1]]));
        }
        [one] => tape.record(samples(one).iter().map(|sample| [*sample; 2])),
        [left, right, ..] => {
            tape.record(samples(left).iter().zip(samples(right)).map(|(left, right)| [*left, *right]));
        }
        [] => {}
    }
    return 0;
}

impl Session {
    fn open(tape: &Shared) -> Result<Self, String> {
        if crate::staging_active() {
            return Err("System sound capture is unavailable in staging.".into());
        }
        let nobody = NSArray::<NSNumber>::new();
        let tap =
            unsafe { CATapDescription::initStereoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &nobody) };
        let own = NSString::from_str(NAME);
        unsafe {
            tap.setName(&own);
            tap.setPrivate(true);
        }
        let mut session = Self { tap: 0, device: 0, process: None, _tape: Arc::clone(tape) };
        checked(unsafe { AudioHardwareCreateProcessTap(Some(&tap), &raw mut session.tap) }, "tapping the sound")?;

        let format = AudioStreamBasicDescription {
            mSampleRate: 0.0,
            mFormatID: 0,
            mFormatFlags: 0,
            mBytesPerPacket: 0,
            mFramesPerPacket: 0,
            mBytesPerFrame: 0,
            mChannelsPerFrame: 0,
            mBitsPerChannel: 0,
            mReserved: 0,
        };
        let format = read(session.tap, kAudioTapPropertyFormat, format).ok_or("the tap has no format")?;
        if format.mBitsPerChannel != 32 || format.mSampleRate <= 0.0 {
            return Err(format!("an unknown format of {} bits", format.mBitsPerChannel));
        }
        #[allow(clippy::cast_possible_truncation)]
        if let Ok(mut tape) = tape.lock() {
            tape.rate = format.mSampleRate as f32;
        }

        let (yes, id) = (NSNumber::new_bool(true), unsafe { tap.UUID() }.UUIDString());
        let part = note(&[(kAudioSubTapUIDKey, &id), (kAudioSubTapDriftCompensationKey, &yes)]);
        let sources = NSArray::from_slice(&[&*part]);
        let name = NSString::from_str(&format!("io.github.belhetile.livewall.{}", uuid::Uuid::new_v4()));
        let plan = note(&[
            (kAudioAggregateDeviceNameKey, &own),
            (kAudioAggregateDeviceUIDKey, &name),
            (kAudioAggregateDeviceIsPrivateKey, &yes),
            (kAudioAggregateDeviceTapAutoStartKey, &yes),
            (kAudioAggregateDeviceTapListKey, &sources),
        ]);
        let plan = unsafe { &*Retained::as_ptr(&plan).cast::<CFDictionary>() };
        let made = unsafe { AudioHardwareCreateAggregateDevice(plan, NonNull::from(&mut session.device)) };
        checked(made, "making a device for the tap")?;
        let client = Arc::as_ptr(tape).cast_mut().cast::<c_void>();
        let made = unsafe {
            AudioDeviceCreateIOProcID(session.device, Some(heard), client, NonNull::from(&mut session.process))
        };
        checked(made, "reading the tap")?;
        checked(unsafe { AudioDeviceStart(session.device, session.process) }, "starting the tap")?;
        return Ok(session);
    }
}

impl Session {
    /// The sound system forgets every recording when it is started again.
    fn ended(&self) -> bool {
        return read(self.device, kAudioDevicePropertyDeviceIsAlive, 0_u32) != Some(1);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            if self.process.is_some() {
                AudioDeviceStop(self.device, self.process);
                AudioDeviceDestroyIOProcID(self.device, self.process);
            }
            if self.device != 0 {
                AudioHardwareDestroyAggregateDevice(self.device);
            }
            if self.tap != 0 {
                AudioHardwareDestroyProcessTap(self.tap);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tape_gives_the_latest_frames_until_it_is_old() {
        let (mut tape, mut out) = (Tape::default(), Vec::new());
        tape.copy(4, &mut out);
        assert!(out.is_empty(), "nothing was recorded yet");
        let frame = |index: usize| [f32::from(u16::try_from(index).expect("index")), 0.5];
        tape.record((0..KEPT + 10).map(frame));
        tape.copy(3, &mut out);
        assert_eq!(out, [frame(KEPT + 7), frame(KEPT + 8), frame(KEPT + 9)]);
        tape.heard = Instant::now().checked_sub(FRESH * 2);
        tape.copy(3, &mut out);
        assert!(out.is_empty(), "the music has stopped");
    }

    #[test]
    #[ignore = "try"]
    fn try_restart() {
        let tape = Shared::default();
        let session = Session::open(&tape).expect("session");
        let look = |when: &str| {
            let heard = tape.lock().unwrap().heard.map(|at| at.elapsed());
            println!(
                "{when}: output {:?}, device {}, alive {:?}, ended {}, heard {heard:?}",
                default_output(),
                session.device,
                read(session.device, kAudioDevicePropertyDeviceIsAlive, 0_u32),
                session.ended()
            );
        };
        look("opened");
        std::thread::sleep(Duration::from_secs(2));
        look("after 2 s");
        if std::env::var_os("TRY_KILL").is_some() {
            println!("{:?}", Command::new("sudo").args(["-n", "killall", "coreaudiod"]).status());
            for _ in 0..8 {
                std::thread::sleep(Duration::from_secs(1));
                look("killed");
            }
            drop(session);
            let again = Session::open(&tape);
            println!("again {:?}", again.as_ref().err());
            std::thread::sleep(Duration::from_secs(2));
            println!("heard {:?}", tape.lock().unwrap().heard.map(|at| at.elapsed()));
        }
    }

    #[test]
    fn one_recording_serves_every_listener() {
        let (mut first, second) = (Ear::open().expect("native ear"), Ear::open().expect("native ear"));
        assert!(Arc::ptr_eq(&first.recorder, &second.recorder));
        assert!(first.levels(0.1).0.iter().all(|level| level.is_finite()));
        drop((first, second));
        assert!(RECORDER.lock().expect("recorder").upgrade().is_none(), "it ends with the last one");
    }
}
