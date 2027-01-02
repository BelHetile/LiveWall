use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::io::BufReader;
use tokio::runtime::Handle;
use tokio::sync::Notify;

use crate::app::{Event, post};
use crate::import::{self, StagedDownload};
use crate::jobs::{self, ESCALATION, Flights, Lifecycle, Registry};
use crate::media::probe;
use crate::process::{PROGRESS_LINE_LIMIT, Process, progress_line};

pub const MIN_HEIGHT: u32 = 720;
pub const MAX_HEIGHT: u32 = 2160;
pub const H264_CEILING: u32 = 1080;
pub const LW_PROGRESS: &str = "LWPROG ";
pub const LW_POST: &str = "LWPOST ";
const TOO_OLD: &str = "yt-dlp is too old. Run “brew upgrade yt-dlp” in Terminal, then try again.";

pub fn clamp_height(pixels: u32) -> u32 {
    return pixels.clamp(MIN_HEIGHT, MAX_HEIGHT);
}

pub fn preferred_codec(cap: u32, av1_hw: bool) -> Option<&'static str> {
    if cap <= H264_CEILING {
        return Some("avc1");
    }
    if av1_hw {
        return None;
    }
    return Some("vp9");
}

pub fn selector(max_height: u32, av1_hw: bool) -> String {
    let cap = clamp_height(max_height);
    let preferred = match preferred_codec(cap, av1_hw) {
        Some(codec) => format!("[vcodec^={codec}]"),
        None => String::new(),
    };
    let avoid = if av1_hw { String::new() } else { "[vcodec!*=av01]".to_string() };
    let best = format!("bv*[height<={cap}]{preferred}+ba[ext=m4a]");
    let fallback_split = format!("bv*[height<={cap}]{avoid}+ba");
    let merged = format!("b[height<={cap}]{avoid}");
    let single = format!("b[height<={cap}]");
    return format!("{best}/{fallback_split}/{merged}/{single}/b");
}

#[derive(Debug, Deserialize)]
struct RawProgress {
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    downloaded_bytes: Option<f64>,
    #[serde(default)]
    total_bytes: Option<f64>,
    // Of a video that comes in pieces yt-dlp knows only a guess, and that is a fraction.
    #[serde(default)]
    total_bytes_estimate: Option<f64>,
    #[serde(default)]
    speed: Option<f64>,
    #[serde(default)]
    eta: Option<f64>,
}

#[derive(Debug, Default, Clone)]
pub struct ProgressTracker {
    first: Option<String>,
    percent: f64,
}

impl ProgressTracker {
    fn update(&mut self, raw: &RawProgress) -> f64 {
        let Some(downloaded) = raw.downloaded_bytes else {
            return self.percent;
        };
        let total = raw.total_bytes.or(raw.total_bytes_estimate).filter(|total| *total > 0.0);
        let fraction = total.map_or(0.0, |total| (downloaded / total).clamp(0.0, 1.0));
        // Only the first stage differs from subsequent stages. Do not retain
        // every filename emitted by a helper serving arbitrary remote titles.
        let key = raw.filename.as_deref().unwrap_or_default();
        let first = self.first.get_or_insert_with(|| key.to_string());
        let mapped = if first == key { 0.9 * fraction } else { 0.9 + 0.1 * fraction };
        self.percent = self.percent.max(mapped.clamp(0.0, 1.0));
        return self.percent;
    }
}

