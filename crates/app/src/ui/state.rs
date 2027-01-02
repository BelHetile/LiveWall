use objc2_foundation::NSString;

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
    // Resolve only the source's actual folder. A stale folder ordinal is not
    // an Unfiled choice, and a pending destination is never a committed one.
    pub fn current(item: ItemId, folder: Option<usize>, folders: &[FolderId]) -> Option<Self> {
        let destination = match folder {
            Some(index) => FolderDestination::Folder(*folders.get(index)?),
            None => FolderDestination::Unfiled,
        };
        Some(Self { item, destination })
    }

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

/// The inspector follows the selection until somebody opens or closes it by hand, and that lasts until the next time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InspectorPane {
    by_hand: Option<bool>,
    there: bool,
    vacant: bool,
    collapsed: bool,
}

impl InspectorPane {
    pub fn new(vacant: bool) -> Self {
        Self { by_hand: None, there: true, vacant, collapsed: vacant }
    }

    /// `collapsed` is how it is now, `there` whether the page has an inspector, `vacant` whether nothing is selected.
    /// Returns how it has to be.
    pub fn fit(&mut self, collapsed: bool, there: bool, vacant: bool) -> bool {
        if self.there && collapsed != self.collapsed {
            self.by_hand = (collapsed != self.vacant).then_some(collapsed);
        }
        let wanted = !there || self.by_hand.unwrap_or(vacant);
        *self = Self { by_hand: self.by_hand, there, vacant, collapsed: wanted };
        return wanted;
    }

    pub fn collapsed(self) -> bool {
        return self.collapsed;
    }

    /// Closed by the program for another reason than the selection.
    pub fn close(&mut self) {
        self.collapsed = true;
    }

    pub fn closed_by_hand(self) -> bool {
        return self.by_hand == Some(true);
    }

    pub fn opened_by_hand(self) -> bool {
        return self.by_hand == Some(false);
    }
}

#[cfg(test)]
mod inspector_pane_tests {
    use super::InspectorPane;

    const OPEN: bool = false;
    const CLOSED: bool = true;
    const NOTHING: bool = true;
    const SELECTED: bool = false;

    #[test]
    fn it_follows_the_selection() {
        let mut pane = InspectorPane::new(NOTHING);
        assert_eq!(pane.fit(CLOSED, true, NOTHING), CLOSED);
        assert_eq!(pane.fit(CLOSED, true, SELECTED), OPEN);
        assert_eq!(pane.fit(OPEN, true, SELECTED), OPEN);
        assert_eq!(pane.fit(OPEN, true, NOTHING), CLOSED);
    }

    #[test]
    fn closed_by_hand_it_stays_closed_until_it_is_opened_by_hand() {
        let mut pane = InspectorPane::new(SELECTED);
        for selection in [SELECTED, SELECTED, NOTHING, SELECTED] {
            assert_eq!(pane.fit(CLOSED, true, selection), CLOSED);
            assert!(pane.closed_by_hand());
        }
        assert_eq!(pane.fit(OPEN, true, SELECTED), OPEN);
        assert!(!pane.closed_by_hand() && !pane.opened_by_hand());
        assert_eq!(pane.fit(OPEN, true, NOTHING), CLOSED);
    }

    #[test]
    fn opened_by_hand_it_stays_open_without_a_selection() {
        let mut pane = InspectorPane::new(NOTHING);
        for selection in [NOTHING, SELECTED, NOTHING] {
            assert_eq!(pane.fit(OPEN, true, selection), OPEN);
            assert!(pane.opened_by_hand());
        }
        assert_eq!(pane.fit(CLOSED, true, NOTHING), CLOSED);
        assert!(!pane.opened_by_hand());
        assert_eq!(pane.fit(CLOSED, true, SELECTED), OPEN);
    }

