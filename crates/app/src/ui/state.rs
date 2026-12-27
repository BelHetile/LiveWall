use crate::i18n::{Arg, text, tr, trf};
use crate::model::ItemKind;
use crate::ui::view::{Item, Library, Target};
use crate::ui::wall::duration;

pub const TAG_ALL: isize = -1;
pub const TAG_NEW_FOLDER: isize = -2;
pub const TAG_RESET: isize = -100;
pub const TAG_LOCK_FOLDER: isize = 1;
pub const TAG_UNLOCK_FOLDER: isize = 2;
pub const TAG_HIDE_FOLDER: isize = 3;
pub const TAG_RENAME_FOLDER: isize = 4;
pub const TAG_DELETE_FOLDER: isize = 5;
pub const TAG_ICON_FOLDER: isize = 6;

pub fn folder_glyph(library: &Library, folder: usize) -> Option<&'static str> {
    let lock = library.locks.get(folder)?;
    return lock.locked.then_some(if library.unlocked { "lock.open.fill" } else { "lock.fill" });
}

pub fn desktop_name(space: usize) -> String {
    return trf("Desktop %ld", &[Arg::Int(i64::try_from(space + 1).unwrap_or(0))]);
}

pub fn privacy_title(unlocked: bool) -> &'static str {
    return if unlocked { "Lock Private Folders" } else { "Unlock Private Folders…" };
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Library,
    Desks,
    Workshop,
    Stage,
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
        (Sort::NameAscending, "Name (A–Z)"),
        (Sort::NameDescending, "Name (Z–A)"),
        (Sort::Newest, "Date Added (Newest)"),
        (Sort::Oldest, "Date Added (Oldest)"),
    ];
}

pub const KINDS: [(Option<ItemKind>, &str); 6] = [
    (None, "All Kinds"),
    (Some(ItemKind::Video), "Videos"),
    (Some(ItemKind::Gif), "GIFs"),
    (Some(ItemKind::Image), "Images"),
    (Some(ItemKind::Scene), "Scenes"),
    (Some(ItemKind::Web), "Web Pages"),
];

pub struct Filter {
    pub scope: Scope,
    pub folder: Option<usize>,
    pub sort: Sort,
    pub kind: Option<ItemKind>,
    pub query: String,
    pub list: bool,
}

impl Filter {
    fn admits(&self, item: &Item, query: &str) -> bool {
        return self.folder.is_none_or(|folder| item.folder == Some(folder))
            && (query.is_empty() || item.title.to_lowercase().contains(query));
    }

    // How many wallpapers of every kind the folder and the search leave, whatever kind is chosen now.
    pub fn counts(&self, library: &Library) -> Vec<(Option<ItemKind>, usize)> {
        let query = self.query.trim().to_lowercase();
        let kinds: Vec<ItemKind> =
            library.items.iter().filter(|item| self.admits(item, &query)).map(|item| item.kind).collect();
        return tally(&kinds, self.kind);
    }

    pub fn visible(&self, library: &Library) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        let mut indices: Vec<usize> = library
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.admits(item, &query))
            .filter(|(_, item)| self.kind.is_none_or(|kind| item.kind == kind))
            .map(|(index, _)| index)
            .collect();
        let items = &library.items;
        match self.sort {
            Sort::NameAscending => indices.sort_by_cached_key(|index| items[*index].title.to_lowercase()),
            Sort::NameDescending => {
                indices.sort_by_cached_key(|index| std::cmp::Reverse(items[*index].title.to_lowercase()));
            }
            Sort::Newest => indices.sort_by_key(|index| std::cmp::Reverse(items[*index].added)),
            Sort::Oldest => indices.sort_by_key(|index| items[*index].added),
        }
        return indices;
    }
}

// Kinds nobody has are left out, except the chosen one: it must stay in sight to be switched off.
fn tally(kinds: &[ItemKind], chosen: Option<ItemKind>) -> Vec<(Option<ItemKind>, usize)> {
    return KINDS
        .iter()
        .map(|(kind, _)| (*kind, kinds.iter().filter(|other| kind.is_none_or(|kind| **other == kind)).count()))
        .filter(|(kind, count)| kind.is_none() || *count > 0 || *kind == chosen)
        .collect();
}

pub fn size_text(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let megabytes = bytes as f64 / 1_048_576.0;
    return if megabytes >= 1000.0 {
        format!("{:.1} GB", megabytes / 1024.0)
    } else if megabytes >= 10.0 {
        format!("{megabytes:.0} MB")
    } else {
        format!("{megabytes:.1} MB")
    };
}

pub struct Marker {
    pub icon: &'static str,
    pub text: String,
    pub tip: String,
    pub active: bool,
}

pub fn markers(library: &Library, item: usize, scope: Scope) -> Vec<Marker> {
    let targets = library.markers(item);
    let showing = library.showing(scope);
    let mine: Vec<Target> = targets.iter().copied().filter(|target| *target != Target::Lock).collect();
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
            (false, 1) => trf("Desktop %@", &[text(short.clone())]),
            (false, _) => trf("Desktops %@", &[text(short.clone())]),
        };
        let active = mine.iter().any(|target| showing.contains(target));
        out.push(Marker { icon: "display", text: short, tip: long, active });
    }
    if targets.contains(&Target::Lock) {
        out.push(Marker { icon: "lock.fill", text: tr("Lock"), tip: lock_tip(library), active: false });
    }
    return out;
}

pub fn lock_tip(library: &Library) -> String {
    return library
        .lock
        .as_ref()
        .filter(|lock| lock.time > 0.0)
        .map_or_else(|| tr("Lock Screen"), |lock| trf("Lock Screen · Frame at %@", &[text(duration(lock.time))]));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_nobody_has_are_left_out() {
        let kinds = [ItemKind::Video, ItemKind::Scene, ItemKind::Video];
        let counted = tally(&kinds, None);
        assert_eq!(counted, [(None, 3), (Some(ItemKind::Video), 2), (Some(ItemKind::Scene), 1)]);
        let counted = tally(&kinds, Some(ItemKind::Gif));
        assert!(counted.contains(&(Some(ItemKind::Gif), 0)), "the chosen kind stays in sight");
        assert_eq!(tally(&[], None), [(None, 0)]);
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!(size_text(14_892_923), "14 MB");
        assert_eq!(size_text(1_600_000), "1.5 MB");
        assert_eq!(size_text(15_246_000_000), "14.2 GB");
    }
}
