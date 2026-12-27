use std::cmp::Ordering;

use uuid::Uuid;

use crate::i18n::{Arg, key, tr, trf};
use crate::model::ItemKind;
use crate::playlist::PlaylistId;
use crate::ui::inspector::kind_name;
use crate::ui::view::{Item, Library, Target};

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn duration(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        return format!("{hours}:{minutes:02}:{seconds:02}");
    }
    return format!("{minutes}:{seconds:02}");
}

pub const TAG_ALL: isize = -1;
const TAG_UNFILED: isize = -2;

pub fn desktop_name(space: usize) -> String {
    return trf(
        "Desktop %ld",
        &[Arg::Int(i64::try_from(space + 1).unwrap_or(0))],
    );
}

pub fn privacy_title(unlocked: bool) -> &'static str {
    return if unlocked {
        key("Lock Private Folders")
    } else {
        key("Unlock Private Folders…")
    };
}

pub fn wallpaper_title(both: bool) -> &'static str {
    return if both {
        key("Set as Wallpaper and Lock Screen")
    } else {
        key("Set as Wallpaper")
    };
}

pub fn playlist_title(ticked: bool) -> &'static str {
    return if ticked {
        key("Remove from Playlist")
    } else {
        key("Add to Playlist")
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    Space(usize),
}

impl Scope {
    pub fn title(self) -> String {
        return match self {
            Scope::All => tr("All Desktops"),
            Scope::Space(space) => desktop_name(space),
        };
    }

    pub fn tag(self) -> isize {
        return match self {
            Scope::All => TAG_ALL,
            Scope::Space(space) => isize::try_from(space).unwrap_or(TAG_ALL),
        };
    }

    pub fn from_tag(value: isize) -> Self {
        return usize::try_from(value).map_or(Scope::All, Scope::Space);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Name,
    Folder,
    Kind,
    Added,
}

impl Column {
    pub const ALL: [Column; 4] = [Column::Name, Column::Folder, Column::Kind, Column::Added];

    pub fn id(self) -> &'static str {
        return match self {
            Column::Name => "name",
            Column::Folder => "folder",
            Column::Kind => "kind",
            Column::Added => "added",
        };
    }

    pub fn from_id(id: &str) -> Option<Self> {
        return Self::ALL.into_iter().find(|column| column.id() == id);
    }

    pub fn title(self) -> &'static str {
        return match self {
            Column::Name => key("Name"),
            Column::Folder => key("Folder"),
            Column::Kind => key("Type"),
            Column::Added => key("Date Added"),
        };
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub by: Column,
    pub ascending: bool,
}

impl Sort {
    pub const ALL: [(Sort, &str); 8] = [
        (Sort::new(Column::Name, true), key("Name (A–Z)")),
        (Sort::new(Column::Name, false), key("Name (Z–A)")),
        (Sort::new(Column::Folder, true), key("Folder (A–Z)")),
        (Sort::new(Column::Folder, false), key("Folder (Z–A)")),
        (Sort::new(Column::Kind, true), key("Type (A–Z)")),
        (Sort::new(Column::Kind, false), key("Type (Z–A)")),
        (Sort::new(Column::Added, false), key("Date Added (Newest)")),
        (Sort::new(Column::Added, true), key("Date Added (Oldest)")),
    ];

    pub const fn new(by: Column, ascending: bool) -> Self {
        return Self { by, ascending };
    }

    fn compare(self, library: &Library, one: &Item, two: &Item) -> Ordering {
        let title = one.title.to_lowercase().cmp(&two.title.to_lowercase());
        let directed = |order: Ordering| {
            return if self.ascending {
                order
            } else {
                order.reverse()
            };
        };
        let folder = |item: &Item| {
            return item
                .folder
                .and_then(|folder| library.folders.get(folder))
                .map(|name| name.to_lowercase());
        };
        return match self.by {
            Column::Name => directed(title),
            Column::Folder => match (folder(one), folder(two)) {
                (Some(one), Some(two)) => directed(one.cmp(&two)).then(title),
                (one, two) => one.is_none().cmp(&two.is_none()).then(title),
            },
            Column::Kind => {
                directed(tr(kind_name(one.kind)).cmp(&tr(kind_name(two.kind)))).then(title)
            }
            Column::Added => directed(one.added.cmp(&two.added)).then(title),
        };
    }
}

pub const KINDS: [(Option<ItemKind>, &str); 4] = [
    (None, key("All Types")),
    (Some(ItemKind::Video), key("Videos")),
    (Some(ItemKind::Gif), key("GIFs")),
    (Some(ItemKind::Image), key("Images")),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Large,
    Small,
    List,
}

impl Layout {
    pub const ALL: [(Layout, &'static str, &'static str); 3] = [
        (Layout::Large, "square.grid.2x2", key("Large Grid")),
        (Layout::Small, "square.grid.3x3", key("Small Grid")),
        (Layout::List, "list.bullet", key("List")),
    ];

    pub fn index(self) -> isize {
        let position = Self::ALL
            .iter()
            .position(|(layout, _, _)| *layout == self)
            .unwrap_or(0);
        return isize::try_from(position).unwrap_or(0);
    }

