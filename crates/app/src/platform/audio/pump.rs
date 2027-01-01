use std::sync::Arc;
use std::time::Duration;

use scene::{AudioSpectrumSnapshot, SpectrumAnalyzer};

use super::ring::StereoRing;

pub const TICK_MS: u64 = 33;
pub const SILENCE_MS: u64 = 250;
pub const STALL_MS: u64 = 1_000;
pub const MAX_STALL_MS: u64 = 30_000;
pub const STOP_GRACE_MS: u64 = 300;
pub const DEVICE_DEBOUNCE_MS: u64 = 300;
pub const RETRY_MS: u64 = 2_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    Unavailable(String),
    Failed(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceEvents {
    pub device_changed: bool,
    pub sample_rate_changed: Option<u32>,
}

pub trait AudioSource: Send {
    fn start(&mut self, ring: Arc<StereoRing>) -> Result<u32, SourceError>;
    fn stop(&mut self);
    fn poll(&mut self, now_ms: u64) -> SourceEvents;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureStatus {
    Stopped,
    Running { sample_rate: u32 },
    Unavailable(String),
    Failed(String),
}

pub struct Pump<S: AudioSource> {
    source: S,
    ring: Arc<StereoRing>,
    analyzer: Option<SpectrumAnalyzer>,
    status: CaptureStatus,
    emit: Box<dyn FnMut(AudioSpectrumSnapshot) + Send>,
    demand: bool,
    running: bool,
    callbacks_seen: u64,
    last_callback_ms: u64,
    silent: bool,
    demand_off_ms: Option<u64>,
    retry_at_ms: Option<u64>,
    device_change_ms: Option<u64>,
    rebuild_at_ms: Option<u64>,
    stall_ms: u64,
    scratch: Vec<f32>,
}

impl<S: AudioSource> Pump<S> {
    pub fn new(source: S, emit: Box<dyn FnMut(AudioSpectrumSnapshot) + Send>) -> Self {
        return Self {
            source,
            ring: Arc::new(StereoRing::new()),
            analyzer: None,
            status: CaptureStatus::Stopped,
            emit,
            demand: false,
            running: false,
            callbacks_seen: 0,
            last_callback_ms: 0,
            silent: false,
            demand_off_ms: None,
            retry_at_ms: None,
            device_change_ms: None,
            rebuild_at_ms: None,
            stall_ms: STALL_MS,
            scratch: Vec::with_capacity(super::ring::RING_FRAMES * 2),
        };
    }

    pub fn status(&self) -> &CaptureStatus {
        return &self.status;
    }

    pub fn shutdown(&mut self) {
        if self.running {
            self.source.stop();
        }
        self.running = false;
        self.analyzer = None;
        self.rebuild_at_ms = None;
        self.device_change_ms = None;
        self.stall_ms = STALL_MS;
        self.ring.reset();
        self.status = CaptureStatus::Stopped;
    }

    pub fn tick(&mut self, demand: bool, now_ms: u64) -> Option<Duration> {
        if demand && !self.demand {
            self.demand_off_ms = None;
            self.retry_at_ms = None;
            self.stall_ms = STALL_MS;
        }
        if !demand && self.demand {
            self.demand_off_ms = Some(now_ms);
            self.rebuild_at_ms = None;
            self.device_change_ms = None;
        }
        self.demand = demand;

        if !demand {
            if self.running {
                let off = self.demand_off_ms.unwrap_or(now_ms);
                let elapsed = now_ms.saturating_sub(off);
                if elapsed < STOP_GRACE_MS {
                    let wait = (STOP_GRACE_MS - elapsed).max(1);
                    return Some(Duration::from_millis(wait));
                }
                self.source.stop();
                self.running = false;
                self.analyzer = None;
                self.silent = false;
                self.ring.reset();
            }
            self.status = CaptureStatus::Stopped;
            return None;
        }

        if !self.running {
            if self.retry_at_ms.is_none_or(|at| now_ms >= at) {
                self.try_start(now_ms);
            }
            if !self.running {
                self.emit(&AudioSpectrumSnapshot::SILENT);
                return Some(Duration::from_millis(TICK_MS));
            }
        }

        let events = self.source.poll(now_ms);
        if events.sample_rate_changed.is_some() {
            self.rebuild_at_ms.get_or_insert(now_ms);
        }
        if events.device_changed {
            self.device_change_ms = Some(now_ms);
        }
        if let Some(since) = self.device_change_ms
            && now_ms.saturating_sub(since) >= DEVICE_DEBOUNCE_MS
        {
            self.device_change_ms = None;
            self.rebuild_at_ms.get_or_insert(now_ms);
        }

        let callbacks = self.ring.callbacks();
        if callbacks != self.callbacks_seen {
            self.callbacks_seen = callbacks;
            self.last_callback_ms = now_ms;
            self.silent = false;
            self.stall_ms = STALL_MS;
        }
        let idle = now_ms.saturating_sub(self.last_callback_ms);
        if idle >= self.stall_ms {
            self.stall_ms = self.stall_ms.saturating_mul(2).min(MAX_STALL_MS);
            self.rebuild_at_ms.get_or_insert(now_ms);
        }
        if let Some(at) = self.rebuild_at_ms
            && now_ms >= at
        {
            self.rebuild(now_ms);
        }

        if !self.running {
            self.emit(&AudioSpectrumSnapshot::SILENT);
            return Some(Duration::from_millis(TICK_MS));
        }

        let idle = now_ms.saturating_sub(self.last_callback_ms);
        let snapshot = match &mut self.analyzer {
            Some(analyzer) => {
                if idle >= SILENCE_MS {
                    if !self.silent {
                        analyzer.clear();
                        self.silent = true;
                        self.ring.discard();
                    }
                    AudioSpectrumSnapshot::SILENT
                } else {
                    let frames = self.ring.pull(&mut self.scratch);
                    if frames > 0 {
                        analyzer.push_stereo(&self.scratch);
                    }
                    analyzer.compute_snapshot()
                }
            }
            None => AudioSpectrumSnapshot::SILENT,
        };
        self.emit(&snapshot);
        return Some(Duration::from_millis(TICK_MS));
    }

    fn emit(&mut self, snapshot: &AudioSpectrumSnapshot) {
        (self.emit)(*snapshot);
    }

    fn try_start(&mut self, now_ms: u64) {
        self.ring.reset();
        match self.source.start(Arc::clone(&self.ring)) {
            Ok(rate) => {
                let rate = if rate == 0 { 48_000 } else { rate };
                self.analyzer = Some(SpectrumAnalyzer::new(rate));
                self.running = true;
                self.callbacks_seen = self.ring.callbacks();
                self.last_callback_ms = now_ms;
                self.silent = false;
                self.retry_at_ms = None;
                self.rebuild_at_ms = None;
                self.device_change_ms = None;
                self.demand_off_ms = None;
                self.status = CaptureStatus::Running { sample_rate: rate };
            }
            Err(SourceError::Unavailable(reason)) => {
                self.running = false;
                self.analyzer = None;
                self.retry_at_ms = Some(u64::MAX);
                self.status = CaptureStatus::Unavailable(reason);
            }
            Err(SourceError::Failed(reason)) => {
                self.running = false;
                self.analyzer = None;
                self.retry_at_ms = Some(now_ms.saturating_add(RETRY_MS));
                self.status = CaptureStatus::Failed(reason);
            }
        }
    }

    fn rebuild(&mut self, now_ms: u64) {
        if self.running {
            self.source.stop();
        }
        self.running = false;
        self.analyzer = None;
        self.device_change_ms = None;
        self.rebuild_at_ms = None;
        self.silent = false;
        self.try_start(now_ms);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp, clippy::cast_precision_loss)]
    use super::*;
    use std::f32::consts::TAU;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeState {
        ring: Option<Arc<StereoRing>>,
        history: Vec<&'static str>,
        start_result: Option<Result<u32, SourceError>>,
        events: SourceEvents,
    }

    #[derive(Clone)]
    struct FakeSource(Arc<Mutex<FakeState>>);

    impl FakeSource {
        fn new(start_result: Result<u32, SourceError>) -> (Self, Arc<Mutex<FakeState>>) {
            let state = Arc::new(Mutex::new(FakeState {
                start_result: Some(start_result),
                ..FakeState::default()
            }));
            return (Self(Arc::clone(&state)), state);
        }

        fn feed(state: &Mutex<FakeState>, samples: &[f32]) {
            let ring = state
                .lock()
                .expect("state lock")
                .ring
                .clone()
                .expect("started");
            ring.mark_callback();
            ring.push_mono(samples);
        }

        fn history(state: &Mutex<FakeState>) -> Vec<&'static str> {
            return state.lock().expect("state lock").history.clone();
        }
    }

    impl AudioSource for FakeSource {
        fn start(&mut self, ring: Arc<StereoRing>) -> Result<u32, SourceError> {
            let mut state = self.0.lock().expect("state lock");
            state.history.push("start");
            let result = state.start_result.clone().unwrap_or(Ok(48_000));
            if result.is_ok() {
                state.ring = Some(ring);
            }
            return result;
        }

        fn stop(&mut self) {
            let mut state = self.0.lock().expect("state lock");
            state.history.push("stop");
            state.ring = None;
        }

        fn poll(&mut self, _now_ms: u64) -> SourceEvents {
            let mut state = self.0.lock().expect("state lock");
            return std::mem::take(&mut state.events);
        }
    }

    type Seen = Arc<Mutex<Vec<AudioSpectrumSnapshot>>>;

    fn pump(result: Result<u32, SourceError>) -> (Pump<FakeSource>, Arc<Mutex<FakeState>>, Seen) {
        let (source, state) = FakeSource::new(result);
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let pump = Pump::new(
            source,
            Box::new(move |snapshot| sink.lock().expect("seen lock").push(snapshot)),
        );
        return (pump, state, seen);
    }

    fn snapshot_count(seen: &Seen) -> usize {
        return seen.lock().expect("seen lock").len();
    }

    fn last(seen: &Seen) -> AudioSpectrumSnapshot {
        return *seen.lock().expect("seen lock").last().expect("a snapshot");
    }

    fn sine(frames: usize) -> Vec<f32> {
        return (0..frames)
            .map(|n| (TAU * 1000.0 * n as f32 / 48_000.0).sin() * 0.8)
            .collect();
    }

    #[test]
    fn nothing_is_emitted_or_started_without_demand() {
        let (mut pump, state, seen) = pump(Ok(48_000));
        for now in [0u64, 33, 66, 1_000] {
            assert_eq!(pump.tick(false, now), None);
        }
        assert_eq!(snapshot_count(&seen), 0);
        assert!(FakeSource::history(&state).is_empty());
        assert_eq!(pump.status(), &CaptureStatus::Stopped);
    }

    #[test]
    fn demand_starts_the_source_and_emits_thirty_snapshots_per_second() {
        let (mut pump, state, seen) = pump(Ok(48_000));
        assert_eq!(pump.tick(true, 0), Some(Duration::from_millis(TICK_MS)));
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        assert_eq!(
            pump.status(),
            &CaptureStatus::Running {
                sample_rate: 48_000
            }
        );
        assert_eq!(snapshot_count(&seen), 1);
        assert_eq!(last(&seen).peak, 0.0);

        FakeSource::feed(&state, &sine(1600));
        pump.tick(true, 33);
        assert!(
            last(&seen).peak > 0.9,
            "expected a loud sine, got {}",
            last(&seen).peak
        );
        assert_eq!(snapshot_count(&seen), 2);
    }

    #[test]
    fn demand_off_stops_emitting_at_once_and_tears_down_shortly_after() {
        let (mut pump, state, seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        FakeSource::feed(&state, &sine(1600));
        pump.tick(true, 33);
        let emitted = snapshot_count(&seen);

        pump.tick(false, 40);
        assert_eq!(
            snapshot_count(&seen),
            emitted,
            "no snapshots while demand is off"
        );
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        assert_eq!(
            pump.tick(false, 40 + STOP_GRACE_MS - 1),
            Some(Duration::from_millis(1))
        );
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        assert_eq!(pump.tick(false, 40 + STOP_GRACE_MS), None);
        assert_eq!(FakeSource::history(&state), vec!["start", "stop"]);
        assert_eq!(pump.status(), &CaptureStatus::Stopped);
        assert_eq!(snapshot_count(&seen), emitted);
    }

    #[test]
    fn demand_returning_during_the_grace_keeps_the_tap_alive() {
        let (mut pump, state, _seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        pump.tick(false, 40);
        pump.tick(true, 100);
        pump.tick(true, 434);
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        assert_eq!(
            pump.status(),
            &CaptureStatus::Running {
                sample_rate: 48_000
            }
        );
    }

    #[test]
    fn grace_counts_from_when_demand_ended() {
        let (mut pump, state, _seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        pump.tick(false, 40);
        assert_eq!(pump.tick(false, 200), Some(Duration::from_millis(140)));
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        assert_eq!(pump.tick(false, 339), Some(Duration::from_millis(1)));
        assert_eq!(pump.tick(false, 340), None);
        assert_eq!(FakeSource::history(&state), vec!["start", "stop"]);
        assert_eq!(pump.tick(false, 500), None);
    }

    #[test]
    fn silence_after_no_callbacks_and_recovery_when_they_return() {
        let (mut pump, state, seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        FakeSource::feed(&state, &sine(1600));
        pump.tick(true, 33);
        assert!(last(&seen).peak > 0.9);

        for now in [66u64, 100, 150, 200, 250, 280] {
            pump.tick(true, now);
        }
        assert!(last(&seen).peak > 0.9, "still within the silence window");
        pump.tick(true, 33 + SILENCE_MS);
        assert_eq!(last(&seen).peak, 0.0);
        assert_eq!(last(&seen).left_64, [0.0; 64]);

        FakeSource::feed(&state, &sine(1600));
        pump.tick(true, 33 + SILENCE_MS + 33);
        assert!(last(&seen).peak > 0.9, "callbacks return the spectrum");
        assert_eq!(FakeSource::history(&state), vec!["start"]);
    }

    #[test]
    fn silence_between_snapshot_ticks_is_analysed_as_audio_only_when_frames_arrive() {
        let (mut pump, state, seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        FakeSource::feed(&state, &sine(1600));
        pump.tick(true, 33);
        let loud = last(&seen).left_64;
        pump.tick(true, 66);
        assert_eq!(
            last(&seen).left_64,
            loud,
            "no new frames repeats the last window"
        );
        FakeSource::feed(&state, &vec![0.0; 1600]);
        pump.tick(true, 99);
        assert_eq!(last(&seen).peak, 0.0);
    }

    #[test]
    fn a_stall_rebuilds_the_source_and_resets_the_analyzer() {
        let (mut pump, state, seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        FakeSource::feed(&state, &sine(1600));
        pump.tick(true, 33);
        assert!(last(&seen).peak > 0.9);

        pump.tick(true, 33 + STALL_MS - 1);
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        pump.tick(true, 33 + STALL_MS);
        assert_eq!(FakeSource::history(&state), vec!["start", "stop", "start"]);
        assert_eq!(last(&seen).peak, 0.0);
        assert_eq!(
            pump.status(),
            &CaptureStatus::Running {
                sample_rate: 48_000
            }
        );

        FakeSource::feed(&state, &sine(1600));
        pump.tick(true, 33 + STALL_MS + 33);
        assert!(last(&seen).peak > 0.9);
    }

    #[test]
    fn device_changes_rebuild_after_a_short_debounce() {
        let (mut pump, state, _seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        FakeSource::feed(&state, &sine(1600));
        state.lock().expect("state lock").events.device_changed = true;
        pump.tick(true, 100);
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        pump.tick(true, 100 + DEVICE_DEBOUNCE_MS - 1);
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        pump.tick(true, 100 + DEVICE_DEBOUNCE_MS);
        assert_eq!(FakeSource::history(&state), vec!["start", "stop", "start"]);
    }

    #[test]
    fn repeated_device_changes_restart_the_debounce() {
        let (mut pump, state, _seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        FakeSource::feed(&state, &sine(1600));
        {
            let mut guard = state.lock().expect("state lock");
            guard.events.device_changed = true;
        }
        pump.tick(true, 100);
        pump.tick(true, 250);
        state.lock().expect("state lock").events.device_changed = true;
        pump.tick(true, 400);
        pump.tick(true, 699);
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        pump.tick(true, 700);
        assert_eq!(FakeSource::history(&state), vec!["start", "stop", "start"]);
    }

    #[test]
    fn sample_rate_changes_rebuild_immediately_with_a_new_analyzer_rate() {
        let (mut pump, state, _seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        FakeSource::feed(&state, &sine(1600));
        state.lock().expect("state lock").start_result = Some(Ok(44_100));
        state.lock().expect("state lock").events.sample_rate_changed = Some(44_100);
        pump.tick(true, 33);
        assert_eq!(FakeSource::history(&state), vec!["start", "stop", "start"]);
        assert_eq!(
            pump.status(),
            &CaptureStatus::Running {
                sample_rate: 44_100
            }
        );
        assert_eq!(
            pump.analyzer.as_ref().map(SpectrumAnalyzer::sample_rate),
            Some(44_100)
        );
    }

    #[test]
    fn a_failed_start_emits_zeros_and_retries_with_backoff() {
        let (mut pump, state, seen) = pump(Err(SourceError::Failed("tap failed".into())));
        pump.tick(true, 0);
        assert_eq!(pump.status(), &CaptureStatus::Failed("tap failed".into()));
        assert_eq!(snapshot_count(&seen), 1);
        assert_eq!(last(&seen).peak, 0.0);
        assert_eq!(FakeSource::history(&state), vec!["start"]);

        pump.tick(true, 100);
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        pump.tick(true, RETRY_MS - 1);
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        pump.tick(true, RETRY_MS);
        assert_eq!(FakeSource::history(&state), vec!["start", "start"]);
        assert_eq!(snapshot_count(&seen), 4);

        state.lock().expect("state lock").start_result = Some(Ok(48_000));
        pump.tick(true, 2 * RETRY_MS);
        assert_eq!(
            pump.status(),
            &CaptureStatus::Running {
                sample_rate: 48_000
            }
        );
        assert_eq!(FakeSource::history(&state), vec!["start", "start", "start"]);
        FakeSource::feed(&state, &sine(1600));
        pump.tick(true, 2 * RETRY_MS + 33);
        assert!(last(&seen).peak > 0.9);
    }

    #[test]
    fn an_unsupported_system_is_reported_unavailable_without_retrying() {
        let (mut pump, state, seen) = pump(Err(SourceError::Unavailable(
            "system audio capture needs macOS 14.2 or later".into(),
        )));
        pump.tick(true, 0);
        assert_eq!(
            pump.status(),
            &CaptureStatus::Unavailable("system audio capture needs macOS 14.2 or later".into())
        );
        for now in [33u64, 1000, 10_000, 60_000] {
            pump.tick(true, now);
        }
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        assert_eq!(snapshot_count(&seen), 5);
        assert!(
            seen.lock()
                .expect("seen lock")
                .iter()
                .all(|s| s.peak == 0.0)
        );

        pump.tick(false, 60_033);
        assert_eq!(pump.status(), &CaptureStatus::Stopped);
        assert_eq!(snapshot_count(&seen), 5);
    }

    #[test]
    fn failure_while_demand_is_off_does_not_leak_a_running_source() {
        let (mut pump, state, _seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        pump.tick(false, 10);
        pump.tick(true, 20);
        assert_eq!(FakeSource::history(&state), vec!["start"]);
        pump.shutdown();
        assert_eq!(FakeSource::history(&state), vec!["start", "stop"]);
        assert_eq!(pump.status(), &CaptureStatus::Stopped);
    }

    #[test]
    fn rebuild_failure_falls_back_to_backoff_and_zeros() {
        let (mut pump, state, seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        FakeSource::feed(&state, &sine(1600));
        pump.tick(true, 33);
        state.lock().expect("state lock").start_result =
            Some(Err(SourceError::Failed("gone".into())));
        state.lock().expect("state lock").events.sample_rate_changed = Some(44_100);
        pump.tick(true, 66);
        assert_eq!(FakeSource::history(&state), vec!["start", "stop", "start"]);
        assert_eq!(pump.status(), &CaptureStatus::Failed("gone".into()));
        assert_eq!(last(&seen).peak, 0.0);
    }

    #[test]
    fn stalls_back_off_to_thirty_seconds_and_reset_after_a_callback() {
        let (mut pump, state, _seen) = pump(Ok(48_000));
        pump.tick(true, 0);
        let mut expected = vec!["start"];
        let mut delay = STALL_MS;
        let mut now = 0u64;
        for _ in 0..8 {
            now += delay - 1;
            pump.tick(true, now);
            assert_eq!(FakeSource::history(&state), expected);
            now += 1;
            pump.tick(true, now);
            expected.extend(["stop", "start"]);
            assert_eq!(FakeSource::history(&state), expected);
            delay = (delay * 2).min(MAX_STALL_MS);
        }
        FakeSource::feed(&state, &sine(1600));
        let callback_at = now + 33;
        pump.tick(true, callback_at);
        pump.tick(true, callback_at + STALL_MS - 1);
        assert_eq!(FakeSource::history(&state), expected);
        pump.tick(true, callback_at + STALL_MS);
        expected.extend(["stop", "start"]);
        assert_eq!(FakeSource::history(&state), expected);
    }
}
