use crate::i18n::{Arg, key, tr, trf};
use crate::model::ItemKind;
use crate::ui::view::{Library, Target};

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

pub fn wallpaper_title(linked: bool) -> &'static str {
    return if linked {
        key("Set as Wallpaper and Lock Screen")
    } else {
        key("Set as Wallpaper")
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
pub enum Sort {
    NameAscending,
    NameDescending,
    Newest,
    Oldest,
}

impl Sort {
    pub const ALL: [(Sort, &str); 4] = [
        (Sort::NameAscending, key("Name (A–Z)")),
        (Sort::NameDescending, key("Name (Z–A)")),
        (Sort::Newest, key("Date Added (Newest)")),
        (Sort::Oldest, key("Date Added (Oldest)")),
    ];
}

pub const KINDS: [(Option<ItemKind>, &str); 4] = [
    (None, key("All Kinds")),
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

pub struct Filter {
    pub scope: Scope,
    pub folder: Option<usize>,
    pub sort: Sort,
    pub kind: Option<ItemKind>,
    pub query: String,
    pub layout: Layout,
}

impl Filter {
    pub fn visible(&self, library: &Library) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        let mut indices: Vec<usize> = library
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.folder.is_none_or(|folder| item.folder == Some(folder)))
            .filter(|(_, item)| self.kind.is_none_or(|kind| item.kind == kind))
            .filter(|(_, item)| query.is_empty() || item.title.to_lowercase().contains(&query))
            .map(|(index, _)| index)
            .collect();
        let items = &library.items;
        match self.sort {
            Sort::NameAscending => indices.sort_by_key(|index| items[*index].title.to_lowercase()),
            Sort::NameDescending => {
                indices.sort_by_key(|index| std::cmp::Reverse(items[*index].title.to_lowercase()));
            }
            Sort::Newest => indices.sort_by_key(|index| std::cmp::Reverse(items[*index].added)),
            Sort::Oldest => indices.sort_by_key(|index| items[*index].added),
        }
        return indices;
    }
}

pub struct Showing {
    pub main: Option<usize>,
}

pub fn showing(library: &Library, scope: Scope) -> Showing {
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
