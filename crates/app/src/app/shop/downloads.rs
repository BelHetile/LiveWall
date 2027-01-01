use std::sync::Arc;

use tokio::sync::watch;
use workshop::{FailureKind, Installed, InstalledAssets, JobHandle, JobStatus, Queue};

use super::{classify, failure};
use crate::app::{App, Event, post};
use crate::i18n::tr;
use crate::import;
use crate::ui::workshop::{Command, DownloadChange, Event as ShopEvent, Failure, JobSnapshot};

pub(super) struct Running<T> {
    handle: JobHandle<T>,
    _queue: Arc<Queue>,
}

fn change_of<T>(status: JobStatus<T>) -> DownloadChange {
    return match status {
        JobStatus::Queued => DownloadChange::Queued,
        JobStatus::Running {
            done_bytes,
            total_bytes,
            ..
        } => DownloadChange::Running {
            done: done_bytes,
            total: total_bytes,
        },
        JobStatus::Done(_) => DownloadChange::Done,
        JobStatus::Failed(kind) => DownloadChange::Failed(failure(kind)),
        JobStatus::Cancelled => DownloadChange::Cancelled,
    };
}

async fn finished<T: Clone>(
    mut receiver: watch::Receiver<JobStatus<T>>,
    report: impl Fn(DownloadChange),
) -> JobStatus<T> {
    loop {
        let status = receiver.borrow_and_update().clone();
        if status.is_terminal() {
            return status;
        }
        report(change_of(status));
        if receiver.changed().await.is_err() {
            return JobStatus::Failed(FailureKind::Message(tr("The download queue stopped.")));
        }
    }
}

fn report_assets(change: DownloadChange) {
    post(Event::WorkshopEvent(ShopEvent::Assets { change }));
}

impl App {
    pub(crate) fn workshop_snapshot(&self) -> (Vec<JobSnapshot>, Option<DownloadChange>) {
        let snapshot = |id: u64, title: &str, change| JobSnapshot {
            id,
            title: title.to_string(),
            change,
        };
        let shop = &self.shop;
        let failed = shop
            .failed
            .iter()
            .map(|(id, failure)| snapshot(*id, "", DownloadChange::Failed(failure.clone())));
        let waiting = shop
            .steam
            .waiting()
            .iter()
            .filter_map(|command| match command {
                Command::Download { id } => Some(snapshot(*id, "", DownloadChange::Queued)),
                _ => None,
            });
        let importing = shop
            .importing
            .iter()
            .map(|(id, title)| snapshot(*id, title, DownloadChange::Importing));
        let running = shop.jobs.iter().map(|(id, job)| {
            let status = job.handle.status();
            let title = match &status {
                JobStatus::Running { title, .. } => title.clone(),
                JobStatus::Done(item) => item.title.clone(),
                _ => String::new(),
            };
            return snapshot(*id, &title, change_of(status));
        });
        let mut jobs: Vec<JobSnapshot> = failed
            .chain(waiting)
            .chain(importing)
            .chain(running)
            .collect();
        jobs.sort_by_key(|job| job.id);
        let assets = match &shop.assets {
            Some(assets) => Some(change_of(assets.handle.status())),
            None => shop
                .steam
                .waiting()
                .contains(&Command::DownloadAssets)
                .then_some(DownloadChange::Queued),
        };
        return (jobs, assets);
    }

    pub(super) fn workshop_fail(&mut self, id: u64, failure: Failure) {
        self.shop.failed.insert(id, failure.clone());
        post(Event::WorkshopEvent(ShopEvent::Download {
            id,
            change: DownloadChange::Failed(failure),
        }));
    }

    pub(super) fn workshop_download(&mut self, id: u64) {
        if self.shop.jobs.contains_key(&id) || self.shop.importing.contains_key(&id) {
            return;
        }
        self.shop.failed.remove(&id);
        self.workshop_steam(Command::Download { id }, true);
    }

    pub(super) fn workshop_start_download(&mut self, id: u64, retry: bool) {
        let known_bases = self.bundle_folders().into_keys().collect();
        let started = self.workshop_queue().and_then(|queue| {
            let handle = queue
                .enqueue(id, known_bases)
                .map_err(|error| classify(&error))?;
            return Ok(Running {
                handle,
                _queue: queue,
            });
        });
        let job = match started {
            Ok(job) => job,
            Err(failure) => {
                self.workshop_fail(id, failure);
                return;
            }
        };
        let receiver = job.handle.subscribe();
        let number = self.shop.steam.session_number();
        self.shop.jobs.insert(id, job);
        self.handle.spawn(async move {
            let status = finished(receiver, |change| {
                post(Event::WorkshopEvent(ShopEvent::Download { id, change }));
            })
            .await;
            post(match status {
                JobStatus::Failed(FailureKind::Offline) if retry => Event::WorkshopSessionStale {
                    number,
                    command: Command::Download { id },
                },
                status => Event::WorkshopJobDone { id, status },
            });
        });
    }

