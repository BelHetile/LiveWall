use crate::i18n::{tr, trp};

use super::super::bridge::{Command, DownloadChange, Failure, JobSnapshot, UpdateInfo};
use super::State;
use super::signin::Account;

impl DownloadChange {
    pub(super) fn busy(&self) -> bool {
        return matches!(self, Self::Queued | Self::Running { .. } | Self::Importing);
    }

    pub(super) fn percent(&self) -> u32 {
        return match self {
            Self::Running { done, total } => crate::ui::workshop::format::percent(*done, *total),
            Self::Importing => 100,
            Self::Queued | Self::Done | Self::Failed(_) | Self::Cancelled => 0,
        };
    }

    pub fn failure(&self) -> Option<&Failure> {
        return match self {
            Self::Failed(failure) => Some(failure),
            _ => None,
        };
    }
}

pub struct DownloadRow {
    pub id: u64,
    pub title: String,
    pub preview: String,
    pub stage: DownloadChange,
}

impl DownloadRow {
    pub fn busy(&self) -> bool {
        return self.stage.busy();
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Updates {
    Idle,
    Checking,
    Done(Vec<UpdateInfo>),
    Failed(Failure),
}

pub struct Downloads {
    pub rows: Vec<DownloadRow>,
    pub assets: Option<DownloadChange>,
    pub updates: Updates,
    pub updates_ticket: u64,
}

impl Downloads {
    pub(super) fn new() -> Self {
        return Self {
            rows: Vec::new(),
            assets: None,
            updates: Updates::Idle,
            updates_ticket: 0,
        };
    }

    pub fn row(&self, id: u64) -> Option<&DownloadRow> {
        return self.rows.iter().find(|row| row.id == id);
    }

    pub(super) fn outdated(&self, id: u64) -> bool {
        return match &self.updates {
            Updates::Done(list) => list.iter().any(|update| update.id == id),
            _ => false,
        };
    }

    pub fn footer(&self) -> String {
        return match &self.updates {
            Updates::Idle => String::new(),
            Updates::Checking => tr("Checking for updates…"),
            Updates::Done(list) if list.is_empty() => tr("All wallpapers are up to date"),
            Updates::Done(list) => trp(
                "%ld updates available",
                i64::try_from(list.len()).unwrap_or(0),
            ),
            Updates::Failed(failure) => failure.text(),
        };
    }

    pub fn checking(&self) -> bool {
        return matches!(self.updates, Updates::Checking);
    }

    pub fn can_check(&self, library_items: usize) -> bool {
        return library_items > 0 && !self.checking();
    }
}

impl State {
    pub(super) fn begin_download(&mut self, id: u64) -> Vec<Command> {
        self.set_stage(id, DownloadChange::Queued);
        return vec![Command::Download { id }];
    }

    pub fn download(&mut self, id: u64) -> Vec<Command> {
        if self.account == Account::Unknown {
            self.pending_download = Some(id);
            return Vec::new();
        }
        if self.account != Account::SignedIn {
            let commands = self.open_signin();
            if let Some(signin) = self.signin.as_mut() {
                signin.pending = Some(id);
            }
            return commands;
        }
        return self.begin_download(id);
    }

    pub fn retry_download(&mut self, id: u64) -> Vec<Command> {
        let failure = self.downloads.row(id).and_then(|row| row.stage.failure());
        if failure == Some(&Failure::SignInRequired) {
            self.pending_download = Some(id);
            return self.open_signin();
        }
        return self.download(id);
    }

    pub fn cancel_download(id: u64) -> Vec<Command> {
        return vec![Command::CancelDownload { id }];
    }

    pub fn retry_assets(&mut self) -> Vec<Command> {
        if self.account == Account::SignedOut {
            return self.open_signin();
        }
        return vec![Command::DownloadAssets];
    }

    pub fn cancel_assets() -> Vec<Command> {
        return vec![Command::CancelAssets];
    }

    pub fn restore_jobs(
        &mut self,
        jobs: Vec<JobSnapshot>,
        assets: Option<DownloadChange>,
    ) -> Vec<Command> {
        let mut commands = Vec::new();
        for job in jobs {
            self.apply_download(job.id, job.change);
            if let Some(row) = self.downloads.rows.iter_mut().find(|row| row.id == job.id)
                && !job.title.is_empty()
                && (row.title.is_empty() || row.title == row.id.to_string())
            {
                row.title = job.title;
            }
            self.sync_row_info(job.id);
            if self
                .downloads
                .row(job.id)
                .is_some_and(|row| row.preview.is_empty())
            {
                commands.extend(self.ensure_details(job.id));
            }
        }
        if let Some(change) = assets {
            self.downloads.assets = match change {
                DownloadChange::Cancelled => None,
                other => Some(other),
            };
        }
        return commands;
    }

    pub(super) fn sync_row_info(&mut self, id: u64) {
        let Some(info) = self.info(id) else {
            return;
        };
        let Some(row) = self.downloads.rows.iter_mut().find(|row| row.id == id) else {
            return;
        };
        if !info.title.is_empty() && (row.title.is_empty() || row.title == row.id.to_string()) {
            row.title = info.title;
        }
        if row.preview.is_empty() {
            row.preview = info.preview;
        }
    }

    pub fn check_updates(&mut self) -> Vec<Command> {
        if !self.downloads.can_check(self.library.len()) {
            return Vec::new();
        }
        let ticket = self.ticket();
        self.downloads.updates_ticket = ticket;
        self.downloads.updates = Updates::Checking;
        return vec![Command::CheckUpdates {
            ticket,
            ids: self.library.iter().map(|entry| entry.workshop).collect(),
        }];
    }

    pub(super) fn apply_download(&mut self, id: u64, change: DownloadChange) {
        if change == DownloadChange::Cancelled {
            self.downloads.rows.retain(|row| row.id != id);
            return;
        }
        if change == DownloadChange::Done
            && let Updates::Done(list) = &mut self.downloads.updates
        {
            list.retain(|update| update.id != id);
        }
        self.set_stage(id, change);
    }

    fn set_stage(&mut self, id: u64, stage: DownloadChange) {
        if let Some(row) = self.downloads.rows.iter_mut().find(|row| row.id == id) {
            row.stage = stage;
            return;
        }
        let (title, preview) = self.info(id).map_or_else(
            || (id.to_string(), String::new()),
            |info| (info.title, info.preview),
        );
        let row = DownloadRow {
            id,
            title,
            preview,
            stage,
        };
        self.downloads.rows.insert(0, row);
    }
}
