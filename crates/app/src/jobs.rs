use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::ChildStderr;
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

pub const ESCALATION: Duration = Duration::from_secs(3);
const EVICT_AFTER: Duration = Duration::from_mins(10);

/// Terminal reports alone do not prove a queued/cancelled worker has left
/// its critical section. Count ownership from enqueue through actual task drop.
#[derive(Default)]
pub struct Flights(Arc<AtomicUsize>);

pub struct Flight(Arc<AtomicUsize>);

impl Flights {
    pub fn begin(&self) -> Flight {
        self.0.fetch_add(1, Ordering::AcqRel);
        Flight(Arc::clone(&self.0))
    }

    pub fn idle(&self) -> bool {
        self.0.load(Ordering::Acquire) == 0
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A stop and the handoff from asynchronous lookup to either download queue must not pass one another.
#[derive(Default)]
pub struct PendingDownloads(Mutex<PendingBatch>);

#[derive(Default)]
struct PendingBatch {
    generation: u64,
    wanted: usize,
    stopped: usize,
}

impl PendingDownloads {
    pub fn begin(&self) -> u64 {
        let mut batch = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        batch.wanted += 1;
        batch.generation
    }

    /// The lookups nobody has stopped.
    pub fn count(&self) -> usize {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).wanted
    }

    /// Even a stopped lookup may still be using local tools, such as Homebrew, until it actually returns.
    pub fn idle(&self) -> bool {
        let batch = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        batch.wanted == 0 && batch.stopped == 0
    }

    pub fn finish<T>(&self, generation: u64, enqueue: impl FnOnce() -> T) -> Option<T> {
        let mut batch = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if batch.generation != generation {
            batch.stopped -= 1;
            return None;
        }
        batch.wanted -= 1;
        Some(enqueue())
    }

    pub fn stop(&self, cancel: impl FnOnce()) {
        let mut batch = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        batch.generation = batch.generation.wrapping_add(1);
        batch.stopped += std::mem::take(&mut batch.wanted);
        cancel();
    }
}

pub trait Lifecycle: Clone + Send + 'static {
    fn queued() -> Self;
    fn cancelled() -> Self;
    fn is_queued(&self) -> bool;
    fn is_terminal(&self) -> bool;
}

struct Record<S> {
    state: S,
    generation: Arc<()>,
    cancel: Option<Arc<Notify>>,
    cancelled: bool,
}

pub struct Registry<K, S> {
    records: Arc<Mutex<BTreeMap<K, Record<S>>>>,
    handle: Handle,
}

impl<K, S> Clone for Registry<K, S> {
    fn clone(&self) -> Self {
        return Self { records: Arc::clone(&self.records), handle: self.handle.clone() };
    }
}

