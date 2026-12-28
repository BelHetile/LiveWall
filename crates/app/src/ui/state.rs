use crate::i18n::{Arg, text, tr, trf};
use crate::model::{FolderId, ItemId, ItemKind, PlaylistId};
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
const TAG_FOLDER_ID: isize = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderDestination {
    Unfiled,
    Folder(FolderId),
    NewFolder,
}

// A rendered folder menu must bind both the source wallpaper and the destination UUID.
// A stale or malformed destination is never interpreted as the explicit Unfiled action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FolderChoice {
    pub item: ItemId,
    pub destination: FolderDestination,
}

impl FolderChoice {
    pub fn encode(self) -> (isize, String) {
        let (tag, folder) = match self.destination {
            FolderDestination::Unfiled => (TAG_ALL, String::new()),
            FolderDestination::NewFolder => (TAG_NEW_FOLDER, String::new()),
            FolderDestination::Folder(id) => (TAG_FOLDER_ID, id.to_string()),
        };
        return (tag, format!("{}|{folder}", self.item));
    }

    pub fn decode(tag: isize, represented: &str) -> Option<Self> {
        let (item, folder) = represented.split_once('|')?;
        let item = item.parse().ok()?;
        let destination = match tag {
            TAG_ALL if folder.is_empty() => FolderDestination::Unfiled,
            TAG_NEW_FOLDER if folder.is_empty() => FolderDestination::NewFolder,
            TAG_FOLDER_ID => FolderDestination::Folder(folder.parse().ok()?),
            _ => return None,
        };
        return Some(Self { item, destination });
    }
}

pub fn folder_position(ids: &[FolderId], id: FolderId) -> Option<usize> {
    return ids.iter().position(|candidate| *candidate == id);
}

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
    pub playlist: Option<PlaylistId>,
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

    fn matches(&self, item: &Item, query: &str) -> bool {
        return self.admits(item, query) && self.kind.is_none_or(|kind| item.kind == kind);
    }

    // Selection belongs to the filtered library, never just to an item that still exists.
    pub fn visible_selection(&self, items: &[Item], selected: Option<usize>) -> Option<usize> {
        let index = selected?;
        let item = items.get(index)?;
        return self.matches(item, &self.query.trim().to_lowercase()).then_some(index);
    }

    pub fn admits_playlist(&self, library: &Library, item: ItemId) -> bool {
        self.playlist.is_none_or(|id| library.playlist(id).is_some_and(|list| list.items.contains(&item)))
    }

    // How many wallpapers of every kind the folder and the search leave, whatever kind is chosen now.
    pub fn counts(&self, library: &Library) -> Vec<(Option<ItemKind>, usize)> {
        let query = self.query.trim().to_lowercase();
        let members = self.playlist.map(|id| {
            library
                .playlist(id)
                .map(|list| list.items.iter().copied().collect::<std::collections::HashSet<_>>())
                .unwrap_or_default()
        });
        let kinds: Vec<ItemKind> = library
            .items
            .iter()
            .filter(|item| {
                members.as_ref().is_none_or(|members| members.contains(&item.id)) && self.admits(item, &query)
            })
            .map(|item| item.kind)
            .collect();
        return tally(&kinds, self.kind);
    }

    pub fn visible(&self, library: &Library) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        if let Some(id) = self.playlist {
            let Some(list) = library.playlist(id) else { return Vec::new() };
            return playlist_positions(&list.items, &library.items)
                .into_iter()
                .filter(|index| self.matches(&library.items[*index], &query))
                .collect();
        }
        let mut indices: Vec<usize> = library
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.matches(item, &query))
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

