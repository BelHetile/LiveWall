use std::path::PathBuf;

use proto::{
    WorkshopQuery, WorkshopRating, WorkshopSort, WorkshopSpan, WorkshopType, WorkshopView,
};
use workshop::catalog::{FEATURES, GENRES, RESOLUTIONS};

use crate::i18n::key;
use crate::model::ItemId;

use super::super::bridge::DownloadChange;
use super::State;
use super::downloads::DownloadRow;

pub const VIEWS: [WorkshopView; 5] = [
    WorkshopView::All,
    WorkshopView::Subscribed,
    WorkshopView::Favorites,
    WorkshopView::Following,
    WorkshopView::Friends,
];
pub const SORTS: [WorkshopSort; 5] = [
    WorkshopSort::Popular,
    WorkshopSort::TopRated,
    WorkshopSort::Recent,
    WorkshopSort::Updated,
    WorkshopSort::Subscribed,
];
pub const SPANS: [WorkshopSpan; 5] = [
    WorkshopSpan::Today,
    WorkshopSpan::Week,
    WorkshopSpan::Month,
    WorkshopSpan::Year,
    WorkshopSpan::All,
];

pub fn view_title(view: WorkshopView) -> &'static str {
    return match view {
        WorkshopView::All => key("All Wallpapers"),
        WorkshopView::Subscribed => key("Subscribed"),
        WorkshopView::Favorites => key("Favorites"),
        WorkshopView::Following => key("Creators I Follow"),
        WorkshopView::Friends => key("Friends’ Favorites"),
    };
}

pub fn sort_title(sort: WorkshopSort) -> &'static str {
    return match sort {
        WorkshopSort::Popular => key("Most Popular"),
        WorkshopSort::TopRated => key("Top Rated"),
        WorkshopSort::Recent => key("Most Recent"),
        WorkshopSort::Updated => key("Last Updated"),
        WorkshopSort::Subscribed => key("Most Subscribed"),
    };
}

pub fn span_title(span: WorkshopSpan) -> &'static str {
    return match span {
        WorkshopSpan::Today => key("Today"),
        WorkshopSpan::Week => key("This Week"),
        WorkshopSpan::Month => key("This Month"),
        WorkshopSpan::Year => key("This Year"),
        WorkshopSpan::All => key("All Time"),
    };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Facet {
    Type,
    Genre,
    Resolution,
    Rating,
    Features,
}

pub const FACETS: [Facet; 5] = [
    Facet::Type,
    Facet::Genre,
    Facet::Resolution,
    Facet::Rating,
    Facet::Features,
];

pub struct Section {
    pub heading: Option<&'static str>,
    pub options: &'static [&'static str],
}

const TYPE_KEYS: [&str; 4] = [key("Scene"), key("Video"), key("Web"), key("Preset")];
const GENRE_KEYS: [&str; 25] = [
    key("Abstract"),
    key("Animal"),
    key("Anime"),
    key("Cartoon"),
    key("CGI"),
    key("Cyberpunk"),
    key("Fantasy"),
    key("Game"),
    key("Girls"),
    key("Guys"),
    key("Landscape"),
    key("Medieval"),
    key("Memes"),
    key("MMD"),
    key("Music"),
    key("Nature"),
    key("Pixel art"),
    key("Relaxing"),
    key("Retro"),
    key("Sci-Fi"),
    key("Sports"),
    key("Technology"),
    key("Television"),
    key("Vehicle"),
    key("Unspecified"),
];
const RATING_KEYS: [&str; 3] = [key("Everyone"), key("Questionable"), key("Mature")];
const FEATURE_KEYS: [&str; 5] = [
    key("Approved"),
    key("Audio responsive"),
    key("Customizable"),
    key("Media Integration"),
    key("User Shortcut"),
];
const TYPE_SECTIONS: [Section; 1] = [Section {
    heading: None,
    options: &TYPE_KEYS,
}];
const GENRE_SECTIONS: [Section; 1] = [Section {
    heading: None,
    options: &GENRE_KEYS,
}];
pub(super) const RESOLUTION_SECTIONS: [Section; 6] = [
    Section {
        heading: Some(key("Widescreen")),
        options: &[key("1920 x 1080"), key("2560 x 1440"), key("3840 x 2160")],
    },
    Section {
        heading: Some(key("Ultrawide")),
        options: &[key("Ultrawide 2560 x 1080"), key("Ultrawide 3440 x 1440")],
    },
    Section {
        heading: Some(key("Two monitors")),
        options: &[
            key("Dual 3840 x 1080"),
            key("Dual 5120 x 1440"),
            key("Dual 7680 x 2160"),
        ],
    },
    Section {
        heading: Some(key("Three monitors")),
        options: &[
            key("Triple 5760 x 1080"),
            key("Triple 7680 x 1440"),
            key("Triple 11520 x 2160"),
        ],
    },
    Section {
        heading: Some(key("Portrait")),
        options: &[
            key("Portrait 1080 x 1920"),
            key("Portrait 1440 x 2560"),
            key("Portrait 2160 x 3840"),
        ],
    },
    Section {
        heading: Some(key("Other")),
        options: &[key("Dynamic resolution"), key("Other resolution")],
    },
];
const RATING_SECTIONS: [Section; 1] = [Section {
    heading: None,
    options: &RATING_KEYS,
}];
const FEATURE_SECTIONS: [Section; 1] = [Section {
    heading: Some(key("Must have all of these")),
    options: &FEATURE_KEYS,
}];

