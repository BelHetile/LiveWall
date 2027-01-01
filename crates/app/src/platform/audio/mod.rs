mod pump;
mod ring;
mod tap;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use scene::AudioSpectrumSnapshot;

pub use pump::CaptureStatus;
use pump::{AudioSource, Pump};
use tap::TapSource;

const JOIN_LIMIT: Duration = Duration::from_secs(1);
const JOIN_POLL: Duration = Duration::from_millis(5);

struct Shared {
    demand: AtomicBool,
    quit: AtomicBool,
    wake: Mutex<()>,
    signal: Condvar,
    status: Mutex<CaptureStatus>,
    #[cfg(test)]
    wakeups: std::sync::atomic::AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    return match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
}

pub struct AudioCapture {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl AudioCapture {
    pub fn new(callback: impl FnMut(AudioSpectrumSnapshot) + Send + 'static) -> Self {
        return Self::with_source(TapSource::new(), callback);
    }

    fn with_source<S: AudioSource + 'static>(
        source: S,
        callback: impl FnMut(AudioSpectrumSnapshot) + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            demand: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            wake: Mutex::new(()),
            signal: Condvar::new(),
            status: Mutex::new(CaptureStatus::Stopped),
            #[cfg(test)]
            wakeups: std::sync::atomic::AtomicU64::new(0),
        });
        let mut pump = Pump::new(source, Box::new(callback));
        let thread_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("livewall-audio-pump".into())
            .spawn(move || {
                let start = Instant::now();
                loop {
                    #[cfg(test)]
                    thread_shared.wakeups.fetch_add(1, Ordering::Relaxed);
                    if thread_shared.quit.load(Ordering::Acquire) {
                        break;
                    }
                    let demand = thread_shared.demand.load(Ordering::Acquire);
                    let now = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let wait = pump.tick(demand, now);
                    let status = pump.status().clone();
                    let mut slot = lock(&thread_shared.status);
                    if *slot != status {
                        *slot = status;
                    }
                    drop(slot);
                    let guard = lock(&thread_shared.wake);
                    if thread_shared.quit.load(Ordering::Acquire) {
                        break;
                    }
                    if thread_shared.demand.load(Ordering::Acquire) != demand {
                        continue;
                    }
                    if let Some(timeout) = wait {
                        drop(thread_shared.signal.wait_timeout(guard, timeout));
                    } else {
                        drop(thread_shared.signal.wait(guard));
                    }
                }
                pump.shutdown();
            })
            .expect("spawn audio pump thread");
        return Self {
            shared,
            thread: Some(thread),
        };
    }

    pub fn set_demand(&self, on: bool) {
        if self.shared.demand.load(Ordering::Acquire) == on {
            return;
        }
        {
            let _guard = lock(&self.shared.wake);
            self.shared.demand.store(on, Ordering::Release);
        }
        self.shared.signal.notify_all();
    }

    pub fn demand(&self) -> bool {
        return self.shared.demand.load(Ordering::Acquire);
    }

    pub fn status(&self) -> CaptureStatus {
        return lock(&self.shared.status).clone();
    }

    #[cfg(test)]
    fn wakeups(&self) -> u64 {
        return self.shared.wakeups.load(Ordering::Relaxed);
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        {
            let _guard = lock(&self.shared.wake);
            self.shared.quit.store(true, Ordering::Release);
        }
        self.shared.signal.notify_all();
        let Some(thread) = self.thread.take() else {
            return;
        };
        let deadline = Instant::now() + JOIN_LIMIT;
        while !thread.is_finished() && Instant::now() < deadline {
            thread::sleep(JOIN_POLL);
        }
        if thread.is_finished() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
pub(crate) mod test_source {
    use std::sync::{Arc, Mutex};

    use super::pump::{AudioSource, SourceError, SourceEvents};

    #[derive(Default)]
    pub struct FakeState {
        pub history: Vec<&'static str>,
        pub start_result: Option<Result<u32, SourceError>>,
        pub events: SourceEvents,
    }

    #[derive(Clone)]
    pub struct FakeSource(pub Arc<Mutex<FakeState>>);

    impl FakeSource {
        pub fn new() -> (Self, Arc<Mutex<FakeState>>) {
            let state = Arc::new(Mutex::new(FakeState {
                start_result: Some(Ok(48_000)),
                ..FakeState::default()
            }));
            return (Self(Arc::clone(&state)), state);
        }

        pub fn history(state: &Mutex<FakeState>) -> Vec<&'static str> {
            return state.lock().expect("state lock").history.clone();
        }
    }

    impl AudioSource for FakeSource {
        fn start(&mut self, _ring: Arc<super::ring::StereoRing>) -> Result<u32, SourceError> {
            let mut state = self.0.lock().expect("state lock");
            state.history.push("start");
            return state.start_result.clone().unwrap_or(Ok(48_000));
        }

        fn stop(&mut self) {
            self.0.lock().expect("state lock").history.push("stop");
        }

        fn poll(&mut self, _now_ms: u64) -> SourceEvents {
            return std::mem::take(&mut self.0.lock().expect("state lock").events);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp)]
    use super::test_source::{FakeSource, FakeState};
    use super::*;
    use std::sync::Mutex;
    use std::sync::mpsc;

    #[test]
    fn thread_only_emits_while_demand_is_on_and_stops_the_source_after_grace() {
        let (source, state) = FakeSource::new();
        let (tx, rx) = mpsc::channel::<AudioSpectrumSnapshot>();
        let capture = AudioCapture::with_source(source, move |snapshot| {
            let _ = tx.send(snapshot);
        });
        assert!(!capture.demand());
        assert_eq!(capture.status(), CaptureStatus::Stopped);
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
        assert!(FakeSource::history(&state).is_empty());

        capture.set_demand(true);
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        assert_eq!(
            capture.status(),
            CaptureStatus::Running {
                sample_rate: 48_000
            }
        );
        let next = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("second snapshot");
        assert_eq!(next.peak, 0.0);
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_ok());

        capture.set_demand(false);
        while rx.recv_timeout(Duration::from_millis(50)).is_ok() {}
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if FakeSource::history(&state) == vec!["start", "stop"] {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "source was not stopped after demand ended"
            );
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(capture.status(), CaptureStatus::Stopped);
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());

        drop(capture);
        assert_eq!(FakeSource::history(&state), vec!["start", "stop"]);
    }

    #[test]
    fn dropping_the_capture_while_demand_is_on_stops_the_source_and_joins() {
        let (source, state) = FakeSource::new();
        let capture = AudioCapture::with_source(source, |_| {});
        capture.set_demand(true);
        let deadline = Instant::now() + Duration::from_secs(2);
        while FakeSource::history(&state).is_empty() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        drop(capture);
        let deadline = Instant::now() + Duration::from_secs(2);
        while FakeSource::history(&state) != vec!["start", "stop"] {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn set_demand_toggles_repeatedly_without_extra_starts() {
        let (source, state) = FakeSource::new();
        let capture = AudioCapture::with_source(source, |_| {});
        capture.set_demand(true);
        capture.set_demand(true);
        capture.set_demand(false);
        capture.set_demand(true);
        thread::sleep(Duration::from_millis(80));
        drop(capture);
        assert_eq!(FakeSource::history(&state), vec!["start", "stop"]);
        let _: &Mutex<FakeState> = &state;
    }

    #[test]
    fn pump_thread_sleeps_until_notified_without_demand() {
        let (source, state) = FakeSource::new();
        let capture = AudioCapture::with_source(source, |_| {});
        let deadline = Instant::now() + Duration::from_secs(2);
        while capture.wakeups() == 0 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        let before = capture.wakeups();
        thread::sleep(Duration::from_millis(700));
        assert_eq!(capture.wakeups(), before, "pump thread woke without demand");
        capture.set_demand(true);
        let deadline = Instant::now() + Duration::from_secs(2);
        while FakeSource::history(&state) != vec!["start"] {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(capture.wakeups() > before);
        drop(capture);
    }
}