impl<K: Ord + Clone + Send + 'static, S: Lifecycle> Registry<K, S> {
    pub fn new(handle: Handle) -> Self {
        return Self { records: Arc::new(Mutex::new(BTreeMap::new())), handle };
    }

    pub fn insert(&self, key: K) -> bool {
        let Ok(mut records) = self.records.lock() else {
            return false;
        };
        if records.get(&key).is_some_and(|record| !record.state.is_terminal()) {
            return false;
        }
        records.insert(key, Record { state: S::queued(), generation: Arc::new(()), cancel: None, cancelled: false });
        return true;
    }

    pub fn status(&self, key: &K) -> Option<S> {
        return self.records.lock().ok()?.get(key).map(|record| record.state.clone());
    }

    pub fn is_idle(&self) -> bool {
        self.records.lock().is_ok_and(|records| records.values().all(|record| record.state.is_terminal()))
    }

    pub fn snapshot(&self) -> Vec<(K, S)> {
        let Ok(records) = self.records.lock() else {
            return Vec::new();
        };
        return records.iter().map(|(key, record)| (key.clone(), record.state.clone())).collect();
    }

    pub fn update(&self, key: &K, apply: impl FnOnce(&mut S)) {
        if let Ok(mut records) = self.records.lock()
            && let Some(record) = records.get_mut(key)
        {
            apply(&mut record.state);
        }
    }

    pub fn set_state(&self, key: &K, state: S) {
        self.update(key, |current| *current = state);
    }

    pub fn finish(&self, key: &K, state: S) {
        self.set_state(key, state);
        self.evict(key);
    }

    pub fn register_cancel(&self, key: &K, notify: Arc<Notify>) {
        if let Ok(mut records) = self.records.lock()
            && let Some(record) = records.get_mut(key)
        {
            // Cancellation can arrive after the queue check but before the worker hands
            // us its Notify. Preserve it as a permit for the worker's first wait.
            if record.cancelled {
                notify.notify_one();
            }
            record.cancel = Some(notify);
        }
    }

    pub fn take_cancelled(&self, key: &K) -> bool {
        let Ok(mut records) = self.records.lock() else {
            return true;
        };
        let Some(record) = records.get_mut(key) else {
            return true;
        };
        if record.cancelled {
            record.state = S::cancelled();
            return true;
        }
        // Asked for again after a cancel, the same work waits twice; the second turn finds it done.
        return !record.state.is_queued();
    }

    /// A completion posted to the main thread may race with cancellation.
    pub fn is_cancelled(&self, key: &K) -> bool {
        return self.records.lock().map_or(true, |records| records.get(key).is_none_or(|record| record.cancelled));
    }

    pub fn cancel(&self, key: &K) {
        let Ok(mut records) = self.records.lock() else {
            return;
        };
        let Some(record) = records.get_mut(key) else {
            return;
        };
        record.cancelled = true;
        if let Some(notify) = &record.cancel {
            notify.notify_one();
        }
        if record.state.is_queued() {
            record.state = S::cancelled();
            self.schedule_eviction(key.clone(), Arc::clone(&record.generation));
        }
    }

    pub fn evict(&self, key: &K) {
        if let Ok(records) = self.records.lock()
            && let Some(record) = records.get(key).filter(|record| record.state.is_terminal())
        {
            self.schedule_eviction(key.clone(), Arc::clone(&record.generation));
        }
    }

    fn schedule_eviction(&self, key: K, generation: Arc<()>) {
        let jobs = self.clone();
        self.handle.spawn(async move {
            tokio::time::sleep(EVICT_AFTER).await;
            jobs.evict_generation(&key, &generation);
        });
    }

    fn evict_generation(&self, key: &K, generation: &Arc<()>) {
        if let Ok(mut records) = self.records.lock()
            && records
                .get(key)
                .is_some_and(|record| Arc::ptr_eq(&record.generation, generation) && record.state.is_terminal())
        {
            records.remove(key);
        }
    }
}

// Helpers may write diagnostics for hours. Drain the pipe to prevent stalls, but keep
// only its tail: failure_reason needs the last useful line, not the whole job log.
const STDERR_TAIL: usize = 64 * 1024;

async fn stderr_tail(mut reader: impl AsyncRead + Unpin) -> String {
    let mut tail = VecDeque::new();
    let mut chunk = [0; 8192];
    loop {
        let n = match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let discard = (tail.len() + n).saturating_sub(STDERR_TAIL);
        tail.drain(..discard);
        tail.extend(&chunk[..n]);
    }
    String::from_utf8_lossy(tail.make_contiguous()).into_owned()
}

pub fn drain_stderr(handle: &Handle, stderr: Option<ChildStderr>) -> Option<JoinHandle<String>> {
    stderr.map(|stderr| handle.spawn(stderr_tail(stderr)))
}

pub async fn join_stderr(task: Option<JoinHandle<String>>) -> String {
    return match task {
        Some(task) => task.await.unwrap_or_default(),
        None => String::new(),
    };
}

