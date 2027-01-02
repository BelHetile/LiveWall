use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use scene::bundle;
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::runtime::Handle;
use tokio::sync::{Notify, mpsc};
use workshop::depot::{self, Code, Login, Output, Refusal, Target};
use workshop::search::{self, Entry, Page, Query};
use workshop::{account, link};

use crate::app::{self, Event, engine_root};
use crate::http;
use crate::import::{self, Transfer};
use crate::jobs::{ESCALATION, Flights, Lifecycle, Registry};
use crate::media::{probe, thumb};
use crate::model::{FolderId, Item};
use crate::process::Process;
use crate::tools::{self, ToolKind};

const LOCALE: &str = "en_US.UTF-8";
const LIST: &str = "files.txt";
const ENGINE: &str = "engine";
const ASSETS: &str = "assets";
const STORES: [&str; 2] = ["Library/Application Support/IsolatedStorage", ".local/share/IsolatedStorage"];
const STORE_DEPTH: usize = 6;
const STORE_ENTRIES: usize = 10_000;
const EVENT_BUFFER: usize = 64;
const MAX_TOOL_LINE: usize = 64 * 1024;

pub const NOT_OWNED: &str =
    "This Steam account doesn’t own Wallpaper Engine, so Steam doesn’t let it download wallpapers.";