    #[test]
    fn pages_without_an_inspector_keep_it_closed_and_change_nothing() {
        for (by_hand, back) in [(None, OPEN), (Some(CLOSED), CLOSED)] {
            let mut pane = InspectorPane::new(SELECTED);
            if let Some(collapsed) = by_hand {
                pane.fit(collapsed, true, SELECTED);
            }
            assert_eq!(pane.fit(by_hand.unwrap_or(OPEN), false, NOTHING), CLOSED);
            assert_eq!(pane.fit(OPEN, false, NOTHING), CLOSED);
            assert_eq!(pane.fit(CLOSED, true, SELECTED), back);
        }
    }

    #[test]
    fn closing_it_for_another_reason_is_not_a_choice() {
        let mut pane = InspectorPane::new(SELECTED);
        pane.close();
        assert_eq!(pane.fit(CLOSED, true, SELECTED), OPEN);
        assert!(!pane.closed_by_hand());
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
            Scope::All => tr("Default Wallpaper"),
            Scope::Space(space) => desktop_name(space),
        };
    }

    pub fn tag(self) -> isize {
        return match self {
            Scope::All => TAG_ALL,
            Scope::Space(space) => isize::try_from(space).unwrap_or(TAG_ALL),
        };
    }
}

/// Actual cached physical primary and accepted observation revision. This
/// is process-local, never a durable assignment or native setter capability.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrimaryScopeTicket {
    pub display: String,
    pub observation: crate::platform::multi_display::TopologyRevision,
}

/// A pending action is bound to the exact visible primary-display Space key
/// and topology snapshot, never to the ordinal that represented it onscreen.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "target", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum ScopeTicket {
    All { topology: Vec<String> },
    Space { key: String, topology: Vec<String>, primary: Option<PrimaryScopeTicket> },
}

fn unique_space(spaces: &[String], raw: &str) -> Option<usize> {
    if raw == crate::platform::spaces::ALL_SPACES {
        return None;
    }
    let mut matching = spaces.iter().enumerate().filter(|(_, key)| key.as_str() == raw);
    let index = matching.next()?.0;
    matching.next().is_none().then_some(index)
}

impl ScopeTicket {
    pub fn capture(scope: Scope, spaces: &[String]) -> Option<Self> {
        match scope {
            Scope::All => Some(Self::All { topology: spaces.to_vec() }),
            Scope::Space(index) => {
                let key = spaces.get(index)?;
                if unique_space(spaces, key)? != index {
                    return None;
                }
                Some(Self::Space { key: key.clone(), topology: spaces.to_vec(), primary: None })
            }
        }
    }

    pub fn capture_target(target: &proto::ApplyTarget, spaces: &[String]) -> Option<Self> {
        let scope = match target {
            proto::ApplyTarget::Default => Scope::All,
            proto::ApplyTarget::Space { space } => Scope::Space(unique_space(spaces, space)?),
        };
        Self::capture(scope, spaces)
    }

    /// Production UI captures the cached physical authority with every
    /// individual Space choice. Unbound vector-only helpers are not
    /// admission for an actual Space mutation.
    pub fn capture_bound(scope: Scope, spaces: &[String], primary: Option<&PrimaryScopeTicket>) -> Option<Self> {
        Self::capture(scope, spaces)?.bind_primary(primary)
    }

    pub fn capture_target_bound(
        target: &proto::ApplyTarget,
        spaces: &[String],
        primary: Option<&PrimaryScopeTicket>,
    ) -> Option<Self> {
        Self::capture_target(target, spaces)?.bind_primary(primary)
    }

    fn bind_primary(mut self, primary: Option<&PrimaryScopeTicket>) -> Option<Self> {
        if let Self::Space { primary: bound, .. } = &mut self {
            *bound = Some(primary?.clone());
        }
        Some(self)
    }

    pub fn resolve_bound(&self, spaces: &[String], primary: Option<&PrimaryScopeTicket>) -> Option<Scope> {
        if let Self::Space { primary: bound, .. } = self
            && (bound.is_none() || bound.as_ref() != primary)
        {
            return None;
        }
        self.resolve(spaces)
    }

    pub fn destination_bound(
        &self,
        spaces: &[String],
        primary: Option<&PrimaryScopeTicket>,
    ) -> Option<(proto::ApplyTarget, bool)> {
        self.resolve_bound(spaces, primary)?;
        self.destination(spaces)
    }

