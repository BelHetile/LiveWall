mod downloads;
mod install;
mod previews;
mod remote;
mod signin;
mod steam;

use std::collections::HashMap;
use std::path::PathBuf;

use proto::{Response, WorkshopQuery, WorkshopView};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use workshop::{FailureKind, Http, Installed, InstalledAssets};

use super::{App, Event, Parts, post};
use crate::i18n::tr;
use crate::model::Item;
use crate::paths::DirKind;
use crate::ui::workshop::{Command, Event as ShopEvent, Failure, LibraryEntry, UpdateInfo};
use downloads::Running;
use steam::Steam;

#[derive(Default)]
pub(super) struct Runtime {
    http: Option<Http>,
    steam: Steam,
    signin: Option<JoinHandle<()>>,
    guard: Option<mpsc::UnboundedSender<String>>,
    jobs: HashMap<u64, Running<Installed>>,
    assets: Option<Running<InstalledAssets>>,
    importing: HashMap<u64, String>,
    failed: HashMap<u64, Failure>,
    previews: HashMap<String, JoinHandle<()>>,
    browse: Vec<JoinHandle<()>>,
    replies: HashMap<u64, oneshot::Sender<Response>>,
    tickets: u64,
    account: Option<String>,
}

fn failure(kind: FailureKind) -> Failure {
    return match kind {
        FailureKind::Offline => Failure::Offline,
        FailureKind::NotOwned => Failure::NotOwned,
        FailureKind::SignInRequired => Failure::SignInRequired,
        FailureKind::NotFound => Failure::NotFound,
        FailureKind::InvalidPassword => {
            Failure::Message(tr("Wrong Steam account name or password."))
        }
        FailureKind::InvalidGuardCode => Failure::Message(tr("Wrong code. Try again.")),
        FailureKind::TooManyAttempts => {
            Failure::Message(tr("Too many attempts. Wait a while, then try again."))
        }
        FailureKind::SignInFailed => Failure::Message(tr("Couldn’t sign in to Steam. Try again.")),
        FailureKind::Message(message) => Failure::Message(message),
    };
}

fn classify(error: &workshop::Error) -> Failure {
    return failure(error.failure());
}

fn library_entries(
    items: &[Item],
    unlocked: bool,
    private: impl Fn(&Item) -> bool,
    thumb: impl Fn(&Item) -> PathBuf,
) -> Vec<LibraryEntry> {
    let mut entries = Vec::new();
    for item in items {
        let Some(workshop) = item.workshop else {
            continue;
        };
        let hidden = !unlocked && private(item);
        entries.push(LibraryEntry {
            workshop,
            item: item.id,
            title: if hidden {
                String::new()
            } else {
                item.title.clone()
            },
            thumb: (!hidden).then(|| thumb(item)),
        });
    }
    return entries;
}

impl App {
    pub fn workshop_library(&self) -> Vec<LibraryEntry> {
        return library_entries(
            &self.library.items,
            self.unlocked,
            |item| self.library.is_private(item),
            |item| {
                crate::media::thumb::file(
                    &self
                        .paths
                        .dir_for(DirKind::Thumbs, self.library.visibility(item)),
                    item.id,
                )
            },
        );
    }

    pub(crate) fn workshop_command(&mut self, command: Command) {
        match command {
            Command::Standing { .. } | Command::Change { .. } => self.workshop_steam(command, true),
            Command::Search { ref query, .. } if query.view != WorkshopView::All => {
                self.workshop_steam(command, true);
            }
            Command::Search { ticket, query } => self.workshop_search(ticket, query),
            Command::Details { ticket, id } => self.workshop_details(ticket, id),
            Command::Comments {
                ticket,
                id,
                creator_id,
                start,
            } => self.workshop_comments(ticket, id, creator_id, start),
            Command::Account => self.workshop_account(),
            Command::SignOut => self.workshop_sign_out(),
            Command::QrBegin { ticket } => self.workshop_qr_begin(ticket),
            Command::SignInCancel => self.workshop_signin_cancel(),
            Command::Password {
                ticket,
                account,
                password,
            } => self.workshop_password(ticket, account, password),
            Command::GuardCode { code } => self.workshop_guard_code(code),
            Command::Download { id } => self.workshop_download(id),
            Command::CancelDownload { id } => self.workshop_cancel_download(id),
            Command::DownloadAssets => self.workshop_download_assets(),
            Command::CancelAssets => self.workshop_cancel_assets(),
            Command::CheckUpdates { ticket, ids } => self.workshop_check_updates(ticket, ids),
            Command::CancelBrowsing => self.workshop_cancel_browsing(),
            Command::SetWallpaper { item } => {
                let response = self.place(item, &[], Parts::Linked);
                if let proto::ResponseBody::Err(body) = response.body {
                    crate::ui::workshop::notice(body.message);
                }
            }
        }
    }

    fn workshop_http(&mut self) -> Option<Http> {
        if self.shop.http.is_none() {
            match Http::new() {
                Ok(http) => self.shop.http = Some(http),
                Err(error) => {
                    tracing::warn!(%error, "cannot create Workshop HTTP client");
                }
            }
        }
        return self.shop.http.clone();
    }

    fn workshop_search(&mut self, ticket: u64, query: WorkshopQuery) {
        let Some(http) = self.workshop_http() else {
            post(Event::WorkshopEvent(ShopEvent::Search {
                ticket,
                result: Err(Failure::Offline),
            }));
            return;
        };
        let task = self.handle.spawn(async move {
            let result = workshop::search(&http, &query)
                .await
                .map_err(|error| classify(&error));
            post(Event::WorkshopEvent(ShopEvent::Search { ticket, result }));
        });
        self.track_browse(task);
    }

