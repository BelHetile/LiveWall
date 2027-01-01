use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use scene::AudioSpectrumSnapshot;

use crate::app::{App, Event};
use crate::engine::Engine;
use crate::platform::audio::{AudioCapture, CaptureStatus};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    return match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
}

pub struct AudioInbox {
    slot: Mutex<Option<AudioSpectrumSnapshot>>,
    pending: AtomicBool,
}

impl AudioInbox {
    pub fn new() -> Self {
        return Self {
            slot: Mutex::new(None),
            pending: AtomicBool::new(false),
        };
    }

    pub fn publish(&self, snapshot: &AudioSpectrumSnapshot) -> bool {
        *lock(&self.slot) = Some(*snapshot);
        return !self.pending.swap(true, Ordering::AcqRel);
    }

    pub fn take(&self) -> Option<AudioSpectrumSnapshot> {
        let mut slot = lock(&self.slot);
        self.pending.store(false, Ordering::Release);
        return slot.take();
    }
}

pub struct AudioFeed {
    capture: Option<AudioCapture>,
    inbox: Arc<AudioInbox>,
    status: CaptureStatus,
    demand: bool,
    running: bool,
    silence_sent: bool,
}

impl AudioFeed {
    pub fn new() -> Self {
        return Self {
            capture: None,
            inbox: Arc::new(AudioInbox::new()),
            status: CaptureStatus::Stopped,
            demand: false,
            running: false,
            silence_sent: false,
        };
    }

    pub fn status(&self) -> &CaptureStatus {
        return &self.status;
    }

    fn start_capture(&mut self) {
        let inbox = Arc::clone(&self.inbox);
        let capture = AudioCapture::new(move |snapshot| {
            if inbox.publish(&snapshot) {
                crate::app::post(Event::AudioTick);
            }
        });
        self.capture = Some(capture);
    }

    pub fn sync_demand(&mut self, engine: &mut Engine, demand: bool) -> bool {
        if demand && !self.demand {
            self.silence_sent = false;
            self.running = false;
        }
        if demand && self.capture.is_none() {
            self.start_capture();
        }
        if let Some(capture) = &self.capture {
            capture.set_demand(demand);
        }
        if self.demand && !demand {
            if self.running || !self.silence_sent {
                engine.deliver_audio(&AudioSpectrumSnapshot::SILENT);
            }
            self.running = false;
            self.silence_sent = true;
        }
        self.demand = demand;
        return self.update_status();
    }

    pub fn tick(&mut self, engine: &mut Engine) -> bool {
        let snapshot = self.inbox.take();
        let status = match (&self.capture, self.demand) {
            (Some(capture), true) => capture.status(),
            _ => CaptureStatus::Stopped,
        };
        let changed = status != self.status;
        let running = matches!(status, CaptureStatus::Running { .. });
        self.status = status;
        if self.demand {
            if running {
                if let Some(snapshot) = snapshot {
                    engine.deliver_audio(&snapshot);
                    self.running = true;
                    self.silence_sent = false;
                }
            } else if !self.silence_sent {
                engine.deliver_audio(&AudioSpectrumSnapshot::SILENT);
                self.running = false;
                self.silence_sent = true;
            }
        }
        return changed;
    }

    fn update_status(&mut self) -> bool {
        let next = match (&self.capture, self.demand) {
            (Some(capture), true) => capture.status(),
            _ => CaptureStatus::Stopped,
        };
        if next == self.status {
            return false;
        }
        self.status = next;
        return true;
    }

    pub fn shutdown(&mut self) {
        self.capture = None;
        self.status = CaptureStatus::Stopped;
    }
}

impl App {
    pub(super) fn sync_audio_demand(&mut self) {
        let demand = self.settings.scenes.listen && self.engine.audio_demand();
        if self.audio.sync_demand(&mut self.engine, demand) {
            crate::ui::changed();
        }
        self.sync_media_demand();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp, clippy::cast_precision_loss)]
    use super::*;

    fn snapshot(peak: f32) -> AudioSpectrumSnapshot {
        let mut snapshot = AudioSpectrumSnapshot::SILENT;
        snapshot.peak = peak;
        snapshot.left_64[0] = peak;
        return snapshot;
    }

    #[test]
    fn the_inbox_keeps_only_the_latest_snapshot() {
        let inbox = AudioInbox::new();
        assert!(inbox.publish(&snapshot(0.1)));
        for step in 2..100 {
            assert!(!inbox.publish(&snapshot(step as f32 / 100.0)));
        }
        let latest = inbox.take().expect("pending snapshot");
        assert!((latest.peak - 0.99).abs() < 1e-6);
        assert_eq!(latest.left_64[0], 0.99);
        assert!(inbox.take().is_none());
    }

    #[test]
    fn publishing_after_a_take_wakes_once_again() {
        let inbox = AudioInbox::new();
        assert!(inbox.publish(&snapshot(0.2)));
        assert!(inbox.take().is_some());
        assert!(inbox.publish(&snapshot(0.3)));
        assert!(!inbox.publish(&snapshot(0.4)));
        let latest = inbox.take().expect("pending snapshot");
        assert!((latest.peak - 0.4).abs() < 1e-6);
        assert!(inbox.take().is_none());
    }

    #[test]
    fn a_slow_reader_never_sees_a_backlog() {
        let inbox = Arc::new(AudioInbox::new());
        let writer = Arc::clone(&inbox);
        let handle = std::thread::spawn(move || {
            for step in 1..=200 {
                let _ = writer.publish(&snapshot(step as f32 / 1000.0));
            }
        });
        handle.join().expect("writer");
        let latest = inbox.take().expect("latest snapshot");
        assert!((latest.peak - 0.2).abs() < 1e-6);
        assert!(inbox.take().is_none());
    }
}
