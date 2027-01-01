use std::collections::HashMap;

use proto::WorkshopView;
use workshop::browse::SearchItem;
use workshop::details::Details;
use workshop::{Kind, Standing};

use crate::model::ItemId;

use super::bridge::{Command, DownloadChange, Event, LibraryEntry};

use self::downloads::{DownloadRow, Downloads, Updates};
use self::search::Results;

mod details;
mod downloads;
mod filters;
mod search;
mod signin;

#[cfg(test)]
mod tests;

pub use self::details::{CommentPhase, Detail};
pub use self::filters::{
    FACETS, Facet, Filters, PopoverKind, PopoverRow, SORTS, SPANS, VIEWS, sort_title, span_title,
    view_title,
};
pub use self::search::Phase;
pub use self::signin::{Account, SignIn, SignInMethod, SignInStep};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Badge {
    Download,
    Update,
    InLibrary,
    Progress(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Primary {
    Download,
    Downloading(u32),
    Update,
    SetWallpaper(ItemId),
}

pub struct Info {
    pub id: u64,
    pub title: String,
    pub preview: String,
    pub author: String,
    pub creator_id: String,
    pub size: u64,
    pub subscriptions: u64,
    pub stars: Option<u8>,
    pub votes: u64,
    pub comments: u64,
    pub updated: i64,
    pub tags: Vec<String>,
    pub kind: Option<Kind>,
    pub description: String,
}

pub struct State {
    pub filters: Filters,
    pub results: Results,
    pub selected: Option<u64>,
    pub details: HashMap<u64, Detail>,
    pub library: Vec<LibraryEntry>,
    pub downloads: Downloads,
    pub account: Account,
    pub account_name: String,
    pub signin: Option<SignIn>,
    pub pending_download: Option<u64>,
    pub pending_view: Option<WorkshopView>,
    pub standings: HashMap<u64, Standing>,
    next_ticket: u64,
}

impl Default for State {
    fn default() -> Self {
        return Self::new();
    }
}

impl State {
    pub fn new() -> Self {
        return Self {
            filters: Filters::default(),
            results: Results::loading(0),
            selected: None,
            details: HashMap::new(),
            library: Vec::new(),
            downloads: Downloads::new(),
            account: Account::Unknown,
            account_name: String::new(),
            signin: None,
            pending_download: None,
            pending_view: None,
            standings: HashMap::new(),
            next_ticket: 1,
        };
    }

    pub(super) fn ticket(&mut self) -> u64 {
        let ticket = self.next_ticket;
        self.next_ticket += 1;
        return ticket;
    }

    pub fn open(&mut self) -> Vec<Command> {
        let account = Command::Account;
        let mut commands = vec![account];
        commands.extend(self.restart_search());
        return commands;
    }

    pub fn entry(&self, id: u64) -> Option<&LibraryEntry> {
        return self.library.iter().find(|entry| entry.workshop == id);
    }

    pub fn in_library(&self, id: u64) -> bool {
        return self.entry(id).is_some();
    }

    pub fn has_update(&self, id: u64) -> bool {
        return self.in_library(id) && self.downloads.outdated(id);
    }

    pub fn busy_row(&self, id: u64) -> Option<&DownloadRow> {
        return self.downloads.row(id).filter(|row| row.busy());
    }

    pub fn badge(&self, id: u64) -> Badge {
        if let Some(row) = self.busy_row(id) {
            return Badge::Progress(row.stage.percent());
        }
        if self.in_library(id) {
            return if self.has_update(id) {
                Badge::Update
            } else {
                Badge::InLibrary
            };
        }
        return Badge::Download;
    }

    pub fn primary(&self, id: u64) -> Primary {
        if let Some(row) = self.busy_row(id) {
            return Primary::Downloading(row.stage.percent());
        }
        if let Some(entry) = self.entry(id) {
            return if self.has_update(id) {
                Primary::Update
            } else {
                Primary::SetWallpaper(entry.item)
            };
        }
        return Primary::Download;
    }

    fn search_item(&self, id: u64) -> Option<&SearchItem> {
        return self.results.items.iter().find(|item| item.id == id);
    }

    pub fn info(&self, id: u64) -> Option<Info> {
        let search = self.search_item(id);
        let detail = self
            .details
            .get(&id)
            .and_then(|detail| detail.info.as_ref());
        let entry = self.entry(id);
        if search.is_none() && detail.is_none() && entry.is_none() {
            return None;
        }
        let kind = detail
            .and_then(Details::kind)
            .or_else(|| search.and_then(SearchItem::kind));
        let preview = detail
            .map(|detail| detail.preview_url.clone())
            .filter(|url| !url.is_empty())
            .or_else(|| search.map(|item| item.preview_url.clone()))
            .unwrap_or_default();
        let creator_id = detail
            .map(|detail| detail.creator_id.clone())
            .or_else(|| search.map(|item| item.creator_id.clone()))
            .unwrap_or_default();
        let author = detail
            .and_then(|detail| detail.creator_name.clone())
            .or_else(|| search.and_then(|item| item.creator_name.clone()))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| creator_id.clone());
        let tags = detail
            .map(|detail| detail.tags.clone())
            .or_else(|| search.map(|item| item.tags.clone()))
            .unwrap_or_default();
        return Some(Info {
            id,
            title: detail
                .map(|detail| detail.title.clone())
                .or_else(|| search.map(|item| item.title.clone()))
                .or_else(|| entry.map(|entry| entry.title.clone()))
                .unwrap_or_else(|| id.to_string()),
            preview,
            author,
            creator_id,
            size: detail
                .map(|detail| detail.size)
                .or_else(|| search.map(|item| item.size))
                .unwrap_or(0),
            subscriptions: detail
                .map(|detail| detail.subscriptions)
                .or_else(|| search.map(|item| item.subscriptions))
                .unwrap_or(0),
            stars: detail.and_then(|detail| detail.rating_stars).or_else(|| {
                search.and_then(|item| u8::try_from(item.star_rating).ok().filter(|s| *s > 0))
            }),
            votes: detail
                .and_then(|detail| detail.ratings_count)
                .or_else(|| search.map(|item| item.total_votes))
                .unwrap_or(0),
            comments: search.map_or(0, |item| item.comments),
            updated: detail
                .map(|detail| detail.time_updated)
                .or_else(|| search.map(|item| item.time_updated))
                .unwrap_or(0),
            tags,
            kind,
            description: detail
                .map(|detail| detail.description.clone())
                .or_else(|| search.map(|item| item.short_description.clone()))
                .unwrap_or_default(),
        });
    }

    pub fn set_wallpaper(item: ItemId) -> Vec<Command> {
        return vec![Command::SetWallpaper { item }];
    }

    pub fn apply(&mut self, event: Event) -> Vec<Command> {
        match event {
            Event::Search { ticket, result } => self.apply_search(ticket, result),
            Event::Details { ticket, id, result } => self.apply_details(ticket, id, result),
            Event::Comments {
                ticket,
                id,
                start,
                result,
            } => self.apply_comments(ticket, id, start, result),
            Event::Account(account) => self.apply_account(account),
            Event::SignedIn(name) => self.apply_signed_in(name),
            Event::Standing { id, result } => {
                if let Ok(standing) = result {
                    self.standings.insert(id, standing);
                }
                Vec::new()
            }
            Event::Changed { id, result } => {
                if result.is_ok() {
                    return Vec::new();
                }
                self.standings.remove(&id);
                vec![Command::Standing { id }]
            }
            Event::SignIn { ticket, event } => self.apply_signin(ticket, event),
            Event::SignInFailed { ticket, failure } => self.apply_signin_failed(ticket, failure),
            Event::Download { id, change } => {
                self.apply_download(id, change);
                Vec::new()
            }
            Event::Assets { change } => {
                self.downloads.assets = match change {
                    DownloadChange::Cancelled => None,
                    other => Some(other),
                };
                Vec::new()
            }
            Event::Updates { ticket, result } => {
                if ticket != self.downloads.updates_ticket {
                    return Vec::new();
                }
                self.downloads.updates = match result {
                    Ok(list) => Updates::Done(list),
                    Err(failure) => Updates::Failed(failure),
                };
                Vec::new()
            }
            Event::Library(entries) => {
                self.library = entries;
                Vec::new()
            }
        }
    }
}