    pub fn resolve(&self, spaces: &[String]) -> Option<Scope> {
        match self {
            Self::All { topology } if topology.as_slice() == spaces => Some(Scope::All),
            Self::Space { key, topology, .. } if topology.as_slice() == spaces => {
                unique_space(spaces, key).map(Scope::Space)
            }
            _ => None,
        }
    }

    pub fn destination(&self, spaces: &[String]) -> Option<(proto::ApplyTarget, bool)> {
        self.resolve(spaces)?;
        match self {
            Self::All { .. } => Some((proto::ApplyTarget::Default, true)),
            Self::Space { key, .. } => Some((proto::ApplyTarget::Space { space: key.clone() }, false)),
        }
    }
}

/// A retained selection may follow the same unique key across a reorder,
/// whereas a delayed action must reject any changed topology snapshot.
pub fn remap_scope(scope: Scope, old: &[String], new: &[String]) -> Option<Scope> {
    match scope {
        Scope::All => Some(Scope::All),
        Scope::Space(index) => {
            let key = old.get(index)?;
            if unique_space(old, key)? != index {
                return None;
            }
            unique_space(new, key).map(Scope::Space)
        }
    }
}

#[cfg(test)]
mod scope_identity_tests {
    use super::*;
    fn spaces(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| (*key).into()).collect()
    }

    #[test]
    fn bound_space_ticket_rejects_physical_primary_swap_and_observation_aba() {
        let original = spaces(&["space-a", "space-b"]);
        let primary = |display: u64, observation: u64| PrimaryScopeTicket {
            display: format!("00000000-0000-4000-8000-{display:012x}"),
            observation: serde_json::from_value(serde_json::json!(observation)).unwrap(),
        };
        let first = primary(1, 1);
        let same_display_new_observation = primary(1, 2);
        let other_display_same_raw = primary(2, 1);
        let returned_display = primary(1, 3);
        let ticket = ScopeTicket::capture_bound(Scope::Space(0), &original, Some(&first)).unwrap();
        let recovered: ScopeTicket = serde_json::from_value(serde_json::to_value(ticket).unwrap()).unwrap();
        assert_eq!(
            recovered.destination_bound(&original, Some(&first)),
            Some((proto::ApplyTarget::Space { space: "space-a".into() }, false))
        );
        for changed in [same_display_new_observation, other_display_same_raw, returned_display] {
            assert!(recovered.destination_bound(&original, Some(&changed)).is_none());
        }
        assert!(recovered.destination_bound(&original, None).is_none());
        assert!(ScopeTicket::capture_bound(Scope::Space(0), &original, None).is_none());
        let unbound = ScopeTicket::capture(Scope::Space(0), &original).unwrap();
        assert!(unbound.destination_bound(&original, Some(&first)).is_none());
        let all = ScopeTicket::capture_bound(Scope::All, &original, None).unwrap();
        assert_eq!(all.destination_bound(&original, None), Some((proto::ApplyTarget::Default, true)));
    }

    #[test]
    fn exact_space_ticket_rejects_reorder_removal_empty_and_ambiguous_destinations() {
        let original = spaces(&["space-a", "space-b"]);
        let choice = ScopeTicket::capture(Scope::Space(0), &original).unwrap();
        assert_eq!(choice.destination(&original), Some((proto::ApplyTarget::Space { space: "space-a".into() }, false)));
        for changed in [spaces(&["space-b", "space-a"]), spaces(&["space-b"]), spaces(&["space-a", "space-a"])] {
            assert!(choice.destination(&changed).is_none());
        }
        for invalid in [spaces(&["*"]), spaces(&["duplicate", "duplicate"])] {
            assert!(ScopeTicket::capture(Scope::Space(0), &invalid).is_none());
        }
        // The first desktop has an empty name.
        let first = spaces(&["", "space-b"]);
        let choice = ScopeTicket::capture(Scope::Space(0), &first).unwrap();
        assert_eq!(choice.destination(&first), Some((proto::ApplyTarget::Space { space: String::new() }, false)));
        assert!(
            ScopeTicket::capture(Scope::All, &original)
                .unwrap()
                .destination(&spaces(&["space-b", "space-a"]))
                .is_none()
        );
    }

    #[test]
    fn malformed_represented_space_command_never_defaults_to_all() {
        let topology = spaces(&["space-a"]);
        for payload in [
            serde_json::json!({"topology": topology.clone()}),
            serde_json::json!({"target":"space","topology":topology.clone()}),
            serde_json::json!({"target":"all","topology":topology.clone(),"key":"space-a"}),
            serde_json::json!({"target":"all"}),
        ] {
            assert!(serde_json::from_value::<ScopeTicket>(payload).is_err());
        }
        let explicit = ScopeTicket::capture(Scope::All, &topology).unwrap();
        let recovered: ScopeTicket = serde_json::from_value(serde_json::to_value(explicit).unwrap()).unwrap();
        assert_eq!(recovered.destination(&topology), Some((proto::ApplyTarget::Default, true)));
    }

    #[test]
    fn visible_scope_follows_unique_original_key_not_the_old_index() {
        let original = spaces(&["space-a", "space-b"]);
        assert!(matches!(
            remap_scope(Scope::Space(0), &original, &spaces(&["space-b", "space-a"])),
            Some(Scope::Space(1))
        ));
        assert!(remap_scope(Scope::Space(0), &original, &spaces(&["space-b"])).is_none());
        assert!(remap_scope(Scope::Space(0), &original, &spaces(&["space-a", "space-a"])).is_none());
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
    Largest,
    Smallest,
}