#[derive(Debug, Deserialize)]
struct RawPost {
    #[serde(default)]
    postprocessor: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    Queued,
    Downloading { percent: f64, speed: Option<f64>, eta: Option<f64> },
    Merging,
    Importing,
    Done { item: String, path: String },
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
    Downloading,
    Merging,
    Importing,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobReport {
    pub id: String,
    pub state: Phase,
    pub progress: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl JobReport {
    fn new(id: &str, state: Phase, progress: f64) -> Self {
        return Self {
            id: id.to_string(),
            state,
            progress,
            speed: None,
            eta: None,
            item: None,
            path: None,
            reason: None,
        };
    }
}

impl JobState {
    pub fn report(&self, id: &str) -> JobReport {
        return match self {
            JobState::Queued => JobReport::new(id, Phase::Queued, 0.0),
            JobState::Downloading { percent, speed, eta } => {
                JobReport { speed: *speed, eta: *eta, ..JobReport::new(id, Phase::Downloading, *percent) }
            }
            JobState::Merging => JobReport::new(id, Phase::Merging, 0.9),
            JobState::Importing => JobReport::new(id, Phase::Importing, 1.0),
            JobState::Done { item, path } => {
                JobReport { item: Some(item.clone()), path: Some(path.clone()), ..JobReport::new(id, Phase::Done, 1.0) }
            }
            JobState::Failed { reason } => {
                JobReport { reason: Some(reason.clone()), ..JobReport::new(id, Phase::Failed, 0.0) }
            }
            JobState::Cancelled => JobReport::new(id, Phase::Cancelled, 0.0),
        };
    }
}

pub struct Spec {
    pub url: String,
    pub yt_dlp: PathBuf,
    pub ffmpeg: PathBuf,
    pub deno: Option<PathBuf>,
    pub incoming: PathBuf,
    pub media_incoming: PathBuf,
    pub thumb_incoming: PathBuf,
    pub policy: probe::Policy,
    pub height: u32,
    pub av1_hw: bool,
}

fn yt_args(spec: &Spec, job_dir: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["--no-playlist".into(), "--newline".into(), "--no-mtime".into()];
    // The link of a whole playlist or channel means its first video, not hundreds of them.
    args.extend(["--playlist-items".into(), "1".into()]);
    args.push("--ffmpeg-location".into());
    args.push(spec.ffmpeg.as_os_str().to_owned());
    if let Some(deno) = &spec.deno {
        args.push("--js-runtimes".into());
        args.push(format!("deno:{}", deno.display()).into());
    }
    args.push("--progress-template".into());
    args.push("download:LWPROG %(progress)j".into());
    args.push("--progress-template".into());
    args.push("postprocess:LWPOST %(progress)j".into());
    args.push("--format".into());
    args.push(selector(spec.height, spec.av1_hw).into());
    args.push("--merge-output-format".into());
    args.push("mp4".into());
    args.push("--output".into());
    args.push(job_dir.join("%(title).120B.%(ext)s").into_os_string());
    args.push(spec.url.clone().into());
    return args;
}

pub struct Queue {
    jobs: Registry<String, JobState>,
    handle: Handle,
    flights: Flights,
}

impl Queue {
    pub fn new(handle: Handle) -> Self {
        return Self { jobs: Registry::new(handle.clone()), handle, flights: Flights::default() };
    }

    pub fn enqueue(&self, spec: Spec) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.jobs.insert(id.clone());
        let jobs = self.jobs.clone();
        let task_id = id.clone();
        let flight = self.flights.begin();
        self.handle.spawn(async move {
            let _flight = flight;
            run_job(task_id, spec, jobs).await;
        });
        return id;
    }

    pub fn is_idle(&self) -> bool {
        self.flights.idle() && self.jobs.is_idle()
    }

    pub fn status(&self, id: &str) -> Option<JobState> {
        return self.jobs.status(&id.to_string());
    }

    pub fn reports(&self) -> Vec<JobReport> {
        return self.jobs.snapshot().iter().map(|(id, state)| state.report(id)).collect();
    }

    pub fn complete(&self, id: &str, state: JobState) {
        self.jobs.finish(&id.to_string(), state);
    }

    pub fn is_cancelled(&self, id: &str) -> bool {
        return self.jobs.is_cancelled(&id.to_string());
    }

    pub fn cancel(&self, id: &str) {
        self.jobs.cancel(&id.to_string());
    }

    pub fn stop(&self) {
        for (id, state) in self.jobs.snapshot() {
            if !state.is_terminal() {
                self.jobs.cancel(&id);
            }
        }
    }
}

async fn run_job(id: String, spec: Spec, jobs: Registry<String, JobState>) {
    let handle = Handle::current();
    if jobs.take_cancelled(&id) {
        return;
    }
    let job_dir = spec.incoming.join(&id);
    if let Err(error) = std::fs::create_dir(&job_dir) {
        fail(&jobs, &id, format!("cannot create a folder for the download: {error}"));
        return;
    }

    let notify = Arc::new(Notify::new());
    jobs.register_cancel(&id, Arc::clone(&notify));
    jobs.set_state(&id, JobState::Downloading { percent: 0.0, speed: None, eta: None });

    let args = yt_args(&spec, &job_dir);
    let mut process = Process::new(spec.yt_dlp.as_os_str().to_owned());
    process.args(args);
    let mut child = match process.spawn_piped() {
        Ok(child) => child,
        Err(error) => {
            let _ = std::fs::remove_dir(&job_dir);
            fail(&jobs, &id, format!("cannot start yt-dlp: {error}"));
            return;
        }
    };
    let stdout = child.take_stdout();
    let stderr = child.take_stderr();
    let tracker = Arc::new(Mutex::new(ProgressTracker::default()));
    if let Some(stdout) = stdout {
        spawn_progress(&handle, jobs.clone(), id.clone(), stdout, Arc::clone(&tracker));
    }
    let stderr_task = jobs::drain_stderr(&handle, stderr);

    let mut status: Option<io::Result<ExitStatus>> = None;
    let cancelled = tokio::select! {
        result = child.wait() => {
            status = Some(result);
            false
        }
        () = notify.notified() => true,
    };

    if cancelled {
        let _ = child.cancel(ESCALATION).await;
        let _ = jobs::join_stderr(stderr_task).await;
        let _ = std::fs::remove_dir_all(&job_dir);
        jobs.finish(&id, JobState::Cancelled);
        crate::ui::changed();
        return;
    }

    let stderr_text = jobs::join_stderr(stderr_task).await;
    let success = matches!(status, Some(Ok(exit)) if exit.success());
    if !success {
        let _ = std::fs::remove_dir_all(&job_dir);
        fail(&jobs, &id, problem(&stderr_text));
        return;
    }

    let Some(file) = find_output(&job_dir) else {
        let _ = std::fs::remove_dir_all(&job_dir);
        fail(&jobs, &id, "yt-dlp downloaded no video");
        return;
    };

    jobs.set_state(&id, JobState::Importing);
    let inputs = vec![file.to_string_lossy().into_owned()];
    let staged = StagedDownload::stage(&spec.media_incoming, &spec.thumb_incoming, &inputs, spec.policy).await;
    let _ = std::fs::remove_dir_all(&job_dir);
    if jobs.is_cancelled(&id) {
        jobs.finish(&id, JobState::Cancelled);
        crate::ui::changed();
        return;
    }
    match staged {
        Ok(staged) => post(Event::DownloadImported { job: id, staged }),
        Err(reason) => fail(&jobs, &id, reason),
    }
}

fn spawn_progress(
    handle: &Handle,
    jobs: Registry<String, JobState>,
    id: String,
    stdout: tokio::process::ChildStdout,
    tracker: Arc<Mutex<ProgressTracker>>,
) {
    handle.spawn(async move {
        // The last lines may be read after the job has ended.
        let advance = |next: JobState| {
            jobs.update(&id, |state| {
                if matches!(state, JobState::Downloading { .. } | JobState::Merging) {
                    *state = next;
                }
            });
        };
        let mut reader = BufReader::new(stdout);
        while let Ok(Some(line)) = progress_line(&mut reader, PROGRESS_LINE_LIMIT).await {
            if let Some(payload) = line.strip_prefix(LW_PROGRESS) {
                if let Ok(raw) = serde_json::from_str::<RawProgress>(payload) {
                    let (percent, speed, eta) = {
                        let Ok(mut tracker) = tracker.lock() else { break };
                        (tracker.update(&raw), raw.speed, raw.eta)
                    };
                    advance(JobState::Downloading { percent, speed, eta });
                }
            } else if let Some(payload) = line.strip_prefix(LW_POST)
                && let Ok(raw) = serde_json::from_str::<RawPost>(payload)
                && raw.postprocessor.is_some()
            {
                advance(JobState::Merging);
            }
        }
    });
}

// Versions from before November 2025 stop at an option they do not know.
fn problem(stderr: &str) -> String {
    if stderr.contains("no such option: --js-runtimes") {
        return TOO_OLD.to_string();
    }
    return jobs::failure_reason(stderr, "yt-dlp failed");
}

fn fail(jobs: &Registry<String, JobState>, id: &String, reason: impl Into<String>) {
    let reason = reason.into();
    jobs.set_state(id, JobState::Failed { reason: reason.clone() });
    jobs.evict(id);
    post(Event::DownloadFailed { reason });
}

fn find_output(dir: &Path) -> Option<PathBuf> {
    // The external helper may produce links as well as media. Never move a
    // symlink, nor resolve files from a replacement directory outside this job.
    if !std::fs::symlink_metadata(dir).ok()?.file_type().is_dir() {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let extension = path.extension().map(|value| value.to_string_lossy().to_ascii_lowercase());
        if !extension.as_deref().and_then(import::kind_for).is_some_and(|kind| {
            matches!(kind, crate::model::ItemKind::Video | crate::model::ItemKind::Gif | crate::model::ItemKind::Image)
        }) {
            continue;
        }
        let size = entry.metadata().map_or(0, |metadata| metadata.len());
        if best.as_ref().is_none_or(|(current, _)| size > *current) {
            best = Some((size, path));
        }
    }
    return best.map(|(_, path)| path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_reaches_every_download_that_still_runs() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let queue = Queue::new(runtime.handle().clone());
        for id in ["waiting", "loading", "done"] {
            queue.jobs.insert(id.to_string());
        }
        queue.jobs.set_state(&"loading".to_string(), JobState::Downloading { percent: 0.4, speed: None, eta: None });
        let done = JobState::Done { item: String::new(), path: String::new() };
        queue.jobs.set_state(&"done".to_string(), done.clone());
        queue.stop();
        assert!(queue.is_cancelled("waiting") && queue.is_cancelled("loading"));
        assert_eq!(queue.status("done"), Some(done));
    }

    #[tokio::test]
    async fn a_missing_executable_leaves_no_download_directory() {
        let root = tempfile::tempdir().expect("incoming folder");
        let jobs = Registry::new(Handle::current());
        let id = String::from("job");
        assert!(jobs.insert(id.clone()));
        let spec = Spec {
            url: String::new(),
            yt_dlp: root.path().join("missing"),
            ffmpeg: PathBuf::new(),
            deno: None,
            incoming: root.path().to_owned(),
            media_incoming: PathBuf::new(),
            thumb_incoming: PathBuf::new(),
            policy: probe::Policy { fps_limit: 30, max_pixels: 1080 },
            height: 1080,
            av1_hw: false,
        };
        run_job(id.clone(), spec, jobs.clone()).await;
        assert!(matches!(jobs.status(&id), Some(JobState::Failed { .. })));
        assert!(root.path().read_dir().unwrap().next().is_none());
    }

    #[test]
    fn downloaded_output_does_not_follow_links_out_of_its_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        let job = dir.path().join("job");
        std::fs::create_dir(&job).expect("job");
        let outside = dir.path().join("outside.mp4");
        std::fs::write(&outside, [1; 100]).expect("unrelated fixture");
        std::os::unix::fs::symlink(&outside, job.join("large.mp4")).expect("link");
        assert!(find_output(&job).is_none());
        let own = job.join("small.mp4");
        std::fs::write(&own, [1; 3]).expect("owned fixture");
        std::fs::write(job.join("metadata.json"), [1; 100]).expect("larger unrelated sidecar");
        assert_eq!(find_output(&job), Some(own));
        let linked_job = dir.path().join("linked-job");
        std::os::unix::fs::symlink(&job, &linked_job).expect("job link");
        assert!(find_output(&linked_job).is_none());
        assert_eq!(std::fs::read(outside).unwrap(), [1; 100]);
    }

