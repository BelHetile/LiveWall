use tokio::sync::mpsc;
use workshop::{Guard, PasswordLogin, QrEvent, QrSession, saved};

use super::classify;
use crate::app::{App, Event, post};
use crate::i18n::tr;
use crate::ui::workshop::{Event as ShopEvent, Failure, Secret, SignInEvent};

fn isolated_refusal() -> Failure {
    return Failure::Message(tr(
        "Steam sign-in is disabled while the desktop is isolated.",
    ));
}

impl App {
    pub(super) fn workshop_account(&mut self) {
        if crate::dev::isolated() {
            post(Event::WorkshopEvent(ShopEvent::Account(None)));
            return;
        }
        let account = match saved::load(&self.paths.steam_login_file()) {
            Ok(login) => login.map(|login| login.account_name),
            Err(error) => {
                tracing::warn!(%error, "cannot read the Steam login");
                None
            }
        };
        post(Event::WorkshopEvent(ShopEvent::Account(account)));
    }

    pub(super) fn workshop_sign_out(&mut self) {
        self.shop.steam.sign_out();
        self.shop.jobs.clear();
        self.shop.assets = None;
        self.shop.importing.clear();
        self.shop.failed.clear();
        if crate::dev::isolated() {
            post(Event::WorkshopEvent(ShopEvent::Account(None)));
            return;
        }
        if let Err(error) = saved::remove(&self.paths.steam_login_file()) {
            tracing::warn!(%error, "cannot clear the Steam login");
        }
        post(Event::WorkshopEvent(ShopEvent::Account(None)));
    }

    pub(super) fn workshop_signin_cancel(&mut self) {
        if let Some(task) = self.shop.signin.take() {
            task.abort();
        }
        self.shop.guard = None;
    }

    pub(super) fn workshop_qr_begin(&mut self, ticket: u64) {
        self.workshop_signin_cancel();
        if crate::dev::isolated() {
            post(Event::WorkshopEvent(ShopEvent::SignInFailed {
                ticket,
                failure: isolated_refusal(),
            }));
            return;
        }
        let task = self.handle.spawn(async move {
            let outcome = match QrSession::begin(workshop::login::DEFAULT_DEVICE_NAME).await {
                Ok(session) => {
                    post(Event::WorkshopEvent(ShopEvent::SignIn {
                        ticket,
                        event: SignInEvent::QrUrl(session.challenge_url().to_string()),
                    }));
                    session
                        .wait(|event| {
                            let event = match event {
                                QrEvent::NewUrl(url) => SignInEvent::QrUrl(url),
                                QrEvent::Scanned => SignInEvent::QrScanned,
                            };
                            post(Event::WorkshopEvent(ShopEvent::SignIn { ticket, event }));
                        })
                        .await
                }
                Err(error) => Err(error),
            };
            match outcome {
                Ok(session) => post(Event::WorkshopSignedIn(session)),
                Err(error) => post(Event::WorkshopEvent(ShopEvent::SignInFailed {
                    ticket,
                    failure: classify(&error),
                })),
            }
        });
        self.shop.signin = Some(task);
    }

    pub(super) fn workshop_password(&mut self, ticket: u64, account: String, password: Secret) {
        self.workshop_signin_cancel();
        if crate::dev::isolated() {
            post(Event::WorkshopEvent(ShopEvent::SignInFailed {
                ticket,
                failure: isolated_refusal(),
            }));
            return;
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        self.shop.guard = Some(tx);
        let task = self.handle.spawn(async move {
            let login = workshop::password_login(
                &account,
                password.expose(),
                workshop::login::DEFAULT_DEVICE_NAME,
            )
            .await;
            let prompt = match login {
                Ok(PasswordLogin::Done(session)) => {
                    post(Event::WorkshopSignedIn(session));
                    return;
                }
                Ok(PasswordLogin::Guard(prompt)) => prompt,
                Err(error) => {
                    post(Event::WorkshopEvent(ShopEvent::SignInFailed {
                        ticket,
                        failure: classify(&error),
                    }));
                    return;
                }
            };
            let accepts_code = prompt.accepts_code();
            post(Event::WorkshopEvent(ShopEvent::SignIn {
                ticket,
                event: SignInEvent::Guard {
                    accepts_code,
                    accepts_confirmation: prompt.accepts_confirmation(),
                    preferred: prompt.preferred_code(),
                },
            }));
            let tokens = if accepts_code {
                let kind = prompt.preferred_code().unwrap_or(Guard::DeviceCode);
                let poll = prompt.wait_tokens();
                tokio::pin!(poll);
                loop {
                    tokio::select! {
                        biased;
                        result = &mut poll => break result,
                        code = rx.recv() => {
                            let Some(code) = code else {
                                return;
                            };
                            match prompt.submit_code(&code, kind).await {
                                Ok(()) => {}
                                Err(error) if error.is_invalid_guard_code() => {
                                    post(Event::WorkshopEvent(ShopEvent::SignIn {
                                        ticket,
                                        event: SignInEvent::WrongCode,
                                    }));
                                }
                                Err(error) => {
                                    post(Event::WorkshopEvent(ShopEvent::SignInFailed {
                                        ticket,
                                        failure: classify(&error),
                                    }));
                                    return;
                                }
                            }
                        }
                    }
                }
            } else {
                prompt.wait_tokens().await
            };
            let outcome = match tokens {
                Ok(tokens) => prompt.finish(tokens).await,
                Err(error) => Err(error),
            };
            match outcome {
                Ok(session) => post(Event::WorkshopSignedIn(session)),
                Err(error) => post(Event::WorkshopEvent(ShopEvent::SignInFailed {
                    ticket,
                    failure: classify(&error),
                })),
            }
        });
        self.shop.signin = Some(task);
    }

    pub(super) fn workshop_guard_code(&mut self, code: String) {
        if let Some(tx) = &self.shop.guard
            && tx.send(code).is_err()
        {
            tracing::warn!("Steam Guard code receiver stopped");
        }
    }
}
