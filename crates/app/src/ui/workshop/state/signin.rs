use proto::WorkshopView;
use workshop::Guard;

use crate::i18n::tr;

use super::super::bridge::{Command, Failure, Secret, SignInEvent};
use super::State;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SignInMethod {
    Qr,
    Password,
}

#[derive(Clone, PartialEq, Debug)]
pub enum SignInStep {
    Qr {
        url: Option<String>,
        scanned: bool,
    },
    Password {
        error: Option<String>,
        busy: bool,
    },
    Guard {
        accepts_code: bool,
        accepts_confirmation: bool,
        preferred: Option<Guard>,
        error: Option<String>,
        busy: bool,
    },
}

#[derive(Clone, PartialEq, Debug)]
pub struct SignIn {
    pub ticket: u64,
    pub method: SignInMethod,
    pub step: SignInStep,
    pub pending: Option<u64>,
    pub failure: Option<Failure>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Account {
    Unknown,
    SignedOut,
    SignedIn,
}

impl State {
    pub fn open_signin(&mut self) -> Vec<Command> {
        if let Some(signin) = &self.signin {
            let ticket = signin.ticket;
            return vec![Command::QrBegin { ticket }];
        }
        let ticket = self.ticket();
        self.signin = Some(SignIn {
            ticket,
            method: SignInMethod::Qr,
            step: SignInStep::Qr {
                url: None,
                scanned: false,
            },
            pending: self.pending_download.take(),
            failure: None,
        });
        return vec![Command::QrBegin { ticket }];
    }

    pub fn close_signin(&mut self) -> Vec<Command> {
        self.pending_view = None;
        if self.signin.take().is_some() {
            return vec![Command::SignInCancel];
        }
        return Vec::new();
    }

    pub fn switch_method(&mut self, method: SignInMethod) {
        if let Some(signin) = self.signin.as_mut()
            && signin.method != method
            && !matches!(signin.step, SignInStep::Guard { .. })
        {
            signin.method = method;
            signin.failure = None;
            if method == SignInMethod::Qr && matches!(signin.step, SignInStep::Password { .. }) {
                signin.step = SignInStep::Qr {
                    url: None,
                    scanned: false,
                };
            } else if method == SignInMethod::Password
                && matches!(signin.step, SignInStep::Qr { .. })
            {
                signin.step = SignInStep::Password {
                    error: None,
                    busy: false,
                };
            }
        }
    }

    pub fn qr_again(&mut self) -> Vec<Command> {
        let Some(signin) = self.signin.as_mut() else {
            return Vec::new();
        };
        signin.method = SignInMethod::Qr;
        signin.step = SignInStep::Qr {
            url: None,
            scanned: false,
        };
        signin.failure = None;
        return vec![Command::QrBegin {
            ticket: signin.ticket,
        }];
    }

    pub fn submit_password(&mut self, account: &str, password: &str) -> Vec<Command> {
        let Some(signin) = self.signin.as_mut() else {
            return Vec::new();
        };
        signin.method = SignInMethod::Password;
        if account.trim().is_empty() || password.is_empty() {
            signin.step = SignInStep::Password {
                error: Some(tr("Enter your Steam account name and password.")),
                busy: false,
            };
            signin.failure = None;
            return Vec::new();
        }
        signin.step = SignInStep::Password {
            error: None,
            busy: true,
        };
        signin.failure = None;
        return vec![Command::Password {
            ticket: signin.ticket,
            account: account.trim().to_string(),
            password: Secret::new(password),
        }];
    }

    pub fn submit_guard(&mut self, code: &str) -> Vec<Command> {
        let Some(signin) = self.signin.as_mut() else {
            return Vec::new();
        };
        let SignInStep::Guard {
            accepts_code,
            accepts_confirmation,
            preferred,
            ..
        } = signin.step.clone()
        else {
            return Vec::new();
        };
        if code.trim().is_empty() {
            signin.step = SignInStep::Guard {
                accepts_code,
                accepts_confirmation,
                preferred,
                error: Some(tr("Enter the Steam Guard code.")),
                busy: false,
            };
            return Vec::new();
        }
        signin.step = SignInStep::Guard {
            accepts_code,
            accepts_confirmation,
            preferred,
            error: None,
            busy: true,
        };
        return vec![Command::GuardCode {
            code: code.trim().to_string(),
        }];
    }