impl Facet {
    pub fn title(self) -> &'static str {
        return match self {
            Self::Type => key("Type"),
            Self::Genre => key("Genre"),
            Self::Resolution => key("Resolution"),
            Self::Rating => key("Age rating"),
            Self::Features => key("Features"),
        };
    }

    pub fn sections(self) -> &'static [Section] {
        return match self {
            Self::Type => &TYPE_SECTIONS,
            Self::Genre => &GENRE_SECTIONS,
            Self::Resolution => &RESOLUTION_SECTIONS,
            Self::Rating => &RATING_SECTIONS,
            Self::Features => &FEATURE_SECTIONS,
        };
    }
}

fn workshop_type(value: &str) -> Option<WorkshopType> {
    return match value {
        "Scene" => Some(WorkshopType::Scene),
        "Video" => Some(WorkshopType::Video),
        "Web" => Some(WorkshopType::Web),
        "Preset" => Some(WorkshopType::Preset),
        _ => None,
    };
}

fn workshop_rating(value: &str) -> Option<WorkshopRating> {
    return match value {
        "Everyone" => Some(WorkshopRating::Everyone),
        "Questionable" => Some(WorkshopRating::Questionable),
        "Mature" => Some(WorkshopRating::Mature),
        _ => None,
    };
}

#[derive(Clone, PartialEq, Debug)]
pub struct Filters {
    pub view: WorkshopView,
    pub types: Vec<WorkshopType>,
    pub genres: Vec<String>,
    pub resolutions: Vec<String>,
    pub ratings: Vec<WorkshopRating>,
    pub features: Vec<String>,
    pub sort: WorkshopSort,
    pub span: WorkshopSpan,
    pub text: String,
}

impl Default for Filters {
    fn default() -> Self {
        return Self {
            view: WorkshopView::All,
            types: Vec::new(),
            genres: Vec::new(),
            resolutions: Vec::new(),
            ratings: vec![WorkshopRating::Everyone],
            features: Vec::new(),
            sort: WorkshopSort::Popular,
            span: WorkshopSpan::Week,
            text: String::new(),
        };
    }
}

impl Filters {
    pub fn query(&self, page: u32) -> WorkshopQuery {
        return WorkshopQuery {
            view: self.view,
            text: self.text.clone(),
            types: self.types.clone(),
            genres: self.genres.clone(),
            resolutions: self.resolutions.clone(),
            ratings: self.ratings.clone(),
            features: self.features.clone(),
            sort: self.sort,
            span: self.span,
            page,
        };
    }

    pub fn has(&self, facet: Facet, value: &str) -> bool {
        return match facet {
            Facet::Type => workshop_type(value).is_some_and(|value| self.types.contains(&value)),
            Facet::Genre => self.genres.iter().any(|other| other == value),
            Facet::Resolution => self.resolutions.iter().any(|other| other == value),
            Facet::Rating => {
                workshop_rating(value).is_some_and(|value| self.ratings.contains(&value))
            }
            Facet::Features => self.features.iter().any(|other| other == value),
        };
    }

    pub fn toggle(&mut self, facet: Facet, value: &str) {
        match facet {
            Facet::Type => {
                let Some(value) = workshop_type(value) else {
                    return;
                };
                toggle_from(&mut self.types, value);
            }
            Facet::Genre => toggle_value(&mut self.genres, value),
            Facet::Resolution => toggle_value(&mut self.resolutions, value),
            Facet::Rating => {
                let Some(value) = workshop_rating(value) else {
                    return;
                };
                toggle_from(&mut self.ratings, value);
            }
            Facet::Features => toggle_value(&mut self.features, value),
        }
    }

    pub fn reset(&mut self, facet: Facet) {
        match facet {
            Facet::Type => self.types.clear(),
            Facet::Genre => self.genres.clear(),
            Facet::Resolution => self.resolutions.clear(),
            Facet::Rating => self.ratings = vec![WorkshopRating::Everyone],
            Facet::Features => self.features.clear(),
        }
    }

    pub fn clear(&mut self) {
        for facet in FACETS {
            self.reset(facet);
        }
        self.text.clear();
        self.view = WorkshopView::All;
    }

