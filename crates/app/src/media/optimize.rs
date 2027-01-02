use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Serialize;
use tokio::runtime::Handle;
use tokio::sync::{Notify, OnceCell, mpsc};

use crate::app::{Event, post};
use crate::jobs::{Lifecycle, Registry};
use crate::media::plan::{self, GifPlan, Route, Source, Target};
use crate::media::probe::{self, Probe};
use crate::media::transaction::{Intent, Staged};
use crate::media::{TranscodeError, apple, ffmpeg};
use crate::model::{ItemId, ItemKind};

const INTERRUPTED: &str = "the conversion was interrupted";

#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    Queued,
    Running { percent: f64, speed: Option<f64> },
    Done { path: String },
    Failed { reason: String },
    Cancelled,
}

impl Lifecycle for JobState {
    fn queued() -> Self {
        return JobState::Queued;
    }

    fn cancelled() -> Self {
        return JobState::Cancelled;
    }

    fn is_queued(&self) -> bool {
        return matches!(self, JobState::Queued);
    }

    fn is_terminal(&self) -> bool {
        return matches!(self, JobState::Done { .. } | JobState::Failed { .. } | JobState::Cancelled);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobReport {
    pub id: String,
    pub state: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl JobReport {
    fn new(id: ItemId, state: Phase) -> Self {
        return Self { id: id.to_string(), state, percent: None, speed: None, path: None, reason: None };
    }
}

impl JobState {
    pub fn report(&self, id: ItemId) -> JobReport {
        return match self {
            JobState::Queued => JobReport::new(id, Phase::Queued),
            JobState::Running { percent, speed } => {
                JobReport { percent: Some(*percent), speed: *speed, ..JobReport::new(id, Phase::Running) }
            }
            JobState::Done { path } => {
                JobReport { percent: Some(1.0), path: Some(path.clone()), ..JobReport::new(id, Phase::Done) }
            }
            JobState::Failed { reason } => {
                JobReport { reason: Some(reason.clone()), ..JobReport::new(id, Phase::Failed) }
            }
            JobState::Cancelled => JobReport::new(id, Phase::Cancelled),
        };
    }
}

pub struct Job {
    pub item: ItemId,
    pub kind: ItemKind,
    pub input: PathBuf,
    pub(crate) intent: Intent,
    pub ffmpeg: Option<PathBuf>,
    pub fps_limit: u32,
    pub max_pixels: u32,
    pub duration: f64,
    pub fallback: Source,
}

struct Flight {
    generation: Arc<()>,
    started: bool,
}

struct Queued {
    job: Job,
    generation: Arc<()>,
}

struct Shared {
    jobs: Registry<ItemId, JobState>,
    hevc: OnceCell<bool>,
    // Until App has installed the result into the library, the item still refers to its old path.
    // Terminal progress in the worker is not permission to move or start another conversion.
    flights: Mutex<BTreeMap<ItemId, Flight>>,
}

impl Shared {
    fn new(handle: &Handle) -> Self {
        Self { jobs: Registry::new(handle.clone()), hevc: OnceCell::new(), flights: Mutex::default() }
    }

    fn claim(&self, queued: &Queued) -> Option<Arc<Notify>> {
        let mut flights = self.flights.lock().ok()?;
        let item = &queued.job.item;
        let slot = flights.get_mut(item)?;
        if slot.started || !Arc::ptr_eq(&slot.generation, &queued.generation) {
            return None;
        }
        let notify = Arc::new(Notify::new());
        // Coordinate start/cancel with the same lock as the flight guard.
        slot.started = true;
        self.jobs.set_state(item, JobState::Running { percent: 0.0, speed: None });
        self.jobs.register_cancel(item, Arc::clone(&notify));
        Some(notify)
    }

    fn cancelled(&self, item: ItemId) {
        if let Ok(mut flights) = self.flights.lock() {
            self.jobs.finish(&item, JobState::Cancelled);
            flights.remove(&item);
        }
    }

    fn reconcile(&self, item: ItemId) {
        if let Ok(mut flights) = self.flights.lock() {
            flights.remove(&item);
        }
    }

    fn set_progress(&self, item: ItemId, percent: f64, speed: Option<f64>) {
        self.jobs.update(&item, |state| {
            if matches!(state, JobState::Running { .. }) {
                *state = JobState::Running { percent: percent.clamp(0.0, 1.0), speed };
            }
        });
    }
}

pub struct Queue {
    tx: mpsc::UnboundedSender<Queued>,
    shared: Arc<Shared>,
}

impl Queue {
    pub fn new(handle: &Handle) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared::new(handle));
        let mut worker = Worker { shared: Arc::clone(&shared) };
        handle.spawn(async move {
            worker.run(rx).await;
        });
        return Self { tx, shared };
    }

    pub fn enqueue(&self, job: Job) -> bool {
        let Ok(mut flights) = self.shared.flights.lock() else { return false };
        let item = job.item;
        if flights.contains_key(&item) || !self.shared.jobs.insert(item) {
            return false;
        }
        let generation = Arc::new(());
        flights.insert(item, Flight { generation: Arc::clone(&generation), started: false });
        if self.tx.send(Queued { job, generation }).is_err() {
            self.shared.jobs.finish(&item, JobState::Failed { reason: INTERRUPTED.into() });
            flights.remove(&item);
            return false;
        }
        true
    }

    pub fn is_idle(&self) -> bool {
        self.shared.flights.lock().is_ok_and(|flights| flights.is_empty())
    }

    pub fn busy(&self, item: ItemId) -> bool {
        return self.shared.flights.lock().map_or(true, |flights| flights.contains_key(&item));
    }

    pub fn reconcile(&self, item: ItemId) {
        self.shared.reconcile(item);
    }

    pub(crate) fn is_cancelled(&self, item: ItemId) -> bool {
        self.shared.jobs.is_cancelled(&item)
    }

    pub(crate) fn publication_done(&self, item: ItemId, path: String) {
        self.shared.jobs.finish(&item, JobState::Done { path });
    }

    pub(crate) fn publication_cancelled(&self, item: ItemId) {
        self.shared.jobs.finish(&item, JobState::Cancelled);
    }

    pub(crate) fn publication_failed(&self, item: ItemId, reason: &str) {
        self.shared.jobs.finish(&item, JobState::Failed { reason: reason.into() });
    }

    pub fn status(&self, item: ItemId) -> Option<JobState> {
        return self.shared.jobs.status(&item);
    }

    pub fn cancel(&self, item: ItemId) {
        let Ok(mut flights) = self.shared.flights.lock() else { return };
        let Some(slot) = flights.get(&item) else { return };
        self.shared.jobs.cancel(&item);
        if !slot.started {
            // The queued message may still be waiting behind another job, but its generation
            // can never claim a replacement slot or touch this item's files.
            flights.remove(&item);
        }
    }
}

struct Worker {
    shared: Arc<Shared>,
}

impl Worker {
    async fn run(&mut self, mut rx: mpsc::UnboundedReceiver<Queued>) {
        while let Some(queued) = rx.recv().await {
            let item = queued.job.item;
            let Some(notify) = self.shared.claim(&queued) else { continue };
            let worker = Worker { shared: Arc::clone(&self.shared) };
            if let Err(error) = tokio::spawn(async move { worker.run_job(queued.job, notify).await }).await {
                tracing::warn!(%item, %error, "optimize job failed unexpectedly");
                self.fail(item, INTERRUPTED.into());
            }
        }
    }