pub const NOT_FOUND: &str = "Steam doesn’t offer this wallpaper for download. It may have been removed.";
pub const NOT_SIGNED_IN: &str = "Couldn’t sign in to Steam. Try again.";
pub const OFFLINE: &str = "Couldn’t connect to Steam. Check the internet connection.";
pub const NOTHING_CAME: &str = "Steam sent no files.";
pub const FOLDER_CONFLICT: &str = "Workshop download already queued for a different folder.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    Item(u64),
    Files,
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    Queued,
    Installing,
    Connecting,
    SignIn(Code),
    Downloading(f64),
    Importing,
    Done { item: Option<String> },
    Failed { reason: String },
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Queued,
    Installing,
    Connecting,
    SignIn,
    Downloading,
    Importing,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobReport {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workshop: Option<u64>,
    pub title: String,
    pub state: Phase,
    pub progress: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<Code>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub struct Spec {
    pub work: Work,
    pub again: bool,
    pub title: String,
    pub tools: PathBuf,
    pub incoming: PathBuf,
    pub media_incoming: PathBuf,
    pub folder: Option<FolderId>,
    pub files: PathBuf,
    pub policy: probe::Policy,
}

#[derive(Clone)]
struct Record {
    state: JobState,
    title: String,
    work: Work,
    folder: Option<FolderId>,
}

#[derive(Clone)]
struct Shared {
    jobs: Registry<String, Record>,
    account: Arc<Mutex<Option<String>>>,
    turn: Arc<tokio::sync::Mutex<()>>,
}

pub struct Queue {
    shared: Shared,
    handle: Handle,
    enqueue_lock: Mutex<()>,
    flights: Flights,
}

/// Job-owned import scratch space. Dropping this value (including a cancelled or
/// discarded completion event) removes the unpublished media and previews.
pub struct StagedImport {
    again: bool,
    media_directory: tempfile::TempDir,
    thumb_directory: tempfile::TempDir,
    folder: Option<FolderId>,
    items: Vec<Item>,
}

impl StagedImport {
    fn new(media_incoming: &Path, thumb_incoming: &Path, folder: Option<FolderId>) -> io::Result<Self> {
        let media_directory = tempfile::Builder::new().prefix("workshop-media-").tempdir_in(media_incoming)?;
        let thumb_directory = tempfile::Builder::new().prefix("workshop-thumbs-").tempdir_in(thumb_incoming)?;
        return Ok(Self { again: false, media_directory, thumb_directory, folder, items: Vec::new() });
    }

    fn media(&self) -> PathBuf {
        return self.media_directory.path().to_path_buf();
    }

    fn thumbs(&self) -> PathBuf {
        return self.thumb_directory.path().to_path_buf();
    }

    pub fn existing_item(&self, library: &crate::model::Library, unlocked: bool) -> Option<crate::model::ItemId> {
        if self.again {
            return None;
        }
        library.visible_workshop_item(self.items.first()?.workshop?, unlocked)
    }

    pub fn folder(&self) -> Option<FolderId> {
        return self.folder;
    }

    /// The caller validates the immutable destination on the app's main thread
    /// immediately before publishing. The library never sees an unfiled copy.
    pub fn publish(mut self, wallpapers: &Path, thumbs: &Path) -> io::Result<Vec<Item>> {
        let media = self.media();
        let previews = self.thumbs();
        let mut moves = Vec::new();
        for item in &mut self.items {
            let from = PathBuf::from(&item.path);
            if from.parent() != Some(media.as_path()) {
                return Err(io::Error::other("invalid staged wallpaper path"));
            }
            let name = from.file_name().ok_or_else(|| io::Error::other("missing staged wallpaper name"))?;
            let to = wallpapers.join(name);
            moves.push((from, to.clone()));
            let preview = thumb::file(&previews, item.id);
            if preview.try_exists()? {
                moves.push((preview, thumb::file(thumbs, item.id)));
            }
            item.path = to.to_string_lossy().into_owned();
            item.folder = self.folder;
        }
        // Never overwrite another item, even if an unexpected generated name collides.
        for (_, to) in &moves {
            match fs::symlink_metadata(to) {
                Ok(_) => return Err(io::Error::other("wallpaper destination already exists")),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        for (index, (from, to)) in moves.iter().enumerate() {
            if let Err(error) = crate::import::rename_exclusive(from, to) {
                // All earlier moves belong to this job; roll them back to its
                // scratch directory before it is deleted. Nothing was added to the library.
                for (source, published) in moves[..index].iter().rev() {
                    if let Err(rollback) = crate::import::rename_exclusive(published, source) {
                        // Never delete an unknown/replaced destination to
                        // recover the job. Leave it unreferenced on uncertainty.
                        tracing::warn!(%rollback, "cannot roll back staged Workshop file");
                    }
                }
                return Err(error);
            }
        }
        return Ok(std::mem::take(&mut self.items));
    }
}

enum Trouble {
    SignIn,
    Failed(String),
}

impl JobState {
    fn phase(&self) -> Phase {
        return match self {
            Self::Queued => Phase::Queued,
            Self::Installing => Phase::Installing,
            Self::Connecting => Phase::Connecting,
            Self::SignIn(_) => Phase::SignIn,
            Self::Downloading(_) => Phase::Downloading,
            Self::Importing => Phase::Importing,
            Self::Done { .. } => Phase::Done,
            Self::Failed { .. } => Phase::Failed,
            Self::Cancelled => Phase::Cancelled,
        };
    }
}

impl Phase {
    pub fn is_active(self) -> bool {
        return !matches!(self, Self::Done | Self::Failed | Self::Cancelled);
    }
}

impl Lifecycle for Record {
    fn queued() -> Self {
        return Self { state: JobState::Queued, title: String::new(), work: Work::Files, folder: None };
    }

    fn cancelled() -> Self {
        return Self { state: JobState::Cancelled, ..Self::queued() };
    }

    fn is_queued(&self) -> bool {
        return self.state == JobState::Queued;
    }

    fn is_terminal(&self) -> bool {
        return !self.state.phase().is_active();
    }
}

impl Record {
    fn report(&self, id: &str) -> JobReport {
        let (progress, code, item, reason) = match &self.state {
            JobState::SignIn(code) => (0.0, Some(code.clone()), None, None),
            JobState::Downloading(progress) => (*progress, None, None, None),
            JobState::Importing => (1.0, None, None, None),
            JobState::Done { item } => (1.0, None, item.clone(), None),
            JobState::Failed { reason } => (0.0, None, None, Some(reason.clone())),
            JobState::Queued | JobState::Installing | JobState::Connecting | JobState::Cancelled => {
                (0.0, None, None, None)
            }
        };
        let workshop = if let Work::Item(id) = self.work { Some(id) } else { None };
        let (id, title, state) = (id.to_string(), self.title.clone(), self.state.phase());
        return JobReport { id, workshop, title, state, progress, code, item, reason };
    }
}

impl Queue {
    pub fn new(handle: Handle, account: Option<String>) -> Self {
        let shared = Shared {
            jobs: Registry::new(handle.clone()),
            account: Arc::new(Mutex::new(account)),
            turn: Arc::new(tokio::sync::Mutex::new(())),
        };
        return Self { shared, handle, enqueue_lock: Mutex::new(()), flights: Flights::default() };
    }

    pub fn enqueue(&self, spec: Spec) -> Result<String, &'static str> {
        // Concurrent details lookups must not race past deduplication: the first
        // queued job owns its immutable destination, same-target requests reuse it.
        let _guard = self.enqueue_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(running) = self.running(&spec.work, spec.folder) {
            return running;
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.shared.jobs.insert(id.clone());
        let (title, work, folder) = (spec.title.clone(), spec.work.clone(), spec.folder);
        self.shared.jobs.update(&id, |record| (record.title, record.work, record.folder) = (title, work, folder));
        let (shared, task) = (self.shared.clone(), id.clone());
        let flight = self.flights.begin();
        self.handle.spawn(async move {
            let _flight = flight;
            run_job(&task, &spec, &shared).await;
        });
        return Ok(id);
    }

    fn running(&self, work: &Work, folder: Option<FolderId>) -> Option<Result<String, &'static str>> {
        let same = |(_, record): &(String, Record)| record.work == *work && record.state.phase().is_active();
        return self
            .shared
            .jobs
            .snapshot()
            .into_iter()
            .find(same)
            .map(|(id, record)| if record.folder == folder { Ok(id) } else { Err(FOLDER_CONFLICT) });
    }

    pub fn status(&self, id: &str) -> Option<JobReport> {
        return self.shared.jobs.status(&id.to_string()).map(|record| record.report(id));
    }

    pub fn is_idle(&self) -> bool {
        self.flights.idle() && self.shared.jobs.is_idle()
    }

    pub(crate) fn account_matches(&self, expected: Option<&str>) -> bool {
        self.shared.account.lock().is_ok_and(|stored| stored.as_deref() == expected)
    }

    pub fn reports(&self) -> Vec<JobReport> {
        return self.shared.jobs.snapshot().iter().map(|(id, record)| record.report(id)).collect();
    }

    pub fn complete(&self, id: &str, item: Option<String>) {
        self.shared.set(id, JobState::Done { item });
        self.shared.jobs.evict(&id.to_string());
    }

    pub fn cancel(&self, id: &str) {
        self.shared.jobs.cancel(&id.to_string());
    }

    pub fn is_cancelled(&self, id: &str) -> bool {
        return self.shared.jobs.is_cancelled(&id.to_string());
    }

    pub fn finish_cancelled(&self, id: &str) {
        self.shared.set(id, JobState::Cancelled);
        self.shared.jobs.evict(&id.to_string());
    }

    pub fn fail(&self, id: &str, reason: String) {
        self.shared.set(id, JobState::Failed { reason });
        self.shared.jobs.evict(&id.to_string());
    }

    pub fn sign_out(&self) -> Option<String> {
        let name = self.shared.account.lock().ok()?.take()?;
        for file in stores() {
            if let Some((stored, before)) = read_account(&file, account::MAX_STORED)
                && let Some(left) = account::without(&stored, &name)
                && let Err(error) = rewrite_account(&file, &before, &left)
            {
                tracing::warn!(%error, "cannot remove the Steam login");
            }
        }
        return Some(name);
    }
}

impl Shared {
    fn set(&self, id: &str, state: JobState) {
        let (key, phase) = (id.to_string(), state.phase());
        let before = self.jobs.status(&key).map(|record| record.state.phase());
        self.jobs.update(&key, |record| record.state = state);
        // The window follows progress by itself twice a second; a new phase or a new code is shown at once.
        if before != Some(phase) || phase == Phase::SignIn {
            crate::ui::changed();
        }
    }

    fn account(&self) -> Option<String> {
        return self.account.lock().ok()?.clone();
    }

    fn remember(&self, name: Option<String>) {
        if let Ok(mut account) = self.account.lock() {
            account.clone_from(&name);
        }
        app::post(Event::SteamAccount { name });
    }
}

fn stores() -> Vec<PathBuf> {
    return std::env::home_dir().map_or_else(Vec::new, |home| stores_in(&home));
}

fn stores_in(home: &Path) -> Vec<PathBuf> {
    let Ok(home) = home.canonicalize() else { return Vec::new() };
    let mut waiting = Vec::new();
    for store in STORES {
        let folder = home.join(store);
        if real_directory(&folder)
            && let Ok(root) = folder.canonicalize()
            && root.starts_with(&home)
        {
            waiting.push((root.clone(), root, 0));
        }
    }
    let mut found = Vec::new();
    let mut visited = 0usize;
    while let Some((folder, root, depth)) = waiting.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            visited += 1;
            if visited > STORE_ENTRIES {
                return Vec::new(); // no partial rewrite on an unbounded scan
            }
            let Ok(kind) = entry.file_type() else { continue };
            // Never follow symlinks or special files when looking for saved credentials.
            if !kind.is_dir() && !kind.is_file() {
                continue;
            }
            let Ok(path) = entry.path().canonicalize() else { continue };
            if !path.starts_with(&root) || path == root {
                continue;
            }
            if kind.is_dir() && depth < STORE_DEPTH {
                waiting.push((path, root.clone(), depth + 1));
            } else if kind.is_file() && entry.file_name() == account::FILE {
                found.push(path);
            }
        }
    }
    return found;
}