    pub fn sign_out(&mut self) -> Vec<Command> {
        self.account = Account::SignedOut;
        self.account_name.clear();
        self.standings.clear();
        let mut commands = vec![Command::SignOut];
        commands.extend(self.set_view(WorkshopView::All));
        return commands;
    }

    pub(super) fn apply_account(&mut self, account: Option<String>) -> Vec<Command> {
        if let Some(name) = account {
            self.account = Account::SignedIn;
            self.account_name = name;
        } else {
            self.account = Account::SignedOut;
            self.account_name.clear();
        }
        let mut commands = self.ask_standing();
        if let Some(id) = self.pending_download.take() {
            commands.extend(self.download(id));
        }
        return commands;
    }

    pub(super) fn apply_signed_in(&mut self, name: String) -> Vec<Command> {
        self.account = Account::SignedIn;
        self.account_name = name;
        let pending = self.signin.take().and_then(|signin| signin.pending);
        let mut commands = self.ask_standing();
        if let Some(id) = pending {
            commands.extend(self.begin_download(id));
        }
        if let Some(view) = self.pending_view.take() {
            commands.extend(self.set_view(view));
        }
        return commands;
    }

    pub(super) fn apply_signin(&mut self, ticket: u64, event: SignInEvent) -> Vec<Command> {
        let Some(signin) = self.signin.as_mut() else {
            return Vec::new();
        };
        if signin.ticket != ticket {
            return Vec::new();
        }
        match event {
            SignInEvent::QrUrl(url) => {
                if signin.method == SignInMethod::Qr {
                    signin.step = SignInStep::Qr {
                        url: Some(url),
                        scanned: false,
                    };
                    signin.failure = None;
                }
            }
            SignInEvent::QrScanned => {
                if signin.method == SignInMethod::Qr
                    && let SignInStep::Qr { url, .. } = signin.step.clone()
                {
                    signin.step = SignInStep::Qr { url, scanned: true };
                }
            }
            SignInEvent::Guard {
                accepts_code,
                accepts_confirmation,
                preferred,
            } => {
                signin.method = SignInMethod::Password;
                signin.step = SignInStep::Guard {
                    accepts_code,
                    accepts_confirmation,
                    preferred,
                    error: None,
                    busy: false,
                };
            }
            SignInEvent::WrongCode => {
                if let SignInStep::Guard {
                    accepts_code,
                    accepts_confirmation,
                    preferred,
                    ..
                } = signin.step.clone()
                {
                    signin.step = SignInStep::Guard {
                        accepts_code,
                        accepts_confirmation,
                        preferred,
                        error: Some(tr("Wrong code. Try again.")),
                        busy: false,
                    };
                }
            }
        }
        return Vec::new();
    }

    pub(super) fn apply_signin_failed(&mut self, ticket: u64, failure: Failure) -> Vec<Command> {
        let Some(signin) = self.signin.as_mut() else {
            return Vec::new();
        };
        if signin.ticket != ticket {
            return Vec::new();
        }
        let message = failure.text();
        match signin.step.clone() {
            SignInStep::Guard {
                accepts_code,
                accepts_confirmation,
                preferred,
                ..
            } => {
                signin.step = SignInStep::Guard {
                    accepts_code,
                    accepts_confirmation,
                    preferred,
                    error: Some(message),
                    busy: false,
                };
            }
            SignInStep::Password { .. } => {
                signin.step = SignInStep::Password {
                    error: Some(message),
                    busy: false,
                };
            }
            SignInStep::Qr { .. } => {
                signin.failure = Some(failure);
            }
        }
        return Vec::new();
    }
}