    #[test]
    fn an_old_yt_dlp_is_told_from_other_problems() {
        let usage = "Usage: yt-dlp [OPTIONS] URL [URL...]\n\nyt-dlp: error: no such option: --js-runtimes\n";
        assert_eq!(problem(usage), TOO_OLD);
        assert_eq!(problem("WARNING: slow\nERROR: [vimeo] 1: Private video\n"), "ERROR: [vimeo] 1: Private video");
        assert_eq!(problem("\n"), "yt-dlp failed");
    }

    #[test]
    fn a_video_in_pieces_shows_its_progress() {
        let line = r#"{"status": "downloading", "downloaded_bytes": 2048, "total_bytes": null, "total_bytes_estimate": 8192.75, "speed": null, "eta": null, "fragment_index": 3, "fragment_count": 12, "filename": "a.mp4"}"#;
        let percent = ProgressTracker::default().update(&serde_json::from_str(line).expect("progress"));
        assert!((percent - 0.9 * 2048.0 / 8192.75).abs() < 1e-9, "{percent}");
    }

    #[test]
    fn height_is_clamped_to_the_spec_range() {
        assert_eq!(clamp_height(100), 720);
        assert_eq!(clamp_height(1440), 1440);
        assert_eq!(clamp_height(4000), 2160);
    }