impl Sort {
    pub const ALL: [(Sort, &str); 6] = [
        (Sort::NameAscending, "Name (A–Z)"),
        (Sort::NameDescending, "Name (Z–A)"),
        (Sort::Newest, "Date Added (Newest)"),
        (Sort::Oldest, "Date Added (Oldest)"),
        (Sort::Largest, "Size (Largest)"),
        (Sort::Smallest, "Size (Smallest)"),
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

#[derive(Clone, PartialEq, Eq)]
pub struct Filter {
    pub scope: Scope,
    pub folder: Option<usize>,
    pub playlist: Option<PlaylistId>,
    pub sort: Sort,
    pub kind: Option<ItemKind>,
    pub query: String,
    pub list: bool,
}

/// How names are compared. In the name of a file some letters have two parts, like й and ü, from a keyboard they come
/// as one.
pub(super) fn folded(text: &str) -> String {
    let text = text.to_lowercase();
    if text.is_ascii() {
        return text;
    }
    return NSString::from_str(&text).precomposedStringWithCanonicalMapping().to_string();
}

impl Filter {
    fn admits(&self, item: &Item, query: &str) -> bool {
        return self.folder.is_none_or(|folder| item.folder == Some(folder))
            && (query.is_empty() || folded(&item.title).contains(query));
    }

    fn matches(&self, item: &Item, query: &str) -> bool {
        return self.admits(item, query) && self.kind.is_none_or(|kind| item.kind == kind);
    }

    // Selection belongs to the filtered library, never just to an item that still exists.
    pub fn visible_selection(&self, items: &[Item], selected: Option<usize>) -> Option<usize> {
        let index = selected?;
        let item = items.get(index)?;
        return self.matches(item, &folded(self.query.trim())).then_some(index);
    }

    pub fn admits_playlist(&self, library: &Library, item: ItemId) -> bool {
        self.playlist.is_none_or(|id| library.playlist(id).is_some_and(|list| list.items.contains(&item)))
    }

    // How many wallpapers of every kind the folder and the search leave, whatever kind is chosen now.
    pub fn counts(&self, library: &Library) -> Vec<(Option<ItemKind>, usize)> {
        let query = folded(self.query.trim());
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
        let query = folded(self.query.trim());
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
        sort_items(&mut indices, &library.items, self.sort);
        return indices;
    }
}

pub(super) fn viewport_reference_candidates(
    candidates: &[(ItemId, crate::model::Availability)],
    cursor: &mut usize,
    limit: usize,
) -> Vec<ItemId> {
    use crate::model::Availability;
    let mut result: Vec<_> = candidates
        .iter()
        .filter(|(_, availability)| *availability == Availability::Unknown)
        .map(|(id, _)| *id)
        .take(limit)
        .collect();
    if result.len() >= limit {
        return result;
    }
    let rest: Vec<_> = candidates
        .iter()
        .filter(|(_, availability)| *availability != Availability::Unknown)
        .map(|(id, _)| *id)
        .collect();
    if !rest.is_empty() {
        let start = *cursor % rest.len();
        let count = (limit - result.len()).min(rest.len());
        result.extend((0..count).map(|offset| rest[(start + offset) % rest.len()]));
        *cursor = (start + count) % rest.len();
    }
    result
}

fn sort_items(indices: &mut [usize], items: &[Item], sort: Sort) {
    use std::cmp::Reverse;
    let title = |index: &usize| (folded(&items[*index].title), items[*index].id);
    match sort {
        Sort::NameAscending => indices.sort_by_cached_key(title),
        Sort::NameDescending => {
            indices.sort_by_cached_key(|index| (Reverse(folded(&items[*index].title)), items[*index].id));
        }
        Sort::Newest => indices.sort_by_key(|index| (Reverse(items[*index].added), items[*index].id)),
        Sort::Oldest => indices.sort_by_key(|index| (items[*index].added, items[*index].id)),
        // Unknown/zero metadata stays at the end in both directions. UUID tie
        // breaks make sorting deterministic even after a source reprobe.
        Sort::Largest => {
            indices.sort_by_key(|index| (items[*index].bytes == 0, Reverse(items[*index].bytes), items[*index].id));
        }
        Sort::Smallest => {
            indices.sort_by_key(|index| (items[*index].bytes == 0, items[*index].bytes, items[*index].id));
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MediaSummary {
    count: usize,
    bytes: u64,
    unknown: usize,
}

fn summarize_media(items: impl IntoIterator<Item = u64>) -> MediaSummary {
    items.into_iter().fold(MediaSummary::default(), |mut summary, bytes| {
        summary.count = summary.count.saturating_add(1);
        summary.bytes = summary.bytes.saturating_add(bytes);
        if bytes == 0 {
            summary.unknown = summary.unknown.saturating_add(1);
        }
        summary
    })
}

pub fn visible_media_summary(items: &[Item], visible: &[usize]) -> String {
    use crate::i18n::Arg;
    let summary = summarize_media(visible.iter().filter_map(|index| items.get(*index)).map(|item| item.bytes));
    let count = Arg::Int(i64::try_from(summary.count).unwrap_or(i64::MAX));
    let bytes = text(size_text(summary.bytes));
    if summary.count == 0 {
        trf("Wallpapers: %ld", &[count])
    } else if summary.unknown == 0 {
        trf("Wallpapers: %ld · Files: %@", &[count, bytes])
    } else if summary.unknown == summary.count {
        trf("Wallpapers: %ld · Size of files unknown", &[count])
    } else {
        trf(
            "Wallpapers: %ld · Files: %@ · Unknown size: %ld",
            &[count, bytes, Arg::Int(i64::try_from(summary.unknown).unwrap_or(i64::MAX))],
        )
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

pub fn frame_rate(rate: impl Into<f64>) -> String {
    return trf("%@ fps", &[text(format!("{:.0}", rate.into()))]);
}

pub fn size_text(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let kilobytes = bytes as f64 / 1024.0;
    let megabytes = kilobytes / 1024.0;
    let (unit, value, digits) = if megabytes >= 1000.0 {
        ("%@ GB", megabytes / 1024.0, 1)
    } else if megabytes >= 10.0 {
        ("%@ MB", megabytes, 0)
    } else if megabytes >= 0.1 {
        ("%@ MB", megabytes, 1)
    } else {
        ("%@ KB", kilobytes.ceil(), 0)
    };
    return trf(unit, &[text(crate::i18n::decimal(value, digits))]);
}

#[derive(Clone, PartialEq, Eq)]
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
            (true, _) => tr("Default Wallpaper"),
            (false, 1) => trf("Desktop %@", &[text(short.clone())]),
            (false, _) => trf("Desktops %@", &[text(short.clone())]),
        };
        let current_scope = scope == Scope::All || scope == Scope::Space(library.current);
        let active = !(current_scope && (library.primary_direct_assignment || library.primary_playback_protected))
            && mine.iter().any(|target| showing.contains(target));
        out.push(Marker { icon: "display", text: short, tip: long, active });
    }
    if targets.contains(&Target::Lock) {
        out.push(Marker { icon: "lock.fill", text: tr("Lock Screen"), tip: lock_tip(library), active: false });
    }
    if let Some(badge) = library.items.get(item).and_then(super::storage_ui::storage_badge) {
        out.push(Marker { icon: "link", text: tr(badge), tip: tr(badge), active: false });
    }
    return out;
}

pub fn lock_tip(library: &Library) -> String {
    if !library.lock_explicit {
        return tr("Lock Screen follows the desktop");
    }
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
    fn large_visible_projection_has_deterministic_order_and_accurate_known_sizes() {
        for total in [128_usize, 512, 1000] {
            let items: Vec<_> = (0..total)
                .filter(|index| index % 11 != 0)
                .map(|index| {
                    let mut row = item(
                        if index % 2 == 0 { "Same" } else { "Other" },
                        KINDS[1 + index % 5].0.unwrap(),
                        Some(index % 4),
                    );
                    row.id = ItemId::from_u128(u128::try_from(index + 1).unwrap());
                    row.reference = index % 5 == 0;
                    row.availability = if row.reference && index % 10 == 0 {
                        crate::model::Availability::Unknown
                    } else {
                        crate::model::Availability::Available
                    };
                    row.bytes = if index % 7 == 0 { 0 } else { u64::try_from(index % 17 + 1).unwrap() * 32 };
                    row
                })
                .collect();
            let filter = Filter {
                scope: Scope::All,
                folder: Some(0),
                playlist: None,
                sort: Sort::Largest,
                kind: None,
                query: "same".into(),
                list: true,
            };
            let mut visible: Vec<_> = (0..items.len()).filter(|index| filter.matches(&items[*index], "same")).collect();
            let expected = visible.iter().fold((0_u64, 0_usize), |(sum, unknown), index| {
                let bytes = items[*index].bytes;
                (sum.saturating_add(bytes), unknown + usize::from(bytes == 0))
            });
            let projection_before = visible.len();
            sort_items(&mut visible, &items, Sort::Largest);
            assert_eq!(
                summarize_media(visible.iter().map(|index| items[*index].bytes)),
                MediaSummary { count: projection_before, bytes: expected.0, unknown: expected.1 }
            );
            assert!(visible.windows(2).all(|pair| {
                let a = &items[pair[0]];
                let b = &items[pair[1]];
                (a.bytes == 0, std::cmp::Reverse(a.bytes), a.id) <= (b.bytes == 0, std::cmp::Reverse(b.bytes), b.id)
            }));
            let mut reversed: Vec<_> = visible.iter().rev().copied().collect();
            sort_items(&mut reversed, &items, Sort::Largest);
            assert_eq!(visible, reversed);
            assert!(items.len() < total && visible.len() < items.len());
        }
    }

    #[test]
    fn viewport_unknowns_come_first_and_available_candidates_rotate_without_starvation() {
        use crate::model::Availability;
        let candidates: Vec<_> = (0..100)
            .map(|index| {
                (ItemId::from_u128(index), if index >= 80 { Availability::Unknown } else { Availability::Available })
            })
            .collect();
        let mut cursor = 0;
        let first = viewport_reference_candidates(&candidates, &mut cursor, 48);
        assert_eq!(first.len(), 48);
        assert!(first[..20].iter().all(|id| id.as_u128() >= 80));
        let second = viewport_reference_candidates(&candidates, &mut cursor, 48);
        let third = viewport_reference_candidates(&candidates, &mut cursor, 48);
        let seen: std::collections::HashSet<_> = first.into_iter().chain(second).chain(third).collect();
        assert_eq!(seen.len(), 100);
    }

    #[test]
    fn visible_media_totals_are_saturating_and_unknown_metadata_is_not_zero_size() {
        assert_eq!(summarize_media([u64::MAX, 10, 0]), MediaSummary { count: 3, bytes: u64::MAX, unknown: 1 });
        assert_eq!(summarize_media([]), MediaSummary::default());
        let mut a = item("same", ItemKind::Video, None);
        let mut b = item("same", ItemKind::Image, None);
        let mut c = item("unknown", ItemKind::Gif, None);
        a.id = ItemId::from_u128(2);
        a.bytes = 8;
        b.id = ItemId::from_u128(1);
        b.bytes = 8;
        c.id = ItemId::from_u128(3);
        c.bytes = 0;
        let items = [a, b, c];
        let mut indices = [2, 0, 1];
        sort_items(&mut indices, &items, Sort::Largest);
        assert_eq!(indices, [1, 0, 2]);
        indices = [2, 0, 1];
        sort_items(&mut indices, &items, Sort::Smallest);
        assert_eq!(indices, [1, 0, 2]);
        indices = [0, 1, 2];
        sort_items(&mut indices, &items, Sort::NameAscending);
        assert_eq!(indices, [1, 0, 2]);
        assert_eq!(summarize_media([items[2].bytes]), MediaSummary { count: 1, bytes: 0, unknown: 1 });
    }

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
            media_revision: None,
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
    fn pending_folder_move_restores_authoritative_choice_not_requested_destination() {
        let item = ItemId::new_v4();
        let folders = [FolderId::new_v4(), FolderId::new_v4()];
        let original = FolderChoice::current(item, Some(0), &folders).unwrap();
        let requested = FolderChoice { item, destination: FolderDestination::Folder(folders[1]) };
        assert_ne!(original, requested);
        assert_eq!(FolderChoice::current(item, Some(1), &[folders[1], folders[0]]), Some(original));
        assert_eq!(FolderChoice::current(item, Some(1), &folders[..1]), None);
        assert_eq!(
            FolderChoice::current(item, None, &folders),
            Some(FolderChoice { item, destination: FolderDestination::Unfiled })
        );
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
    fn letters_of_two_parts_are_found_and_sorted_like_those_of_one() {
        // "Йод", "Игра" and "Über" as the Finder writes them.
        let items = ["\u{418}\u{306}од", "Игра", "U\u{308}ber"].map(|title| item(title, ItemKind::Image, None));
        let mut filter = Filter {
            scope: Scope::All,
            folder: None,
            playlist: None,
            sort: Sort::NameAscending,
            kind: None,
            query: "йо".into(),
            list: false,
        };
        assert_eq!(filter.visible_selection(&items, Some(0)), Some(0));
        assert_eq!(filter.visible_selection(&items, Some(1)), None);
        filter.query = "\u{418}\u{306}ОД".into();
        assert_eq!(filter.visible_selection(&items, Some(0)), Some(0), "also when the search is pasted from there");
        filter.query = "über".into();
        assert_eq!(filter.visible_selection(&items, Some(2)), Some(2));
        let mut order = [0, 1, 2];
        sort_items(&mut order, &items, Sort::NameAscending);
        assert_eq!(order, [2, 1, 0]);
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!(size_text(14_892_923), "14 MB");
        assert_eq!(size_text(1_600_000), "1.5 MB");
        assert_eq!(size_text(15_246_000_000), "14.2 GB");
        assert_eq!(size_text(104_858), "0.1 MB");
        assert_eq!(size_text(40_000), "40 KB", "a small picture is not \"0.0 MB\"");
        assert_eq!((size_text(1).as_str(), size_text(0).as_str()), ("1 KB", "0 KB"));
    }
}

#[cfg(test)]
#[path = "scope_ticket_stress.rs"]
mod scope_ticket_stress;
