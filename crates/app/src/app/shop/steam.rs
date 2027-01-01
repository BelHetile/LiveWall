use std::sync::Arc;

use tokio::task::JoinHandle;
use workshop::{Queue, SteamSession, saved};

use super::classify;
use crate::app::{App, Event, post};
use crate::i18n::tr;
use crate::ui::workshop::{Command, DownloadChange, Event as ShopEvent, Failure};

#[derive(Default)]
pub(super) struct Steam {
    session: Option<SteamSession>,
    session_number: u64,
    queue: Option<Arc<Queue>>,
    waiting: Vec<Command>,
    resuming: Option<JoinHandle<()>>,
}

impl Steam {
    pub(super) fn waiting(&self) -> &[Command] {
        return &self.waiting;
    }

    pub(super) fn stop_waiting(&mut self, command: &Command) -> bool {
        let before = self.waiting.len();
        self.waiting.retain(|other| other != command);
        return self.waiting.len() != before;
    }

    pub(super) fn session_number(&self) -> u64 {
        return self.session_number;
    }

    pub(super) fn sign_out(&mut self) {
        if let Some(task) = self.resuming.take() {
            task.abort();
        }
        self.waiting.clear();
        self.drop_session();
    }

    fn drop_session(&mut self) {
        self.session = None;
        self.queue = None;
    }
}

async fn reply(session: &SteamSession, command: &Command) -> Result<ShopEvent, Failure> {
    let reply =
        match command {
            Command::Search { ticket, query } => workshop::account::search(session, query)
                .await
                .map(|page| ShopEvent::Search {
                    ticket: *ticket,
                    result: Ok(page),
                }),
            Command::Standing { id } => {
                workshop::account::standing(session, *id)
                    .await
                    .map(|standing| ShopEvent::Standing {
                        id: *id,
                        result: Ok(standing),
                    })
            }
            Command::Change { id, change } => workshop::account::change(session, *id, *change)
                .await
                .map(|()| ShopEvent::Changed {
                    id: *id,
                    result: Ok(()),
                }),
            _ => return Err(Failure::NotFound),
        };
    return reply.map_err(|error| classify(&error));
}

fn report_failure(command: &Command, failure: Failure) {
    let event = match command {
        Command::Search { ticket, .. } => ShopEvent::Search {
            ticket: *ticket,
            result: Err(failure),
        },
        Command::Standing { id } => ShopEvent::Standing {
            id: *id,
            result: Err(failure),
        },
        Command::Change { id, .. } => {
            crate::ui::workshop::notice(match &failure {
                Failure::SignInRequired => tr("Sign in to Steam to rate and save wallpapers."),
                other => other.text(),
            });
            ShopEvent::Changed {
                id: *id,
                result: Err(failure),
            }
        }
        _ => return,
    };
    post(Event::WorkshopEvent(event));
}

impl App {
    pub(super) fn workshop_steam(&mut self, command: Command, retry: bool) {
        let Some(session) = self.shop.steam.session.clone() else {
            self.workshop_wait_for_session(command);
            return;
        };
        if let Command::Download { id } = command {
            self.workshop_start_download(id, retry);
            return;
        }
        if command == Command::DownloadAssets {
            self.workshop_start_assets(retry);
            return;
        }
        let number = self.shop.steam.session_number;
        let outlives_browsing = matches!(command, Command::Change { .. });
        let task = self.handle.spawn(async move {
            match reply(&session, &command).await {
                Err(Failure::Offline) if retry => {
                    post(Event::WorkshopSessionStale { number, command });
                }
                Err(failure) => report_failure(&command, failure),
                Ok(event) => post(Event::WorkshopEvent(event)),
            }
        });
        if !outlives_browsing {
            self.track_browse(task);
        }
    }

    fn workshop_wait_for_session(&mut self, command: Command) {
        if command == Command::DownloadAssets {
            post(Event::WorkshopEvent(ShopEvent::Assets {
                change: DownloadChange::Queued,
            }));
        }
        if !self.shop.steam.waiting.contains(&command) {
            self.shop.steam.waiting.push(command);
        }
        if crate::dev::isolated() {
            self.workshop_session_unavailable(&Failure::SignInRequired);
        } else if self.shop.steam.resuming.is_none() {
            self.workshop_resume();
        }
    }

    fn workshop_resume(&mut self) {
        let login = match saved::load(&self.paths.steam_login_file()) {
            Ok(Some(login)) => login,
            Ok(None) => {
                self.workshop_session_unavailable(&Failure::SignInRequired);
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "cannot read the Steam login");
                self.workshop_session_unavailable(&Failure::SignInRequired);
                return;
            }
        };
        let task = self.handle.spawn(async move {
            match workshop::resume(&login, workshop::login::DEFAULT_DEVICE_NAME).await {
                Ok(session) => post(Event::WorkshopSessionReady { session }),
                Err(error) => {
                    let failure = match classify(&error) {
                        Failure::Offline => Failure::Offline,
                        _ => Failure::SignInRequired,
                    };
                    post(Event::WorkshopSessionUnavailable(failure));
                }
            }
        });
        self.shop.steam.resuming = Some(task);
    }

    pub(in crate::app) fn workshop_session_stale(&mut self, number: u64, command: Command) {
        if number == self.shop.steam.session_number {
            self.shop.steam.drop_session();
        }
        match &command {
            Command::Download { id } => {
                self.shop.jobs.remove(id);
            }
            Command::DownloadAssets => self.shop.assets = None,
            _ => {}
        }
        self.workshop_steam(command, false);
    }

    pub(in crate::app) fn workshop_signed_in(&mut self, session: SteamSession) {
        if let Err(error) = saved::save(&self.paths.steam_login_file(), &session.login()) {
            tracing::warn!(%error, "cannot save the Steam login");
        }
        let name = session.account_name().to_string();
        post(Event::WorkshopEvent(ShopEvent::SignedIn(name)));
        self.workshop_session_ready(session);
    }

    pub(in crate::app) fn workshop_session_ready(&mut self, session: SteamSession) {
        let steam = &mut self.shop.steam;
        if let Some(task) = steam.resuming.take() {
            task.abort();
        }
        steam.session_number += 1;
        steam.session = Some(session);
        steam.queue = None;
        for command in std::mem::take(&mut steam.waiting) {
            self.workshop_steam(command, false);
        }
    }

    pub(in crate::app) fn workshop_session_unavailable(&mut self, failure: &Failure) {
        self.shop.steam.resuming = None;
        for command in std::mem::take(&mut self.shop.steam.waiting) {
            match command {
                Command::Download { id } => self.workshop_fail(id, failure.clone()),
                Command::DownloadAssets => post(Event::WorkshopEvent(ShopEvent::Assets {
                    change: DownloadChange::Failed(failure.clone()),
                })),
                command => report_failure(&command, failure.clone()),
            }
        }
    }

    pub(super) fn workshop_queue(&mut self) -> Result<Arc<Queue>, Failure> {
        let steam = &mut self.shop.steam;
        if let Some(queue) = &steam.queue {
            return Ok(Arc::clone(queue));
        }
        let session = steam.session.clone().ok_or(Failure::SignInRequired)?;
        let queue = Queue::start(
            session,
            self.paths.workshop_dir(),
            workshop::Limits::default(),
        )
        .map_err(|error| {
            tracing::warn!(%error, "cannot start the Workshop download queue");
            return classify(&error);
        })?;
        return Ok(Arc::clone(steam.queue.insert(Arc::new(queue))));
    }
}