    fn apple_progress(&self, item: ItemId, duration: f64) -> apple::Progress {
        let shared = Arc::clone(&self.shared);
        let start = Instant::now();
        return Arc::new(move |fraction: f64| {
            let elapsed = start.elapsed().as_secs_f64();
            let speed = if elapsed > 0.0 && duration > 0.0 { Some(fraction * duration / elapsed) } else { None };
            shared.set_progress(item, fraction, speed);
        });
    }

    fn ffmpeg_progress(&self, item: ItemId) -> ffmpeg::Report {
        let shared = Arc::clone(&self.shared);
        return Arc::new(move |percent, speed| shared.set_progress(item, percent, speed));
    }

    async fn run_job(&self, job: Job, notify: Arc<Notify>) {
        let item = job.item;
        match self.prepare(&job, &notify).await {
            Ok(staged) => {
                // Encoding is not a committed library mutation. Keep the
                // flight running until the main queue commits or rejects it.
                self.shared.set_progress(item, 1.0, None);
                post(Event::OptimizeDone { item, result: Ok(staged) });
            }
            Err(TranscodeError::Cancelled) => self.shared.cancelled(item),
            Err(error) => self.fail(item, error.to_string()),
        }
    }

    async fn prepare(&self, job: &Job, notify: &Arc<Notify>) -> Result<Staged, TranscodeError> {
        if job.intent.source() != job.input || self.shared.jobs.is_cancelled(&job.item) {
            return Err(TranscodeError::Cancelled);
        }
        let stage = job
            .intent
            .clone()
            .stage("mp4", ItemKind::Video)
            .map_err(|error| TranscodeError::Failed(error.to_string()))?;
        self.transcode(job, stage.output(), notify).await?;
        if self.shared.jobs.is_cancelled(&job.item) {
            return Err(TranscodeError::Cancelled);
        }
        let staged = tokio::task::spawn_blocking(move || stage.finish(probe::inspect))
            .await
            .map_err(|_| TranscodeError::Failed(INTERRUPTED.into()))?
            .map_err(|error| TranscodeError::Failed(error.to_string()))?;
        if self.shared.jobs.is_cancelled(&job.item) {
            return Err(TranscodeError::Cancelled);
        }
        Ok(staged)
    }

