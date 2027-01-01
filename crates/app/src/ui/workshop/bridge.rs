use std::fmt;
use std::path::PathBuf;

use proto::WorkshopQuery;
use workshop::browse::SearchPage;
use workshop::details::{CommentPage, Details};
use workshop::{Change, Guard, Standing};

use crate::i18n::tr;
use crate::model::ItemId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Offline,
    NotOwned,
    SignInRequired,
    NotFound,
    Message(String),
}

impl Failure {
    pub fn text(&self) -> String {
        return match self {
            Self::Offline => tr("Couldn’t reach Steam. Check your connection."),
            Self::NotOwned => tr("This Steam account doesn’t own Wallpaper Engine."),
            Self::SignInRequired => tr("Sign in to Steam to download wallpapers."),
            Self::NotFound => tr("This wallpaper was not found."),
            Self::Message(message) => message.clone(),
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryEntry {
    pub workshop: u64,
    pub item: ItemId,
    pub title: String,
    pub thumb: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub id: u64,
    pub latest_updated: i64,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        return Self(value.into());
    }

    pub fn expose(&self) -> &str {
        return &self.0;
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        return formatter.write_str("\"<redacted>\"");
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Search {
        ticket: u64,
        query: WorkshopQuery,
    },
    Details {
        ticket: u64,
        id: u64,
    },
    Comments {
        ticket: u64,
        id: u64,
        creator_id: String,
        start: u32,
    },
    Account,
    SignOut,
    QrBegin {
        ticket: u64,
    },
    SignInCancel,
    Password {
        ticket: u64,
        account: String,
        password: Secret,
    },
    GuardCode {
        code: String,
    },
    Download {
        id: u64,
    },
    CancelDownload {
        id: u64,
    },
    DownloadAssets,
    CancelAssets,
    CheckUpdates {
        ticket: u64,
        ids: Vec<u64>,
    },
    SetWallpaper {
        item: ItemId,
    },
    Standing {
        id: u64,
    },
    Change {
        id: u64,
        change: Change,
    },
    CancelBrowsing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInEvent {
    QrUrl(String),
    QrScanned,
    Guard {
        accepts_code: bool,
        accepts_confirmation: bool,
        preferred: Option<Guard>,
    },
    WrongCode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadChange {
    Queued,
    Running { done: u64, total: u64 },
    Importing,
    Done,
    Failed(Failure),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobSnapshot {
    pub id: u64,
    pub title: String,
    pub change: DownloadChange,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Event {
    Search {
        ticket: u64,
        result: Result<SearchPage, Failure>,
    },
    Details {
        ticket: u64,
        id: u64,
        result: Result<Details, Failure>,
    },
    Comments {
        ticket: u64,
        id: u64,
        start: u32,
        result: Result<CommentPage, Failure>,
    },
    Account(Option<String>),
    Standing {
        id: u64,
        result: Result<Standing, Failure>,
    },
    Changed {
        id: u64,
        result: Result<(), Failure>,
    },
    SignedIn(String),
    SignIn {
        ticket: u64,
        event: SignInEvent,
    },
    SignInFailed {
        ticket: u64,
        failure: Failure,
    },
    Download {
        id: u64,
        change: DownloadChange,
    },
    Assets {
        change: DownloadChange,
    },
    Updates {
        ticket: u64,
        result: Result<Vec<UpdateInfo>, Failure>,
    },
    Library(Vec<LibraryEntry>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_debug_never_prints_the_password() {
        let command = Command::Password {
            ticket: 7,
            account: "player".to_string(),
            password: Secret::new("hunter2"),
        };
        let printed = format!("{command:?}");
        assert!(!printed.contains("hunter2"), "{printed}");
        assert!(printed.contains("<redacted>"), "{printed}");
    }
}
