use workshop::details::{Comment, Details};
use workshop::{Change, Standing};

use crate::i18n::tr;

use super::super::bridge::{Command, Failure};
use super::Info;
use super::State;
use super::signin::Account;

#[derive(Clone, PartialEq, Debug)]
pub enum CommentPhase {
    Idle,
    Loading,
    Ready,
    LoadingMore,
    Failed(Failure),
    MoreFailed(Failure),
}

pub struct Comments {
    pub phase: CommentPhase,
    pub items: Vec<Comment>,
    pub total: u64,
    ticket: u64,
}

impl Comments {
    fn idle() -> Self {
        return Self {
            phase: CommentPhase::Idle,
            items: Vec::new(),
            total: 0,
            ticket: 0,
        };
    }
}

pub struct Detail {
    pub ticket: u64,
    pub info: Option<Details>,
    pub loading: bool,
    pub failed: Option<Failure>,
    pub comments_open: bool,
    pub comments: Comments,
}

impl State {
    pub fn selected_info(&self) -> Option<Info> {
        return self.info(self.selected?);
    }

    pub fn select(&mut self, id: u64) -> Vec<Command> {
        self.selected = Some(id);
        let mut commands = self.ensure_details(id);
        commands.extend(self.ask_standing());
        return commands;
    }

    pub(super) fn ask_standing(&self) -> Vec<Command> {
        if self.account != Account::SignedIn {
            return Vec::new();
        }
        return self
            .selected
            .filter(|id| !self.standings.contains_key(id))
            .map(|id| Command::Standing { id })
            .into_iter()
            .collect();
    }

    pub fn standing(&self, id: u64) -> Standing {
        return self.standings.get(&id).copied().unwrap_or_default();
    }

    pub fn can_change(&self, id: u64) -> bool {
        return self.account == Account::SignedOut || self.standings.contains_key(&id);
    }

    pub fn change(&mut self, id: u64, change: Change) -> Vec<Command> {
        if self.account == Account::SignedOut {
            return self.open_signin();
        }
        if !self.can_change(id) {
            return Vec::new();
        }
        let standing = self.standing(id);
        let changed = standing.with(change);
        if changed == standing {
            return Vec::new();
        }
        self.standings.insert(id, changed);
        return vec![Command::Change { id, change }];
    }

    pub fn close_details(&mut self) {
        self.selected = None;
    }

    pub fn retry_details(&mut self, id: u64) -> Vec<Command> {
        let retry = self.details.get(&id).is_some_and(|detail| {
            detail.info.is_none() && !detail.loading && detail.failed.is_some()
        });
        if retry {
            self.details.remove(&id);
        }
        return self.ensure_details(id);
    }

    pub(super) fn ensure_details(&mut self, id: u64) -> Vec<Command> {
        let fresh = self.details.get(&id).is_some_and(|detail| {
            detail.info.is_some() || detail.loading || detail.failed.is_some()
        });
        if fresh {
            return Vec::new();
        }
        let ticket = self.ticket();
        self.details.insert(
            id,
            Detail {
                ticket,
                info: None,
                loading: true,
                failed: None,
                comments_open: false,
                comments: Comments::idle(),
            },
        );
        return vec![Command::Details { ticket, id }];
    }

    pub fn toggle_comments(&mut self, id: u64) -> Vec<Command> {
        let creator_id = self.creator_id(id);
        let Some(detail) = self.details.get_mut(&id) else {
            return Vec::new();
        };
        detail.comments_open = !detail.comments_open;
        if !detail.comments_open {
            return Vec::new();
        }
        if !matches!(
            detail.comments.phase,
            CommentPhase::Idle | CommentPhase::Failed(_)
        ) {
            return Vec::new();
        }
        if creator_id.is_empty() {
            detail.comments.phase =
                CommentPhase::Failed(Failure::Message(tr("Comments are unavailable.")));
            return Vec::new();
        }
        let ticket = self.ticket();
        let Some(detail) = self.details.get_mut(&id) else {
            return Vec::new();
        };
        detail.comments.ticket = ticket;
        detail.comments.phase = CommentPhase::Loading;
        return vec![Command::Comments {
            ticket,
            id,
            creator_id,
            start: 0,
        }];
    }