    async fn transcode(&self, job: &Job, temp: &Path, notify: &Arc<Notify>) -> Result<(), TranscodeError> {
        if job.kind == ItemKind::Gif {
            return self.run_apple_gif(job, temp, notify).await;
        }
        let (source, probed, duration) = self.probe_source(job).await;
        let codec = probed.as_ref().and_then(|probe| probe.codec.clone());
        let container = probed.as_ref().and_then(|probe| probe.container.clone());
        let av1_hw = probed.as_ref().is_some_and(|probe| probe.av1_hw);
        if codec.as_deref() == Some("vp09") {
            apple::register_vp9();
        }
        return match plan::route(container.as_deref(), codec.as_deref(), av1_hw) {
            Route::Apple => self.run_apple_video(job, temp, probed.as_ref(), &source, duration, notify).await,
            Route::Ffmpeg => self.run_ffmpeg(job, temp, &source, duration, notify).await,
        };
    }

    async fn run_apple_video(
        &self,
        job: &Job,
        temp: &Path,
        probed: Option<&Probe>,
        source: &Source,
        duration: f64,
        notify: &Arc<Notify>,
    ) -> Result<(), TranscodeError> {
        let target = Target { fps_limit: job.fps_limit, max_pixels: job.max_pixels, hevc: true };
        let video = plan::video_plan(&job.input, temp, probed, source, &target, duration);
        if video.width < 2 || video.height < 2 {
            return Err(TranscodeError::Failed("cannot read the video size".to_string()));
        }
        return self.run_apple(job.item, apple::Task::Video(video), duration, notify).await;
    }

    async fn run_apple_gif(&self, job: &Job, temp: &Path, notify: &Arc<Notify>) -> Result<(), TranscodeError> {
        let gif = GifPlan { input: job.input.clone(), output: temp.to_path_buf(), max_pixels: job.max_pixels };
        return self.run_apple(job.item, apple::Task::Gif(gif), job.duration, notify).await;
    }