fn read_account(path: &Path, limit: usize) -> Option<(Vec<u8>, fs::Metadata)> {
    // Do not block on a FIFO nor follow a replaced config symlink.
    let file = fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    return (bytes.len() <= limit).then_some((bytes, metadata));
}

fn rewrite_account(path: &Path, before: &fs::Metadata, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| io::Error::other("invalid account config path"))?;
    if parent.canonicalize()? != parent {
        return Err(io::Error::other("account config directory changed"));
    }
    // Prepare the replacement before touching the original. Preserve its mode
    // and refuse a file concurrently replaced/edited by the Steam helper.
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(bytes)?;
    staged.as_file().set_permissions(before.permissions())?;
    staged.as_file().sync_all()?;
    let current = fs::symlink_metadata(path)?;
    let stamp = |note: &fs::Metadata| {
        (note.dev(), note.ino(), note.len(), note.mtime(), note.mtime_nsec(), note.ctime(), note.ctime_nsec())
    };
    if !current.is_file() || stamp(&current) != stamp(before) || parent.canonicalize()? != parent {
        return Err(io::Error::other("account config changed before sign-out"));
    }
    staged.persist(path).map_err(|error| error.error)?;
    return Ok(());
}

fn saved_account() -> Option<String> {
    let names = stores()
        .into_iter()
        .filter_map(|file| read_account(&file, account::MAX_STORED))
        .map(|(stored, _)| account::names(&stored));
    let names: Vec<String> = names.flatten().collect();
    return if let [name] = &names[..] { Some(name.clone()) } else { None };
}