    pub fn load_more_comments(&mut self, id: u64) -> Vec<Command> {
        let creator_id = self.creator_id(id);
        let Some(detail) = self.details.get(&id) else {
            return Vec::new();
        };
        let count = detail.comments.items.len();
        if detail.comments.phase != CommentPhase::Ready
            || count as u64 >= detail.comments.total
            || creator_id.is_empty()
        {
            return Vec::new();
        }
        let ticket = self.ticket();
        let Some(detail) = self.details.get_mut(&id) else {
            return Vec::new();
        };
        detail.comments.ticket = ticket;
        detail.comments.phase = CommentPhase::LoadingMore;
        let start = u32::try_from(count).unwrap_or(u32::MAX);
        return vec![Command::Comments {
            ticket,
            id,
            creator_id,
            start,
        }];
    }

    pub fn retry_comments(&mut self, id: u64) -> Vec<Command> {
        let Some(detail) = self.details.get(&id) else {
            return Vec::new();
        };
        let phase = detail.comments.phase.clone();
        if !matches!(phase, CommentPhase::Failed(_) | CommentPhase::MoreFailed(_)) {
            return Vec::new();
        }
        let creator_id = self.creator_id(id);
        if creator_id.is_empty() {
            return Vec::new();
        }
        let start = if matches!(phase, CommentPhase::MoreFailed(_)) {
            u32::try_from(detail.comments.items.len()).unwrap_or(0)
        } else {
            0
        };
        let ticket = self.ticket();
        let Some(detail) = self.details.get_mut(&id) else {
            return Vec::new();
        };
        detail.comments.ticket = ticket;
        detail.comments.phase = if start == 0 {
            CommentPhase::Loading
        } else {
            CommentPhase::LoadingMore
        };
        return vec![Command::Comments {
            ticket,
            id,
            creator_id,
            start,
        }];
    }

    pub(super) fn creator_id(&self, id: u64) -> String {
        return self
            .info(id)
            .map_or_else(String::new, |info| info.creator_id);
    }

    pub(super) fn apply_details(
        &mut self,
        ticket: u64,
        id: u64,
        result: Result<Details, Failure>,
    ) -> Vec<Command> {
        let Some(detail) = self.details.get_mut(&id) else {
            return Vec::new();
        };
        if detail.ticket != ticket {
            return Vec::new();
        }
        detail.loading = false;
        match result {
            Ok(info) => {
                detail.info = Some(info);
                detail.failed = None;
            }
            Err(failure) => {
                detail.failed = Some(failure);
                return Vec::new();
            }
        }
        self.sync_row_info(id);
        return Vec::new();
    }

    pub(super) fn apply_comments(
        &mut self,
        ticket: u64,
        id: u64,
        start: u32,
        result: Result<workshop::CommentPage, Failure>,
    ) -> Vec<Command> {
        let Some(detail) = self.details.get_mut(&id) else {
            return Vec::new();
        };
        if detail.comments.ticket != ticket {
            return Vec::new();
        }
        let more = start > 0 || detail.comments.phase == CommentPhase::LoadingMore;
        match result {
            Ok(page) => {
                if more {
                    for comment in page.comments {
                        if !detail
                            .comments
                            .items
                            .iter()
                            .any(|other| other.id == comment.id)
                        {
                            detail.comments.items.push(comment);
                        }
                    }
                } else {
                    detail.comments.items = page.comments;
                }
                detail.comments.total = page.total;
                detail.comments.phase = CommentPhase::Ready;
            }
            Err(failure) => {
                detail.comments.phase = if more {
                    CommentPhase::MoreFailed(failure)
                } else {
                    CommentPhase::Failed(failure)
                };
            }
        }
        return Vec::new();
    }
}