    async fn run_apple(
        &self,
        item: ItemId,
        task: apple::Task,
        duration: f64,
        notify: &Arc<Notify>,
    ) -> Result<(), TranscodeError> {
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = self.apple_progress(item, duration);
        let worker_cancel = Arc::clone(&cancel);
        let handle = tokio::task::spawn_blocking(move || apple::run(&task, &progress, &worker_cancel));
        let waiter_cancel = Arc::clone(&cancel);
        let notify = Arc::clone(notify);
        let waiter = tokio::spawn(async move {
            notify.notified().await;
            waiter_cancel.store(true, Ordering::SeqCst);
        });
        let joined = handle.await;
        let cancelled = cancel.load(Ordering::SeqCst);
        waiter.abort();
        if cancelled {
            return Err(TranscodeError::Cancelled);
        }
        return joined.unwrap_or_else(|_| Err(TranscodeError::Failed(INTERRUPTED.into())));
    }

    async fn run_ffmpeg(
        &self,
        job: &Job,
        temp: &Path,
        source: &Source,
        duration: f64,
        notify: &Notify,
    ) -> Result<(), TranscodeError> {
        let Some(binary) = &job.ffmpeg else {
            return Err(TranscodeError::Failed(crate::tools::FFMPEG_MISSING.to_string()));
        };
        let hevc = *self.shared.hevc.get_or_init(|| ffmpeg::supports_hevc(binary)).await;
        let target = Target { fps_limit: job.fps_limit, max_pixels: job.max_pixels, hevc };
        let args = plan::build_args(&job.input, temp, source, &target);
        return ffmpeg::run(binary, args, duration, self.ffmpeg_progress(job.item), notify).await;
    }

    async fn probe_source(&self, job: &Job) -> (Source, Option<Probe>, f64) {
        let input = job.input.clone();
        let fallback = job.fallback.clone();
        let duration = job.duration;
        let task = tokio::task::spawn_blocking(move || probe::inspect(&input, ItemKind::Video));
        let probed = task.await.ok();
        let total = probed.as_ref().filter(|probe| probe.duration > 0.0).map_or(duration, |probe| probe.duration);
        if let Some(probe) = probed.as_ref().filter(|probe| probe.decodable) {
            return (Source::from(probe), probed, total);
        }
        let told = match &job.ffmpeg {
            Some(binary) => ffmpeg::describe(binary, &job.input).await,
            None => None,
        };
        let (source, told) = told.unwrap_or((fallback, 0.0));
        return (source, probed, if total > 0.0 { total } else { told });
    }