    pub fn changed(&self, facet: Facet) -> bool {
        return match facet {
            Facet::Type => !self.types.is_empty(),
            Facet::Genre => !self.genres.is_empty(),
            Facet::Resolution => !self.resolutions.is_empty(),
            Facet::Rating => {
                !(self.ratings.len() == 1 && self.ratings[0] == WorkshopRating::Everyone)
            }
            Facet::Features => !self.features.is_empty(),
        };
    }

    pub fn any_changed(&self) -> bool {
        return FACETS.into_iter().any(|facet| self.changed(facet));
    }

    pub fn narrowed(&self) -> bool {
        return self.any_changed() || !self.text.is_empty() || self.view != WorkshopView::All;
    }

    pub fn picked(&self, facet: Facet) -> Vec<&'static str> {
        return match facet {
            Facet::Type => self
                .types
                .iter()
                .map(|value| match value {
                    WorkshopType::Scene => "Scene",
                    WorkshopType::Video => "Video",
                    WorkshopType::Web => "Web",
                    WorkshopType::Preset => "Preset",
                })
                .collect(),
            Facet::Genre => self
                .genres
                .iter()
                .filter_map(|value| known(&GENRES, value))
                .collect(),
            Facet::Resolution => self
                .resolutions
                .iter()
                .filter_map(|value| known(&RESOLUTIONS, value))
                .collect(),
            Facet::Rating => self
                .ratings
                .iter()
                .map(|value| match value {
                    WorkshopRating::Everyone => "Everyone",
                    WorkshopRating::Questionable => "Questionable",
                    WorkshopRating::Mature => "Mature",
                })
                .collect(),
            Facet::Features => self
                .features
                .iter()
                .filter_map(|value| known(&FEATURES, value))
                .collect(),
        };
    }

    pub fn set_tag(&mut self, tag: &str) -> bool {
        for facet in FACETS {
            if facet
                .sections()
                .iter()
                .any(|section| section.options.contains(&tag))
            {
                self.reset(facet);
                self.toggle(facet, tag);
                return true;
            }
        }
        return false;
    }

    pub fn set_author(&mut self, name: &str) {
        self.text = name.to_string();
    }
}

fn toggle_value(list: &mut Vec<String>, value: &str) {
    if let Some(index) = list.iter().position(|other| other == value) {
        list.remove(index);
        return;
    }
    list.push(value.to_string());
}

fn toggle_from<T: PartialEq + Clone>(list: &mut Vec<T>, value: T) {
    if let Some(index) = list.iter().position(|other| *other == value) {
        list.remove(index);
        return;
    }
    list.push(value);
}

fn known(list: &[&'static str], value: &str) -> Option<&'static str> {
    return list.iter().copied().find(|other| *other == value);
}

pub struct PopoverRow {
    pub id: u64,
    pub title: String,
    pub preview: String,
    pub thumb: Option<PathBuf>,
    pub kind: PopoverKind,
}

pub enum PopoverKind {
    Job {
        stage: DownloadChange,
        percent: u32,
        update: bool,
        library: Option<ItemId>,
    },
    Assets(DownloadChange),
    Installed {
        update: bool,
    },
}

impl State {
    pub fn popover_rows(&self) -> Vec<PopoverRow> {
        let mut rows = Vec::new();
        let job = |row: &DownloadRow| -> PopoverRow {
            return PopoverRow {
                id: row.id,
                title: row.title.clone(),
                preview: row.preview.clone(),
                thumb: None,
                kind: PopoverKind::Job {
                    stage: row.stage.clone(),
                    percent: row.stage.percent(),
                    update: self.has_update(row.id),
                    library: self.entry(row.id).map(|entry| entry.item),
                },
            };
        };
        for row in self
            .downloads
            .rows
            .iter()
            .filter(|row| row.busy() || row.stage.failure().is_some())
        {
            rows.push(job(row));
        }
        if let Some(change) = self.downloads.assets.clone() {
            rows.push(PopoverRow {
                id: 0,
                title: String::new(),
                preview: String::new(),
                thumb: None,
                kind: PopoverKind::Assets(change),
            });
        }
        for row in self
            .downloads
            .rows
            .iter()
            .filter(|row| row.stage == DownloadChange::Done)
        {
            rows.push(job(row));
        }
        for entry in &self.library {
            if rows.iter().any(|row| row.id == entry.workshop) {
                continue;
            }
            let info = self.info(entry.workshop);
            rows.push(PopoverRow {
                id: entry.workshop,
                title: info
                    .as_ref()
                    .map_or_else(|| entry.title.clone(), |info| info.title.clone()),
                preview: info
                    .as_ref()
                    .map(|info| info.preview.clone())
                    .unwrap_or_default(),
                thumb: entry.thumb.clone(),
                kind: PopoverKind::Installed {
                    update: self.has_update(entry.workshop),
                },
            });
        }
        return rows;
    }
}
