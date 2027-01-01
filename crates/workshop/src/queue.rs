use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::depot::{Limits, Progress};
use crate::download::{Downloader, Installed, InstalledAssets};
use crate::error::{Error, FailureKind, Result};
use crate::login::SteamSession;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobStatus<T> {
    Queued,
    Running {
        title: String,
        done_bytes: u64,
        total_bytes: u64,
    },
    Done(T),
    Failed(FailureKind),
    Cancelled,
}

impl<T> JobStatus<T> {
    pub fn is_terminal(&self) -> bool {
        return !matches!(self, Self::Queued | Self::Running { .. });
    }
}

type StatusSender<T> = watch::Sender<JobStatus<T>>;

pub struct JobHandle<T> {
    sender: Weak<StatusSender<T>>,
    receiver: watch::Receiver<JobStatus<T>>,
    cancel: CancellationToken,
}

impl<T: Clone> JobHandle<T> {
    pub fn status(&self) -> JobStatus<T> {
        return self.receiver.borrow().clone();
    }

    pub fn subscribe(&self) -> watch::Receiver<JobStatus<T>> {
        return self.receiver.clone();
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
        if let Some(sender) = self.sender.upgrade() {
            sender.send_if_modified(|status| {
                let is_queued = matches!(status, JobStatus::Queued);
                if is_queued {
                    *status = JobStatus::Cancelled;
                }
                return is_queued;
            });
        }
    }
}

pub(crate) struct Job<T> {
    status: Arc<StatusSender<T>>,
    cancel: CancellationToken,
}

impl<T: Clone + Send + Sync + 'static> Job<T> {
    fn new(shutdown: &CancellationToken) -> (Self, JobHandle<T>) {
        let (sender, receiver) = watch::channel(JobStatus::Queued);
        let status = Arc::new(sender);
        let cancel = shutdown.child_token();
        let handle = JobHandle {
            sender: Arc::downgrade(&status),
            receiver,
            cancel: cancel.clone(),
        };
        return (Self { status, cancel }, handle);
    }

    pub(crate) fn progress(&self, title: String) -> Progress {
        let status = Arc::clone(&self.status);
        return Arc::new(move |done_bytes, total_bytes| {
            status.send_replace(JobStatus::Running {
                title: title.clone(),
                done_bytes,
                total_bytes,
            });
        });
    }

    async fn run(&self, work: impl Future<Output = Result<T>>) {
        let status = match self.cancel.run_until_cancelled(work).await {
            None => JobStatus::Cancelled,
            Some(Ok(done)) => JobStatus::Done(done),
            Some(Err(error)) => JobStatus::Failed(error.failure()),
        };
        self.status.send_replace(status);
    }
}

enum Command {
    Item(u64, Vec<u64>, Job<Installed>),
    Assets(Job<InstalledAssets>),
}

pub struct Queue {
    commands: mpsc::UnboundedSender<Command>,
    shutdown: CancellationToken,
}

impl Queue {
    pub fn start(session: SteamSession, root: impl AsRef<Path>, limits: Limits) -> Result<Self> {
        fs::create_dir_all(root.as_ref())?;
        let root: PathBuf = fs::canonicalize(root.as_ref())?;
        let (commands, receiver) = mpsc::unbounded_channel();
        let downloader = Downloader {
            session,
            root,
            limits,
        };
        tokio::spawn(work(downloader, receiver));
        return Ok(Self {
            commands,
            shutdown: CancellationToken::new(),
        });
    }

    pub fn enqueue(&self, id: u64, known_bases: Vec<u64>) -> Result<JobHandle<Installed>> {
        if id == 0 {
            return Err(Error::InvalidInput(
                "workshop id must be positive".to_string(),
            ));
        }
        return self.add(|job| Command::Item(id, known_bases, job));
    }

    pub fn enqueue_assets(&self) -> Result<JobHandle<InstalledAssets>> {
        return self.add(Command::Assets);
    }

    fn add<T: Clone + Send + Sync + 'static>(
        &self,
        command: impl FnOnce(Job<T>) -> Command,
    ) -> Result<JobHandle<T>> {
        let (job, handle) = Job::new(&self.shutdown);
        self.commands
            .send(command(job))
            .map_err(|_| Error::Download("download queue stopped".to_string()))?;
        return Ok(handle);
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn work(downloader: Downloader, mut commands: mpsc::UnboundedReceiver<Command>) {
    while let Some(command) = commands.recv().await {
        match command {
            Command::Item(id, known_bases, job) => {
                job.run(downloader.item(&job, id, Some(&known_bases))).await;
            }
            Command::Assets(job) => job.run(downloader.assets(&job)).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queued_job_is_cancelled_at_once() {
        let (job, handle) = Job::<()>::new(&CancellationToken::new());
        handle.cancel();
        assert_eq!(handle.status(), JobStatus::Cancelled);
        drop(job);
    }

    #[tokio::test]
    async fn cancelling_stops_running_work() {
        let (job, handle) = Job::<()>::new(&CancellationToken::new());
        job.progress("Title".to_string())(1, 2);
        let cancel = async {
            tokio::task::yield_now().await;
            handle.cancel();
        };
        tokio::join!(job.run(std::future::pending()), cancel);
        assert_eq!(handle.status(), JobStatus::Cancelled);
    }

    #[tokio::test]
    async fn stopping_the_queue_cancels_its_jobs() {
        let shutdown = CancellationToken::new();
        let (job, handle) = Job::<()>::new(&shutdown);
        shutdown.cancel();
        job.run(std::future::pending()).await;
        assert_eq!(handle.status(), JobStatus::Cancelled);
    }
}