    pub fn from_index(index: isize) -> Self {
        return usize::try_from(index)
            .ok()
            .and_then(|index| Self::ALL.get(index))
            .map_or(Layout::Large, |(layout, _, _)| *layout);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Within {
    All,
    Unfiled,
    Folder(Uuid),
}

impl Within {
    pub fn tag(self, library: &Library) -> isize {
        return match self {
            Within::All => TAG_ALL,
            Within::Unfiled => TAG_UNFILED,
            Within::Folder(id) => library
                .folder_ids
                .iter()
                .position(|other| *other == id)
                .and_then(|index| isize::try_from(index).ok())
                .unwrap_or(TAG_ALL),
        };
    }

    pub fn from_tag(tag: isize, library: &Library) -> Self {
        if tag == TAG_UNFILED {
            return Within::Unfiled;
        }
        return usize::try_from(tag)
            .ok()
            .and_then(|index| library.folder_ids.get(index))
            .map_or(Within::All, |id| Within::Folder(*id));
    }

    fn holds(self, library: &Library, folder: Option<usize>) -> bool {
        return match self {
            Within::All => true,
            Within::Unfiled => folder.is_none(),
            Within::Folder(id) => {
                folder.and_then(|index| library.folder_ids.get(index)) == Some(&id)
            }
        };
    }
}

pub struct Filter {
    pub scope: Scope,
    pub folder: Option<usize>,
    pub within: Within,
    pub sort: Sort,
    pub kind: Option<ItemKind>,
    pub query: String,
    pub layout: Layout,
    pub playlist: Option<PlaylistId>,
}

impl Filter {
    pub fn visible(&self, library: &Library) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        let mut indices: Vec<usize> = library
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| match self.folder {
                Some(folder) => item.folder == Some(folder),
                None => self.within.holds(library, item.folder),
            })
            .filter(|(_, item)| self.kind.is_none_or(|kind| item.kind == kind))
            .filter(|(_, item)| query.is_empty() || item.title.to_lowercase().contains(&query))
            .map(|(index, _)| index)
            .collect();
        let items = &library.items;
        indices.sort_by(|one, two| self.sort.compare(library, &items[*one], &items[*two]));
        return indices;
    }
}

pub struct Showing {
    pub main: Option<usize>,
}

pub fn showing(library: &Library, scope: Scope) -> Showing {
    if scope == Scope::All
        && let Some(item) = library.find(Target::All)
    {
        return Showing { main: Some(item) };
    }
    let desktops = library.desktops(scope);
    let mut counts: Vec<(usize, usize)> = Vec::new();
    for item in desktops.iter().filter_map(|(_, item)| *item) {
        match counts.iter_mut().find(|(candidate, _)| *candidate == item) {
            Some((_, count)) => *count += 1,
            None => counts.push((item, 1)),
        }
    }
    let main = counts
        .iter()
        .fold(None::<(usize, usize)>, |best, &(item, count)| match best {
            Some((_, top)) if top >= count => best,
            _ => Some((item, count)),
        });
    return Showing {
        main: main.map(|(item, _)| item),
    };
}

pub struct Marker {
    pub icon: &'static str,
    pub text: String,
    pub short: Option<String>,
    pub tip: String,
    pub active: bool,
}

pub fn markers(library: &Library, item: usize, scope: Scope) -> Vec<Marker> {
    let targets = library.markers(item);
    let showing = library.showing(scope);
    let mine: Vec<Target> = targets
        .iter()
        .copied()
        .filter(|target| *target != Target::Lock)
        .collect();
    let mut out = Vec::new();
    if !mine.is_empty() {
        let spaces: Vec<String> = mine
            .iter()
            .filter_map(|target| match target {
                Target::Desktop(space) => Some((space + 1).to_string()),
                _ => None,
            })
            .collect();
        let all = mine.contains(&Target::All);
        let short = if all { tr("All") } else { spaces.join(", ") };
        let long = match (all, spaces.len()) {
            (true, _) => tr("All Desktops"),
            (false, 1) => trf("Desktop %@", &[Arg::Text(short.clone())]),
            (false, _) => trf("Desktops %@", &[Arg::Text(short.clone())]),
        };
        let active = mine.iter().any(|target| showing.contains(target));
        let numbers = (!all).then(|| short.clone());
        out.push(Marker {
            icon: "desktopcomputer",
            text: short,
            short: numbers,
            tip: long,
            active,
        });
    }
    if targets.contains(&Target::Lock) {
        out.push(Marker {
            icon: "lock",
            text: tr("Lock"),
            short: None,
            tip: lock_tip(library),
            active: false,
        });
    }
    return out;
}

pub fn lock_tip(library: &Library) -> String {
    return library
        .lock
        .as_ref()
        .filter(|lock| lock.time > 0.0)
        .map_or_else(
            || tr("Lock Screen"),
            |lock| {
                trf(
                    "Lock Screen · Frame at %@",
                    &[Arg::Text(duration(lock.time))],
                )
            },
        );
}