fn playlist_positions(order: &[ItemId], items: &[Item]) -> Vec<usize> {
    let positions: std::collections::HashMap<_, _> =
        items.iter().enumerate().map(|(index, item)| (item.id, index)).collect();
    order.iter().filter_map(|id| positions.get(id).copied()).collect()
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
    if let Some(badge) = library.items.get(item).and_then(super::storage_ui::storage_badge) {
        out.push(Marker { icon: "link", text: tr(badge), tip: tr(badge), active: false });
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

    fn item(title: &str, kind: ItemKind, folder: Option<usize>) -> Item {
        Item {
            id: uuid::Uuid::nil(),
            title: title.into(),
            path: std::path::PathBuf::new(),
            kind,
            folder,
            image: None,
            added: jiff::Timestamp::UNIX_EPOCH,
            settings: crate::ui::view::Settings {
                volume: 1.0,
                muted: false,
                speed: 1.0,
                mode: proto::FillMode::default(),
                x: 0.0,
                y: 0.0,
                zoom: 1.0,
            },
            modes: std::collections::BTreeMap::new(),
            changed: false,
            playable: true,
            reference: false,
            availability: crate::model::Availability::Available,
            source_fingerprint: None,
            optimizable: false,
            progress: None,
            width: 0,
            height: 0,
            fps: 0.0,
            codec: None,
            duration: 0.0,
            bytes: 0,
            modified: None,
            hotkey: None,
            hotkey_scope: proto::HotkeyScope::default(),
            hotkey_problem: None,
            sound: false,
            properties: std::collections::BTreeMap::new(),
            problem: None,
        }
    }

    #[test]
    fn folder_menu_choice_requires_original_uuid_and_explicit_unfiled() {
        let item = uuid::Uuid::new_v4();
        let folder = uuid::Uuid::new_v4();
        for destination in [FolderDestination::Unfiled, FolderDestination::NewFolder, FolderDestination::Folder(folder)]
        {
            let choice = FolderChoice { item, destination };
            let (tag, represented) = choice.encode();
            assert_eq!(FolderChoice::decode(tag, &represented), Some(choice));
        }
        assert_eq!(FolderChoice::decode(TAG_FOLDER_ID, &format!("{item}|")), None);
        assert_eq!(FolderChoice::decode(TAG_ALL, &format!("{item}|{folder}")), None);
        assert_eq!(FolderChoice::decode(TAG_ALL, ""), None);
        assert_eq!(FolderChoice::decode(123, &format!("{item}|")), None);
    }

    #[test]
    fn playlist_order_uses_original_ids_and_omits_inaccessible_or_removed_members() {
        let mut a = item("Zulu", ItemKind::Video, None);
        let mut b = item("Alpha", ItemKind::Image, None);
        let mut c = item("Middle", ItemKind::Gif, None);
        a.id = uuid::Uuid::from_u128(1);
        b.id = uuid::Uuid::from_u128(2);
        c.id = uuid::Uuid::from_u128(3);
        let order = [c.id, a.id, uuid::Uuid::new_v4(), b.id];
        assert_eq!(playlist_positions(&order, &[a, b, c]), vec![2, 0, 1]);
        let a = item("Same title", ItemKind::Video, None);
        assert!(playlist_positions(&order, &[a]).is_empty(), "a replacement with the same title is not a member");
    }

    #[test]
    fn selection_survives_only_while_matching_the_library_filter() {
        let items = [item("Video fixture", ItemKind::Video, Some(0)), item("Image fixture", ItemKind::Image, Some(1))];
        let mut filter = Filter {
            scope: Scope::All,
            folder: None,
            playlist: None,
            sort: Sort::NameAscending,
            kind: None,
            query: String::new(),
            list: false,
        };
        assert_eq!(filter.visible_selection(&items, Some(0)), Some(0));
        // Presentation/sort and the wallpaper destination do not hide an item.
        filter.list = true;
        filter.sort = Sort::Newest;
        filter.scope = Scope::Space(0);
        assert_eq!(filter.visible_selection(&items, Some(0)), Some(0));
        filter.kind = Some(ItemKind::Image);
        let selected = filter.visible_selection(&items, Some(0));
        assert_eq!(selected, None);
        filter.kind = None;
        assert_eq!(
            filter.visible_selection(&items, selected),
            None,
            "clearing a filter does not reselect the old item"
        );
        filter.kind = Some(ItemKind::Image);
        assert_eq!(filter.visible_selection(&items, Some(1)), Some(1));
        filter.query = "  IMAGE ".into();
        assert_eq!(filter.visible_selection(&items, Some(1)), Some(1));
        filter.query = "video".into();
        assert_eq!(filter.visible_selection(&items, Some(1)), None);
        filter.query.clear();
        filter.folder = Some(0);
        assert_eq!(filter.visible_selection(&items, Some(1)), None);
        filter.kind = None;
        assert_eq!(filter.visible_selection(&items, Some(0)), Some(0));
        assert_eq!(filter.visible_selection(&items, Some(2)), None);
        assert_eq!(filter.visible_selection(&items, None), None);
        // A selected item can be moved by an external library operation while the folder stays selected.
        let moved = [item("Video fixture", ItemKind::Video, Some(1))];
        assert_eq!(filter.visible_selection(&moved, Some(0)), None);
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!(size_text(14_892_923), "14 MB");
        assert_eq!(size_text(1_600_000), "1.5 MB");
        assert_eq!(size_text(15_246_000_000), "14.2 GB");
    }
}