fn explain(refusal: Refusal) -> &'static str {
    return match refusal {
        Refusal::NotOwned => NOT_OWNED,
        Refusal::NotFound => NOT_FOUND,
        Refusal::SignIn => NOT_SIGNED_IN,
        Refusal::Offline => OFFLINE,
    };
}

async fn run_job(id: &str, spec: &Spec, shared: &Shared) {
    let key = id.to_string();
    if shared.jobs.take_cancelled(&key) {
        return;
    }
    // Own the job directory exclusively before any helper is invoked. Never
    // clean a directory that we failed to create.
    let folder = spec.incoming.join(id);
    if let Err(error) = fs::create_dir(&folder) {
        let reason = format!("cannot create a folder for the download: {error}");
        shared.set(id, JobState::Failed { reason: reason.clone() });
        app::post(Event::WorkshopFailed { reason });
        shared.jobs.evict(&key);
        return;
    }
    let notify = Arc::new(Notify::new());
    shared.jobs.register_cancel(&key, Arc::clone(&notify));
    let work = work(id, spec, shared);
    tokio::pin!(work);
    let result = tokio::select! {
        result = &mut work => if shared.jobs.is_cancelled(&key) { None } else { Some(result) },
        () = notify.notified() => {
            if shared.jobs.status(&key).is_some_and(|record| record.state == JobState::Importing) {
                // Spawn-blocking media preparation cannot be interrupted. Let
                // the worker finish writing before its staged files are dropped.
                let _ = work.await;
            }
            None
        }
    };
    let _ = std::fs::remove_dir_all(&folder);
    match result {
        Some(Ok(None)) => shared.set(id, JobState::Done { item: None }),
        Some(Ok(Some(staged))) => return app::post(Event::WorkshopImported { job: key, staged }),
        Some(Err(reason)) => {
            tracing::warn!(%reason, title = %spec.title, "Workshop download failed");
            shared.set(id, JobState::Failed { reason: reason.clone() });
            app::post(Event::WorkshopFailed { reason });
        }
        None => shared.set(id, JobState::Cancelled),
    }
    shared.jobs.evict(&key);
}