    fn fail(&self, item: ItemId, reason: String) {
        self.shared.jobs.finish(&item, JobState::Failed { reason: reason.clone() });
        post(Event::OptimizeDone { item, result: Err(reason) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::plan::Audio;
    use uuid::Uuid;

    fn owned_fixture(paths: &crate::paths::Paths, fixture: Option<&Path>, ext: &str) -> (ItemId, PathBuf) {
        let id = Uuid::new_v4();
        let input = paths.wallpapers_dir().join(format!("{id}.{ext}"));
        if let Some(fixture) = fixture {
            std::fs::copy(fixture, &input).unwrap();
        } else {
            std::fs::write(&input, b"source").unwrap();
        }
        (id, input)
    }

    fn test_queue(runtime: &tokio::runtime::Runtime) -> (Queue, mpsc::UnboundedReceiver<Queued>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Queue { tx, shared: Arc::new(Shared::new(runtime.handle())) }, rx)
    }

    fn test_job(paths: &crate::paths::Paths, item: ItemId, input: &Path) -> Job {
        let entry:crate::model::Item=serde_json::from_value(serde_json::json!({"id":item,"kind":"video","path":input,"title":"fixture","added_at":"1970-01-01T00:00:00Z"})).unwrap();
        let intent = Intent::capture(paths, &entry, crate::paths::Visibility::Public, None).unwrap();
        Job {
            item,
            kind: ItemKind::Video,
            input: intent.source().to_path_buf(),
            intent,
            ffmpeg: None,
            fps_limit: 30,
            max_pixels: 2560,
            duration: 1.0,
            fallback: Source {
                width: 640,
                height: 360,
                fps: 30.0,
                bit_depth: None,
                hdr: false,
                transfer: None,
                audio: Audio::Drop,
            },
        }
    }

    #[test]
    fn staged_optimize_blocks_privacy_relocation_until_main_thread_commit() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (queue, mut rx) = test_queue(&runtime);
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::at(dir.path().join("control"));
        paths.ensure().unwrap();
        let (id, old) = owned_fixture(&paths, None, "mov");
        assert!(queue.enqueue(test_job(&paths, id, &old)));
        let queued = rx.try_recv().unwrap();
        let _notify = queue.shared.claim(&queued).unwrap();
        queue.shared.set_progress(id, 1.0, None);
        assert!(matches!(queue.status(id), Some(JobState::Running { .. })));
        assert!(queue.busy(id));
        assert_eq!(std::fs::read(&old).unwrap(), b"source");
        assert!(!queue.enqueue(test_job(&paths, id, &old)));
        queue.publication_done(id, "verified committed path".into());
        queue.reconcile(id);
        assert!(matches!(queue.status(id), Some(JobState::Done { .. })));
        assert!(!queue.busy(id));
        assert!(queue.enqueue(test_job(&paths, id, &old)));
    }

    #[test]
    fn cancellation_and_failure_release_guard_without_reusing_stale_queued_jobs() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let (queue, mut rx) = test_queue(&runtime);
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::paths::Paths::at(dir.path().join("control"));
        paths.ensure().unwrap();
        let (id, source) = owned_fixture(&paths, None, "mov");
        let job = || test_job(&paths, id, &source);
        assert!(queue.enqueue(job()));
        queue.cancel(id);
        assert!(!queue.busy(id), "queued cancellation cannot leave lock permanently held");
        assert!(queue.enqueue(job()));
        let stale = rx.try_recv().expect("cancelled queued message");
        assert!(queue.shared.claim(&stale).is_none());
        let current = rx.try_recv().expect("replacement queued message");
        let _notify = queue.shared.claim(&current).expect("start replacement");
        queue.cancel(id);
        assert!(queue.busy(id), "running conversion may still be touching files");
        queue.shared.cancelled(id);
        assert!(!queue.busy(id), "worker's completed cancellation releases guard");
        assert!(queue.enqueue(job()));
        let current = rx.try_recv().expect("next queued message");
        let _notify = queue.shared.claim(&current).expect("start");
        queue.shared.jobs.finish(&id, JobState::Failed { reason: "failure".into() });
        assert!(queue.busy(id), "failure waits for App's cleanup, too");
        queue.reconcile(id);
        assert!(!queue.busy(id));
        assert!(queue.enqueue(job()));
    }

    #[test]
    fn queue_worker_survives_a_completed_job() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixtures/clip-hevc-1080p30.mp4");
        if !fixture.exists() {
            eprintln!("skipping queue test: fixture not found");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::at(dir.path().join("control"));
        paths.ensure().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let worker = Worker { shared: Arc::new(Shared::new(runtime.handle())) };
        for _ in 0..2 {
            let (id, input) = owned_fixture(&paths, Some(&fixture), "mp4");
            let bytes = std::fs::read(&input).unwrap();
            let job = test_job(&paths, id, &input);
            assert!(worker.shared.jobs.insert(id));
            worker.shared.jobs.set_state(&id, JobState::Running { percent: 0.0, speed: None });
            let staged =
                runtime.block_on(worker.prepare(&job, &Arc::new(Notify::new()))).expect("hardware staged conversion");
            assert!(staged.probe.decodable);
            assert!(!staged.destination().unwrap().exists());
            assert_eq!(std::fs::read(&input).unwrap(), bytes);
            drop(staged);
        }
    }
}