pub fn failure_reason(stderr: &str, otherwise: &str) -> String {
    let last = stderr.lines().rev().map(str::trim).find(|line| !line.is_empty());
    return last.unwrap_or(otherwise).to_string();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, PartialEq, Eq)]
    enum State {
        Queued,
        Running,
        Cancelled,
    }

    impl Lifecycle for State {
        fn queued() -> Self {
            Self::Queued
        }
        fn cancelled() -> Self {
            Self::Cancelled
        }
        fn is_queued(&self) -> bool {
            *self == Self::Queued
        }
        fn is_terminal(&self) -> bool {
            *self == Self::Cancelled
        }
    }

    #[test]
    fn stopped_lookups_cannot_enqueue_or_consume_the_next_batch() {
        let pending = PendingDownloads::default();
        let link = pending.begin();
        let workshop = pending.begin();
        assert_eq!(pending.count(), 2);
        pending.stop(|| assert!(pending.0.try_lock().is_err(), "queue scan must exclude admissions"));
        pending.stop(|| {});
        assert_eq!(pending.count(), 0, "the library shows nothing that was stopped");
        assert!(!pending.idle(), "unwinding lookups still block storage moves and updates");
        let fresh = pending.begin();
        for old in [link, workshop] {
            assert_eq!(pending.finish(old, || panic!("stopped lookup enqueued")), None::<()>);
        }
        assert_eq!(pending.count(), 1);
        let id = pending.finish(fresh, || {
            assert!(pending.0.try_lock().is_err(), "admission must exclude a simultaneous stop");
            42
        });
        assert_eq!(id, Some(42));
        assert!(pending.count() == 0 && pending.idle());
    }

    #[tokio::test]
    async fn terminal_report_does_not_prove_queued_worker_has_exited() {
        let jobs = Registry::<u8, State>::new(Handle::current());
        let flights = Flights::default();
        assert!(jobs.is_idle() && flights.idle());
        assert!(jobs.insert(1));
        let first = flights.begin();
        assert!(!jobs.is_idle() && !flights.idle());
        jobs.cancel(&1);
        assert!(jobs.is_idle() && !flights.idle());
        let second = flights.begin();
        drop(first);
        assert!(!flights.idle());
        drop(second);
        assert!(jobs.is_idle() && flights.idle());
        assert!(jobs.insert(2));
        let staged = flights.begin();
        jobs.set_state(&2, State::Running);
        drop(staged);
        // Worker is done but its main-thread publication hasn't settled.
        assert!(flights.idle() && !jobs.is_idle());
        jobs.finish(&2, State::Cancelled);
        assert!(flights.idle() && jobs.is_idle());
    }

    #[tokio::test]
    async fn cancellation_between_queue_check_and_registration_reaches_worker() {
        let jobs = Registry::<u8, State>::new(Handle::current());
        assert!(jobs.insert(1));
        assert!(!jobs.take_cancelled(&1));
        jobs.set_state(&1, State::Running);
        jobs.cancel(&1);
        let notify = Arc::new(Notify::new());
        jobs.register_cancel(&1, Arc::clone(&notify));
        tokio::time::timeout(Duration::from_secs(1), notify.notified()).await.expect("stored cancellation");
    }

    #[tokio::test]
    async fn previous_eviction_does_not_remove_a_finished_retry() {
        let jobs = Registry::<u8, State>::new(Handle::current());
        let generation = || Arc::clone(&jobs.records.lock().expect("lock").get(&1).expect("record").generation);
        assert!(jobs.insert(1));
        let original = generation();
        jobs.finish(&1, State::Cancelled);
        assert!(jobs.insert(1));
        let retry = generation();
        jobs.finish(&1, State::Cancelled);
        // Run both timers' callbacks explicitly; no waiting or timing assumptions.
        jobs.evict_generation(&1, &original);
        assert!(matches!(jobs.status(&1), Some(State::Cancelled)));
        jobs.evict_generation(&1, &retry);
        assert!(jobs.status(&1).is_none());
    }

    #[tokio::test]
    async fn stderr_keeps_last_failure_even_after_large_or_non_utf8_output() {
        let mut bytes = vec![b'x'; 3 * STDERR_TAIL];
        bytes.extend_from_slice(b"\nprogress\xff\nlast error\n");
        let text = stderr_tail(bytes.as_slice()).await;
        assert!(text.len() <= STDERR_TAIL + 2, "one invalid byte expands to a replacement character");
        assert_eq!(failure_reason(&text, "helper failed"), "last error");
        assert_eq!(failure_reason("\n  \n", "helper failed"), "helper failed");
        assert!(text.contains("progress\u{fffd}"));
    }
}