async fn work(id: &str, spec: &Spec, shared: &Shared) -> Result<Option<StagedImport>, String> {
    // Steam accepts one session per saved login, so downloads take turns.
    let _turn = shared.turn.lock().await;
    let folder = spec.incoming.join(id);
    let tool = if let Some(tool) = tools::locate(ToolKind::DepotDownloader, &spec.tools) {
        tool
    } else {
        shared.set(id, JobState::Installing);
        tools::install(ToolKind::DepotDownloader, &spec.tools).await?
    };
    let run = Run { id, tool: &tool, shared };
    let Work::Item(item) = spec.work else {
        let (list, target) = (folder.join(LIST), folder.join(ENGINE));
        std::fs::write(&list, depot::ENGINE_FILES).map_err(|error| error.to_string())?;
        run.fetch(Target::Engine { list: &list }, &target).await?;
        let root = engine_root(&target).filter(|root| real_directory(root)).ok_or(NOTHING_CAME)?;
        replace(&root, &spec.files.join(ASSETS)).map_err(|error| error.to_string())?;
        app::post(Event::SceneFilesReady);
        return Ok(None);
    };
    let own = folder.join(item.to_string());
    run.fetch(Target::Item(item), &own).await?;
    if let Some(base) = base_of(&own) {
        run.fetch(Target::Item(base), &folder.join(base.to_string())).await?;
    }
    shared.set(id, JobState::Importing);
    let inputs = [own.to_string_lossy().into_owned()];
    let mut staged =
        StagedImport::new(&spec.media_incoming, &spec.incoming, spec.folder).map_err(|error| error.to_string())?;
    staged.again = spec.again;
    let report = import::run(&inputs, &staged.media(), &staged.thumbs(), spec.policy, Transfer::Move).await;
    staged.items = report.imported.into_iter().map(|imported| imported.item).collect();
    if staged.items.is_empty() {
        let reason = report.results.into_iter().find_map(|result| result.reason);
        return Err(reason.unwrap_or_else(|| import::FAILED.to_string()));
    }
    for entry in &mut staged.items {
        entry.workshop = Some(item);
    }
    import::flush_download(&staged.media()).await?;
    return Ok(Some(staged));
}

fn real_directory(folder: &Path) -> bool {
    return fs::symlink_metadata(folder).is_ok_and(|metadata| metadata.file_type().is_dir());
}

fn arrived(folder: &Path) -> bool {
    if !real_directory(folder) {
        return false;
    }
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    return entries.map(|entry| entry.file_name()).any(|name| !name.to_string_lossy().starts_with('.'));
}

fn base_of(folder: &Path) -> Option<u64> {
    if !real_directory(folder) {
        return None;
    }
    let project = bundle::read_project(folder).ok()?;
    return link::identifier(&project.base?);
}

fn replace(source: &Path, target: &Path) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if target.exists() {
        std::fs::remove_dir_all(target)?;
    }
    return std::fs::rename(source, target);
}

struct Run<'a> {
    id: &'a str,
    tool: &'a Path,
    shared: &'a Shared,
}

impl Run<'_> {
    async fn fetch(&self, target: Target<'_>, folder: &Path) -> Result<(), String> {
        if let Some(name) = self.shared.account() {
            match self.attempt(target, &Login::Account(name), folder).await {
                Err(Trouble::SignIn) => self.shared.remember(None),
                Err(Trouble::Failed(reason)) => return Err(reason),
                Ok(()) => return Ok(()),
            }
        }
        return match self.attempt(target, &Login::Code, folder).await {
            Err(Trouble::SignIn) => Err(NOT_SIGNED_IN.to_string()),
            Err(Trouble::Failed(reason)) => Err(reason),
            Ok(()) => {
                if self.shared.account().is_none()
                    && let Some(name) = saved_account()
                {
                    self.shared.remember(Some(name));
                }
                Ok(())
            }
        };
    }

    async fn attempt(&self, target: Target<'_>, login: &Login, folder: &Path) -> Result<(), Trouble> {
        self.shared.set(self.id, JobState::Connecting);
        let mut process = Process::new(self.tool.as_os_str().to_owned());
        process.args(depot::arguments(target, login, folder)).env("LANG", LOCALE);
        let mut child = process.spawn_piped().map_err(|error| Trouble::Failed(error.to_string()))?;
        let (sender, mut events) = mpsc::channel(EVENT_BUFFER);
        if let Some(stdout) = child.take_stdout() {
            tokio::spawn(follow(stdout, sender.clone()));
        }
        if let Some(stderr) = child.take_stderr() {
            tokio::spawn(follow(stderr, sender));
        }
        let (mut signed_in, mut trouble) = (false, None);
        while let Some(event) = events.recv().await {
            match event {
                depot::Event::Code(code) => self.shared.set(self.id, JobState::SignIn(code)),
                depot::Event::Account(name) => self.shared.remember(Some(name)),
                depot::Event::SignedIn => {
                    signed_in = true;
                    self.shared.set(self.id, JobState::Downloading(0.0));
                }
                depot::Event::Progress(progress) => self.shared.set(self.id, JobState::Downloading(progress)),
                depot::Event::Expired | depot::Event::Refused(Refusal::SignIn) => {
                    let _ = child.cancel(ESCALATION).await;
                    return Err(Trouble::SignIn);
                }
                depot::Event::Refused(refusal) => trouble = Some(explain(refusal).to_string()),
                depot::Event::Problem(problem) => trouble = trouble.or(Some(problem)),
            }
        }
        // Parts of the app the account has no access to are reported even when everything asked for arrives.
        if child.wait().await.is_ok_and(|status| status.success()) && arrived(folder) {
            return Ok(());
        }
        if trouble.is_none() && !signed_in && matches!(login, Login::Account(_)) {
            return Err(Trouble::SignIn);
        }
        return Err(Trouble::Failed(trouble.unwrap_or_else(|| NOTHING_CAME.to_string())));
    }
}