    pub(super) fn workshop_cancel_download(&mut self, id: u64) {
        if let Some(job) = self.shop.jobs.get(&id) {
            job.handle.cancel();
            return;
        }
        let was_waiting = self.shop.steam.stop_waiting(&Command::Download { id });
        if self.shop.failed.remove(&id).is_some() || was_waiting {
            post(Event::WorkshopEvent(ShopEvent::Download {
                id,
                change: DownloadChange::Cancelled,
            }));
        }
    }

    pub(in crate::app) fn workshop_job_done(&mut self, id: u64, status: JobStatus<Installed>) {
        self.shop.jobs.remove(&id);
        match status {
            JobStatus::Done(item) => self.workshop_import(id, item),
            JobStatus::Failed(kind) => self.workshop_fail(id, failure(kind)),
            status => post(Event::WorkshopEvent(ShopEvent::Download {
                id,
                change: change_of(status),
            })),
        }
        self.workshop_clear_originals();
    }

    pub(super) fn workshop_clear_originals(&self) {
        if !self.shop.jobs.is_empty() || !self.shop.importing.is_empty() {
            return;
        }
        if let Err(error) = workshop::download::clear_originals(&self.paths.workshop_dir()) {
            tracing::warn!(%error, "cannot remove Workshop originals");
        }
    }

    fn workshop_import(&mut self, id: u64, item: Installed) {
        self.shop.importing.insert(id, item.title);
        post(Event::WorkshopEvent(ShopEvent::Download {
            id,
            change: DownloadChange::Importing,
        }));
        let bases = self.bundle_folders();
        let policy = self.probe_policy();
        let wallpapers = self.paths.wallpapers_dir();
        let thumbs = self.paths.thumbs_dir();
        let root = self.paths.workshop_dir();
        let include_base = item.base.filter(|base| {
            !self
                .library
                .items
                .iter()
                .any(|known| known.workshop == Some(*base))
        });
        self.handle.spawn(async move {
            let mut inputs = vec![item.path.to_string_lossy().into_owned()];
            if let Some(base) = include_base {
                let dir = root.join(base.to_string());
                if dir.join(scene::PROJECT).is_file() {
                    inputs.push(dir.to_string_lossy().into_owned());
                }
            }
            let report = import::run(
                &inputs,
                &wallpapers,
                &thumbs,
                policy,
                import::Transfer::Copy,
                bases,
            )
            .await;
            post(Event::WorkshopImported {
                id,
                report,
                base: item.base,
            });
        });
    }

    pub(super) fn workshop_ensure_assets(&mut self) {
        if !self.scene_assets().is_dir() {
            self.workshop_download_assets();
        }
    }

    pub(super) fn workshop_download_assets(&mut self) {
        if self.shop.assets.is_none() {
            self.workshop_steam(Command::DownloadAssets, true);
        }
    }

    pub(super) fn workshop_start_assets(&mut self, retry: bool) {
        let started = self.workshop_queue().and_then(|queue| {
            let handle = queue.enqueue_assets().map_err(|error| classify(&error))?;
            return Ok(Running {
                handle,
                _queue: queue,
            });
        });
        let job: Running<InstalledAssets> = match started {
            Ok(job) => job,
            Err(failure) => {
                report_assets(DownloadChange::Failed(failure));
                return;
            }
        };
        let receiver = job.handle.subscribe();
        let number = self.shop.steam.session_number();
        self.shop.assets = Some(job);
        self.handle.spawn(async move {
            let status = finished(receiver, report_assets).await;
            if retry && matches!(status, JobStatus::Failed(FailureKind::Offline)) {
                post(Event::WorkshopSessionStale {
                    number,
                    command: Command::DownloadAssets,
                });
                return;
            }
            report_assets(change_of(status));
            post(Event::WorkshopAssetsDone);
        });
    }

    pub(super) fn workshop_cancel_assets(&mut self) {
        if let Some(assets) = &self.shop.assets {
            assets.handle.cancel();
        } else if self.shop.steam.stop_waiting(&Command::DownloadAssets) {
            report_assets(DownloadChange::Cancelled);
        }
    }

    pub(in crate::app) fn workshop_assets_done(&mut self) {
        self.shop.assets = None;
        self.retry_scenes_without_assets();
    }
}