    #[test]
    fn selector_table_matches_the_spec() {
        assert_eq!(
            selector(1080, false),
            "bv*[height<=1080][vcodec^=avc1]+ba[ext=m4a]/bv*[height<=1080][vcodec!*=av01]+ba/b[height<=1080][vcodec!*=av01]/b[height<=1080]/b"
        );
        assert_eq!(
            selector(2160, true),
            "bv*[height<=2160]+ba[ext=m4a]/bv*[height<=2160]+ba/b[height<=2160]/b[height<=2160]/b"
        );
        assert_eq!(
            selector(2160, false),
            "bv*[height<=2160][vcodec^=vp9]+ba[ext=m4a]/bv*[height<=2160][vcodec!*=av01]+ba/b[height<=2160][vcodec!*=av01]/b[height<=2160]/b"
        );
    }

    #[test]
    fn selector_never_offers_av1_without_hardware() {
        assert!(!selector(1080, false).contains("[vcodec^=av01]"));
        assert!(selector(2160, false).contains("[vcodec!*=av01]"));
    }

    #[test]
    fn progress_maps_two_stages_monotonically() {
        let mut tracker = ProgressTracker::default();
        let mut update = |line: &str| tracker.update(&serde_json::from_str(line).expect("progress"));
        let first = update(
            r#"{"filename": "video.f137.mp4", "downloaded_bytes": 50, "total_bytes": 100, "speed": 1000.0, "eta": 1}"#,
        );
        assert!((first - 0.45).abs() < 1e-9, "{first}");
        let second = update(
            r#"{"filename": "audio.f140.m4a", "downloaded_bytes": 50, "total_bytes": null, "total_bytes_estimate": 100.0}"#,
        );
        assert!((second - 0.95).abs() < 1e-9, "{second}");
        let regressed = update(r#"{"filename": "audio.f140.m4a", "downloaded_bytes": 10, "total_bytes": 100}"#);
        assert!((regressed - 0.95).abs() < 1e-9, "progress regressed: {regressed}");
    }
}
