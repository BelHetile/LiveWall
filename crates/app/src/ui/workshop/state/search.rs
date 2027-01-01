use proto::{WorkshopSort, WorkshopSpan, WorkshopView};
use workshop::browse::SearchItem;

use super::super::bridge::{Command, Failure};
use super::State;
use super::filters::Facet;
use super::signin::Account;

#[derive(Clone, PartialEq, Debug)]
pub enum Phase {
    Loading,
    Ready,
    LoadingMore,
    Failed(Failure),
    MoreFailed(Failure),
}

pub struct Results {
    pub items: Vec<SearchItem>,
    pub page: u32,
    pub pages: u32,
    pub total: u64,
    pub phase: Phase,
    ticket: u64,
}

impl Results {
    pub(super) fn loading(ticket: u64) -> Self {
        return Self {
            items: Vec::new(),
            page: 0,
            pages: 0,
            total: 0,
            phase: Phase::Loading,
            ticket,
        };
    }

    pub(super) fn has_more(&self) -> bool {
        return self.page < self.pages;
    }
}

impl State {
    pub(super) fn restart_search(&mut self) -> Vec<Command> {
        let ticket = self.ticket();
        self.results = Results::loading(ticket);
        return vec![Command::Search {
            ticket,
            query: self.filters.query(1),
        }];
    }

    pub fn set_query(&mut self, text: String) -> Vec<Command> {
        if self.filters.text == text {
            return Vec::new();
        }
        self.filters.text = text;
        return self.restart_search();
    }

    pub fn toggle_chip(&mut self, facet: Facet, value: &str) -> Vec<Command> {
        self.filters.toggle(facet, value);
        return self.restart_search();
    }

    pub fn reset_facet(&mut self, facet: Facet) -> Vec<Command> {
        self.filters.reset(facet);
        return self.restart_search();
    }

    pub fn set_view(&mut self, view: WorkshopView) -> Vec<Command> {
        if self.filters.view == view {
            return Vec::new();
        }
        if view != WorkshopView::All && self.account == Account::SignedOut {
            let commands = self.open_signin();
            self.pending_view = Some(view);
            return commands;
        }
        self.filters.view = view;
        return self.restart_search();
    }

    pub fn set_sort(&mut self, sort: WorkshopSort) -> Vec<Command> {
        if self.filters.sort == sort {
            return Vec::new();
        }
        self.filters.sort = sort;
        return self.restart_search();
    }

    pub fn set_span(&mut self, span: WorkshopSpan) -> Vec<Command> {
        if self.filters.span == span {
            return Vec::new();
        }
        self.filters.span = span;
        return self.restart_search();
    }

    pub fn clear_all(&mut self) -> Vec<Command> {
        self.filters.clear();
        return self.restart_search();
    }

    pub fn apply_tag(&mut self, tag: &str) -> Vec<Command> {
        if self.filters.set_tag(tag) {
            return self.restart_search();
        }
        return Vec::new();
    }

    pub fn apply_author(&mut self, name: &str) -> Vec<Command> {
        self.filters.set_author(name);
        return self.restart_search();
    }

    pub fn load_more(&mut self) -> Vec<Command> {
        if self.results.phase != Phase::Ready || !self.results.has_more() {
            return Vec::new();
        }
        return self.request_more();
    }

    pub fn retry_more(&mut self) -> Vec<Command> {
        if !matches!(self.results.phase, Phase::MoreFailed(_)) || !self.results.has_more() {
            return Vec::new();
        }
        return self.request_more();
    }

    fn request_more(&mut self) -> Vec<Command> {
        let ticket = self.results.ticket;
        let page = self.results.page + 1;
        self.results.phase = Phase::LoadingMore;
        return vec![Command::Search {
            ticket,
            query: self.filters.query(page),
        }];
    }

    pub(super) fn apply_search(
        &mut self,
        ticket: u64,
        result: Result<workshop::SearchPage, Failure>,
    ) -> Vec<Command> {
        if ticket != self.results.ticket {
            return Vec::new();
        }
        let loading_more = self.results.phase == Phase::LoadingMore;
        match result {
            Ok(page) => {
                if loading_more {
                    for item in page.items {
                        if !self.results.items.iter().any(|other| other.id == item.id) {
                            self.results.items.push(item);
                        }
                    }
                } else {
                    self.results.items = page.items;
                }
                self.results.page = page.page;
                self.results.pages = page.pages;
                self.results.total = page.total;
                self.results.phase = Phase::Ready;
                let rows: Vec<u64> = self.downloads.rows.iter().map(|row| row.id).collect();
                for id in rows {
                    self.sync_row_info(id);
                }
            }
            Err(Failure::SignInRequired) if self.filters.view != WorkshopView::All => {
                let view = self.filters.view;
                self.account = Account::SignedOut;
                self.account_name.clear();
                let mut commands = self.set_view(WorkshopView::All);
                commands.extend(self.set_view(view));
                return commands;
            }
            Err(failure) => {
                if loading_more {
                    self.results.phase = Phase::MoreFailed(failure);
                } else {
                    self.results.items.clear();
                    self.results.total = 0;
                    self.results.pages = 0;
                    self.results.phase = Phase::Failed(failure);
                }
            }
        }
        return Vec::new();
    }
}