async fn follow(stream: impl AsyncRead + Unpin, events: mpsc::Sender<depot::Event>) {
    let (mut reader, mut output, mut line) = (BufReader::new(stream), Output::default(), Vec::new());
    let mut discarding = false;
    loop {
        let Ok(chunk) = reader.fill_buf().await else { return };
        let eof = chunk.is_empty();
        let newline = chunk.iter().position(|byte| *byte == b'\n');
        let length = newline.unwrap_or(chunk.len());
        // A helper can emit a single arbitrary-length line. Drain it without retaining or parsing
        // a truncated prefix/suffix as a progress event, and reset any partial QR code.
        if !discarding {
            if line.len() + length <= MAX_TOOL_LINE {
                line.extend_from_slice(&chunk[..length]);
            } else {
                line.clear();
                output = Output::default();
                discarding = true;
            }
        }
        reader.consume(length + usize::from(newline.is_some()));
        if eof || newline.is_some() {
            if !discarding
                && let Some(event) = output.read(String::from_utf8_lossy(&line).trim_end_matches('\r'))
                && events.send(event).await.is_err()
            {
                return;
            }
            line.clear();
            discarding = false;
        }
        if eof {
            return;
        }
    }
}

pub async fn find(query: &Query) -> Result<Page, String> {
    if let Some(id) = link::identifier(&query.text) {
        let mut entries = details(&[id]).await?;
        entries.retain(|entry| entry.id == id && query.accepts(entry));
        let total = entries.len() as u64;
        return Ok(Page { entries, page: 1, pages: u32::from(total > 0), total });
    }
    let html = http::browse(&query.url()).await?;
    return search::parse(&String::from_utf8_lossy(&html), query.page).map_err(|error| error.to_string());
}