    fn workshop_details(&mut self, ticket: u64, id: u64) {
        let Some(http) = self.workshop_http() else {
            post(Event::WorkshopEvent(ShopEvent::Details {
                ticket,
                id,
                result: Err(Failure::Offline),
            }));
            return;
        };
        let task = self.handle.spawn(async move {
            let result = workshop::details(&http, id)
                .await
                .map_err(|error| classify(&error));
            post(Event::WorkshopEvent(ShopEvent::Details {
                ticket,
                id,
                result,
            }));
        });
        self.track_browse(task);
    }

    fn workshop_comments(&mut self, ticket: u64, id: u64, creator_id: String, start: u32) {
        let Some(http) = self.workshop_http() else {
            post(Event::WorkshopEvent(ShopEvent::Comments {
                ticket,
                id,
                start,
                result: Err(Failure::Offline),
            }));
            return;
        };
        let task = self.handle.spawn(async move {
            let result = workshop::comments(&http, &creator_id, id, start, 10)
                .await
                .map_err(|error| classify(&error));
            post(Event::WorkshopEvent(ShopEvent::Comments {
                ticket,
                id,
                start,
                result,
            }));
        });
        self.track_browse(task);
    }

    fn track_browse(&mut self, task: JoinHandle<()>) {
        self.shop.browse.retain(|task| !task.is_finished());
        self.shop.browse.push(task);
    }

    fn workshop_cancel_browsing(&mut self) {
        for task in self.shop.browse.drain(..) {
            task.abort();
        }
        self.shop.replies.clear();
    }

    fn workshop_check_updates(&mut self, ticket: u64, ids: Vec<u64>) {
        let Some(http) = self.workshop_http() else {
            post(Event::WorkshopEvent(ShopEvent::Updates {
                ticket,
                result: Err(Failure::Offline),
            }));
            return;
        };
        let root = self.paths.workshop_dir();
        self.handle.spawn(async move {
            let result = workshop::download::check_updates(&http, &root, &ids)
                .await
                .map(|checks| {
                    checks
                        .into_iter()
                        .filter(|check| check.update_available)
                        .map(|check| UpdateInfo {
                            id: check.id,
                            latest_updated: check.latest_updated,
                        })
                        .collect::<Vec<_>>()
                })
                .map_err(|error| classify(&error));
            post(Event::WorkshopEvent(ShopEvent::Updates { ticket, result }));
        });
    }

    pub(super) fn workshop_wind_down(&mut self) {
        self.workshop_signin_cancel();
        self.workshop_cancel_browsing();
        for preview in std::mem::take(&mut self.shop.previews).into_values() {
            preview.abort();
        }
        self.shop.steam.sign_out();
        self.shop = Runtime::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Item, ItemKind};
    use jiff::Timestamp;
    use proto::FillMode;
    use std::collections::BTreeMap;

    fn item(workshop: u64, title: &str) -> Item {
        return Item {
            id: crate::model::ItemId::nil(),
            kind: ItemKind::Video,
            path: "/tmp/item".to_string(),
            title: title.to_string(),
            added_at: Timestamp::UNIX_EPOCH,
            folder: None,
            mode: FillMode::Fill,
            modes: BTreeMap::new(),
            volume: 1.0,
            speed: 1.0,
            muted: true,
            still_time: 2.0,
            optimized: false,
            hotkey: None,
            favorite: false,
            used_at: None,
            width: 0,
            height: 0,
            duration: 0.0,
            fps: 0.0,
            codec: None,
            audio_codec: None,
            hdr: false,
            playable: true,
            needs_optimize: false,
            optimize_reason: None,
            workshop: Some(workshop),
            properties: BTreeMap::new(),
            bytes: None,
        };
    }

    #[test]
    fn typed_failures_map_to_the_right_messages() {
        assert_eq!(failure(FailureKind::Offline), Failure::Offline);
        assert_eq!(failure(FailureKind::NotOwned), Failure::NotOwned);
        assert_eq!(
            failure(FailureKind::SignInRequired),
            Failure::SignInRequired
        );
        assert_eq!(failure(FailureKind::NotFound), Failure::NotFound);
        assert_eq!(
            failure(FailureKind::InvalidPassword),
            Failure::Message(tr("Wrong Steam account name or password."))
        );
        assert_eq!(
            failure(FailureKind::InvalidGuardCode),
            Failure::Message(tr("Wrong code. Try again."))
        );
        assert_eq!(
            failure(FailureKind::SignInFailed),
            Failure::Message(tr("Couldn’t sign in to Steam. Try again."))
        );
        assert_eq!(
            failure(FailureKind::Message("detail".to_string())),
            Failure::Message("detail".to_string())
        );
    }

    #[test]
    fn locked_private_titles_are_left_out_of_the_workshop_library() {
        let items = [item(10, "Public"), item(20, "Secret")];
        let locked = library_entries(
            &items,
            false,
            |entry| entry.workshop == Some(20),
            |_| PathBuf::from("thumb"),
        );
        assert_eq!(locked[0].title, "Public");
        assert_eq!(locked[1].workshop, 20);
        assert_eq!(locked[1].title, "");
        assert_eq!(locked[1].thumb, None);
        let unlocked = library_entries(
            &items,
            true,
            |entry| entry.workshop == Some(20),
            |_| PathBuf::from("thumb"),
        );
        assert_eq!(unlocked[1].title, "Secret");
    }
}