pub async fn details(ids: &[u64]) -> Result<Vec<Entry>, String> {
    let answer = http::details(&search::details_body(ids)).await?;
    return search::parse_details(&answer).map_err(|error| error.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_scan_and_rewrite_stay_in_regular_owned_fixtures() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let root = home.join(STORES[0]);
        let outside = dir.path().join("outside");
        fs::create_dir_all(root.join("own")).unwrap();
        fs::create_dir_all(root.join("linked-file")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let own = root.join("own").join(account::FILE);
        let foreign = outside.join(account::FILE);
        fs::write(&own, b"mine").unwrap();
        fs::write(&foreign, b"unrelated").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked-dir")).unwrap();
        std::os::unix::fs::symlink(&foreign, root.join("linked-file").join(account::FILE)).unwrap();
        let own = own.canonicalize().unwrap();
        assert_eq!(stores_in(&home), vec![own.clone()]);
        assert!(read_account(&root.join("linked-file").join(account::FILE), 128).is_none());
        assert!(read_account(&own, 3).is_none());
        let (bytes, before) = read_account(&own, 8).unwrap();
        assert_eq!(bytes, b"mine");
        rewrite_account(&own, &before, b"ours").unwrap();
        assert_eq!(fs::read(&own).unwrap(), b"ours");
        let (_, before) = read_account(&own, 8).unwrap();
        fs::write(&own, b"changed independently").unwrap();
        assert!(rewrite_account(&own, &before, b"wrong").is_err());
        assert_eq!(fs::read(&own).unwrap(), b"changed independently");
        assert_eq!(fs::read(&foreign).unwrap(), b"unrelated");
    }

    fn staged_item(staged: &mut StagedImport) -> Item {
        let id = uuid::Uuid::new_v4();
        let path = staged.media().join(format!("{id}.png"));
        fs::write(&path, "media").expect("media");
        fs::write(thumb::file(&staged.thumbs(), id), "preview").expect("preview");
        let item: Item = serde_json::from_value(serde_json::json!({
            "id": id, "kind": "image", "path": path, "title": "test", "added_at": "2026-01-01T00:00:00Z",
            "needs_optimize": true, "workshop": 123
        }))
        .expect("item");
        staged.items.push(item.clone());
        return item;
    }

    #[test]
    fn an_item_added_during_download_is_reused_unless_another_copy_was_requested() {
        let dir = tempfile::tempdir().unwrap();
        let mut staged = StagedImport::new(dir.path(), dir.path(), None).unwrap();
        let mut prior = staged_item(&mut staged);
        prior.id = uuid::Uuid::new_v4();
        let id = prior.id;
        let mut library = crate::model::Library::default();
        assert_eq!(staged.existing_item(&library, false), None);
        library.items.push(prior);
        assert_eq!(staged.existing_item(&library, false), Some(id));
        staged.again = true;
        assert_eq!(staged.existing_item(&library, false), None);
    }

    #[test]
    fn staged_workshop_item_carries_destination_before_publication() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = uuid::Uuid::new_v4();
        let mut staged = StagedImport::new(dir.path(), dir.path(), Some(folder)).expect("stage");
        let item = staged_item(&mut staged);
        let (media_stage, thumb_stage) = (staged.media(), staged.thumbs());
        let (media, previews) = (dir.path().join("public-media"), dir.path().join("public-thumbs"));
        fs::create_dir(&media).expect("media dir");
        fs::create_dir(&previews).expect("thumb dir");
        assert_eq!(fs::read_dir(&media).expect("dir").count(), 0, "not public yet");
        assert_eq!(staged.folder(), Some(folder));
        let published = staged.publish(&media, &previews).expect("publish");
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].folder, Some(folder));
        assert!(published[0].needs_optimize);
        assert_eq!(fs::read(&published[0].path).expect("media"), b"media");
        assert_eq!(fs::read(thumb::file(&previews, item.id)).expect("thumb"), b"preview");
        assert!(!media_stage.exists());
        assert!(!thumb_stage.exists());
    }

    #[test]
    fn dropping_cancelled_or_rejected_work_never_publishes_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut staged = StagedImport::new(dir.path(), dir.path(), Some(uuid::Uuid::new_v4())).expect("stage");
        let _ = staged_item(&mut staged);
        let (media_stage, thumb_stage) = (staged.media(), staged.thumbs());
        drop(staged);
        assert!(!media_stage.exists());
        assert!(!thumb_stage.exists());
        assert_eq!(fs::read_dir(dir.path()).expect("dir").count(), 0);
    }

    #[test]
    fn failed_staged_publication_rolls_back_without_overwriting_other_items() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut staged = StagedImport::new(dir.path(), dir.path(), None).expect("stage");
        let _ = staged_item(&mut staged);
        let media = dir.path().join("public-media");
        fs::create_dir(&media).expect("media dir");
        fs::write(media.join("unrelated"), "keep").expect("other item");
        let missing_thumb_dir = dir.path().join("missing-thumbs");
        assert!(staged.publish(&media, &missing_thumb_dir).is_err());
        assert_eq!(fs::read_dir(&media).expect("dir").count(), 1);
        assert_eq!(fs::read(media.join("unrelated")).expect("unrelated"), b"keep");
        assert_eq!(fs::read_dir(dir.path()).expect("dir").count(), 1, "failed stage removed");
    }

    #[tokio::test]
    async fn active_duplicate_keeps_its_original_destination_and_cancelled_job_does_not_bind_retry() {
        let queue = Queue::new(Handle::current(), None);
        let id = "first".to_string();
        let folder = uuid::Uuid::new_v4();
        assert!(queue.shared.jobs.insert(id.clone()));
        queue.shared.jobs.update(&id, |record| {
            record.work = Work::Item(123);
            record.folder = Some(folder);
        });
        assert_eq!(queue.running(&Work::Item(123), Some(folder)), Some(Ok(id.clone())));
        assert_eq!(queue.running(&Work::Item(123), None), Some(Err(FOLDER_CONFLICT)));
        queue.cancel(&id);
        assert!(queue.is_cancelled(&id));
        assert!(queue.running(&Work::Item(123), None).is_none());
        let next = "second".to_string();
        assert!(queue.shared.jobs.insert(next.clone()));
        queue.shared.jobs.update(&next, |record| {
            record.work = Work::Item(123);
            record.state = JobState::Importing;
        });
        assert!(!queue.is_cancelled(&next));
        queue.cancel(&next);
        assert!(queue.is_cancelled(&next), "main-thread publication must honor late cancellation");
    }

    #[test]
    fn reports_carry_what_each_phase_needs() {
        let record = |state: JobState| Record { state, title: "Lake".into(), work: Work::Item(7), folder: None };
        let code = Code { size: 1, rows: vec!["1".into()] };
        let waiting = record(JobState::SignIn(code.clone())).report("a");
        assert_eq!((waiting.state, waiting.workshop, waiting.code), (Phase::SignIn, Some(7), Some(code)));
        let failed = record(JobState::Failed { reason: OFFLINE.into() });
        assert!(failed.is_terminal() && failed.report("a").reason.as_deref() == Some(OFFLINE));
        let text = serde_json::to_string(&record(JobState::Downloading(0.5)).report("a")).expect("json");
        assert!(text.contains(r#""state":"downloading","progress":0.5"#), "{text}");
        assert!(!text.contains("code") && !text.contains("reason"), "{text}");
    }

    #[test]
    fn downloaded_root_and_dependency_note_cannot_follow_escaping_links() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (own, outside) = (dir.path().join("own"), dir.path().join("outside"));
        fs::create_dir(&own).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join(bundle::PROJECT), r#"{"dependency":"3122339805"}"#).unwrap();
        let link = dir.path().join("linked");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        std::os::unix::fs::symlink(outside.join(bundle::PROJECT), own.join(bundle::PROJECT)).unwrap();
        assert!(!arrived(&link));
        assert!(base_of(&link).is_none());
        assert!(base_of(&own).is_none());
        fs::write(own.join("actual.json"), r#"{"dependency":"3122339805"}"#).unwrap();
        fs::remove_file(own.join(bundle::PROJECT)).unwrap();
        std::os::unix::fs::symlink(own.join("actual.json"), own.join(bundle::PROJECT)).unwrap();
        assert_eq!(base_of(&own), Some(3_122_339_805));
    }

    #[test]
    fn presets_ask_for_their_scene() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(base_of(dir.path()), None);
        std::fs::write(dir.path().join("project.json"), r#"{"dependency":"3122339805"}"#).expect("write");
        assert_eq!(base_of(dir.path()), Some(3_122_339_805));
        std::fs::write(dir.path().join("project.json"), r#"{"type":"scene"}"#).expect("write");
        assert_eq!(base_of(dir.path()), None);
    }

    #[test]
    fn the_notes_of_the_tool_are_not_a_download() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join(".DepotDownloader")).expect("folder");
        assert!(!arrived(dir.path()) && !arrived(&dir.path().join("gone")));
        std::fs::write(dir.path().join("scene.pkg"), "x").expect("write");
        assert!(arrived(dir.path()));
    }

    #[test]
    fn engine_files_replace_older_ones() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (source, target) = (dir.path().join("new"), dir.path().join("kept/assets"));
        std::fs::create_dir_all(&source).expect("source");
        std::fs::create_dir_all(&target).expect("target");
        std::fs::write(source.join("a"), "new").expect("write");
        std::fs::write(target.join("b"), "old").expect("write");
        replace(&source, &target).expect("replace");
        assert!(target.join("a").is_file() && !target.join("b").exists() && !source.exists());
    }

    #[tokio::test]
    async fn oversized_helper_line_is_discarded_and_next_line_is_parsed() {
        let mut text = b"10.00% ".to_vec();
        text.resize(MAX_TOOL_LINE * 3, b'x');
        text.extend_from_slice(b"99.00% false suffix\n25.00% actual\n");
        let (sender, mut events) = mpsc::channel(2);
        follow(&text[..], sender).await;
        assert_eq!(events.recv().await, Some(depot::Event::Progress(0.25)));
        assert_eq!(events.recv().await, None);
    }

    #[tokio::test]
    async fn helper_event_output_waits_for_bounded_channel_capacity() {
        let text = b"10.00% a\n20.00% b\n30.00% c\n";
        let (sender, mut events) = mpsc::channel(1);
        let task = tokio::spawn(follow(&text[..], sender));
        assert_eq!(events.recv().await, Some(depot::Event::Progress(0.1)));
        assert_eq!(events.recv().await, Some(depot::Event::Progress(0.2)));
        assert_eq!(events.recv().await, Some(depot::Event::Progress(0.3)));
        assert_eq!(events.recv().await, None);
        task.await.expect("helper output task");
    }

    #[tokio::test]
    async fn output_of_the_tool_becomes_events() {
        let text = b"Connecting to Steam3... Done!\r\nGot 3 licenses for account!\n 50.00% /tmp/scene.pkg\n\xff\xfe\n100.00% x";
        let (sender, mut events) = mpsc::channel(EVENT_BUFFER);
        follow(&text[..], sender).await;
        assert_eq!(events.recv().await, Some(depot::Event::SignedIn));
        assert_eq!(events.recv().await, Some(depot::Event::Progress(0.5)));
        assert_eq!(events.recv().await, Some(depot::Event::Progress(1.0)));
        assert_eq!(events.recv().await, None);
    }
}
