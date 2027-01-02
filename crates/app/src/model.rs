use std::collections::{BTreeMap, HashMap, HashSet};

use proto::{FillMode, Geometry, HotkeyScope, Hotkeys, KeyCombo, Transition};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[path = "model/legacy_assignment.rs"]
mod legacy_assignment;
#[path = "model/scoped_assignment.rs"]
pub mod scoped_assignment;
// Exact typed live projection; native setter authority remains separate.
#[path = "model/scoped_privacy.rs"]
pub(crate) mod scoped_privacy;

pub const LIBRARY_VERSION: u32 = 1;

pub type ItemId = Uuid;
pub type FolderId = Uuid;
pub type PlaylistId = Uuid;

pub const WALLPAPER_TITLE_HINT: &str = "Enter a wallpaper name of 1 to 512 printable characters.";

pub fn valid_wallpaper_title(title: &str) -> bool {
    !title.trim().is_empty() && title.chars().count() <= 512 && !title.chars().any(char::is_control)
}

fn default_true() -> bool {
    return true;
}

fn default_one() -> f32 {
    return 1.0;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ItemKind {
    #[default]
    Video,
    Gif,
    Image,
    Scene,
    Web,
}

impl ItemKind {
    // Scenes and pages bring settings of their own.
    pub fn has_settings(self) -> bool {
        return matches!(self, Self::Scene | Self::Web);
    }

    pub fn turns(self) -> bool {
        return matches!(self, Self::Video | Self::Image);
    }

    /// Only ordinary local media can remain an external read-only reference.
    pub fn supports_reference(self) -> bool {
        matches!(self, Self::Video | Self::Gif | Self::Image)
    }
}

/// A full-resolution file timestamp. Independent of platform-specific stat APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTime {
    pub seconds: i64,
    pub nanoseconds: u32,
}

#[derive(Debug, Clone, Copy, Eq, Serialize, Deserialize)]
pub struct SourceIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<Uuid>,
    pub device: u64,
    pub inode: u64,
    /// Birth time distinguishes inode reuse where the filesystem supports it.
    pub birth: Option<FileTime>,
}

impl PartialEq for SourceIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.inode == other.inode
            && self.birth == other.birth
            && match (self.volume, other.volume) {
                (Some(a), Some(b)) => a == b,
                (None, None) => self.device == other.device,
                _ => false,
            }
    }
}

impl SourceIdentity {
    /// An older record may acquire a volume UUID on its originally observed device only.
    pub fn accepts_observation(&self, current: &Self) -> bool {
        self == current
            || (self.volume.is_none()
                && self.device == current.device
                && self.inode == current.inode
                && self.birth == current.birth)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceFingerprint {
    pub identity: SourceIdentity,
    pub size: u64,
    pub modified: FileTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceChange {
    Missing,
    Replaced,
    Modified,
    Unchanged,
}

impl SourceFingerprint {
    /// Compare a freshly validated regular-file observation with the last
    /// accepted source. A changed identity always requires an explicit relink;
    /// changed content of the same identity requires a new probe/cache.
    pub fn classify(&self, observed: Option<&Self>) -> ReferenceChange {
        let Some(observed) = observed else { return ReferenceChange::Missing };
        if self.identity != observed.identity {
            ReferenceChange::Replaced
        } else if self != observed {
            ReferenceChange::Modified
        } else {
            ReferenceChange::Unchanged
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MediaStorage {
    /// Also the legacy JSON default. This flag alone never authorizes a
    /// filesystem write or deletion; native ownership validation is required.
    #[default]
    Managed,
    ExternalReference {
        fingerprint: SourceFingerprint,
    },
}

/// Transient external source status; never trusted from a saved manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Availability {
    #[default]
    Unknown,
    Available,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct Item {
    pub id: ItemId,
    pub kind: ItemKind,
    pub path: String,
    #[serde(default)]
    pub storage: MediaStorage,
    /// A converted managed file has a new owned generation; the wallpaper UUID stays stable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_revision: Option<Uuid>,
    #[serde(skip)]
    pub availability: Availability,
    pub title: String,
    pub added_at: jiff::Timestamp,
    #[serde(default)]
    pub folder: Option<FolderId>,
    #[serde(default)]
    pub mode: FillMode,
    #[serde(default)]
    pub modes: BTreeMap<FillMode, Geometry>,
    #[serde(default = "default_one")]
    pub volume: f32,
    #[serde(default = "default_one")]
    pub speed: f32,
    #[serde(default = "default_true")]
    pub muted: bool,
    #[serde(default)]
    pub still_time: f32,
    #[serde(default)]
    pub optimized: bool,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub fps: f64,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub audio_codec: Option<String>,
    #[serde(default)]
    pub hdr: bool,
    #[serde(default = "default_true")]
    pub playable: bool,
    #[serde(default)]
    pub needs_optimize: bool,
    #[serde(default)]
    pub optimize_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<ItemHotkey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workshop: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemHotkey {
    pub combo: KeyCombo,
    #[serde(default)]
    pub scope: HotkeyScope,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: FolderId,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon<'a> {
    Symbol(&'a str),
    Image(&'a str),
}

pub const SYMBOL_PREFIX: &str = "symbol:";
pub const IMAGE_PREFIX: &str = "image:";

impl<'a> Icon<'a> {
    pub fn parse(value: &'a str) -> Option<Self> {
        if let Some(name) = value.strip_prefix(SYMBOL_PREFIX) {
            let valid = !name.is_empty()
                && name.len() <= 64
                && name
                    .chars()
                    .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit() || character == '.');
            return valid.then_some(Self::Symbol(name));
        }
        if let Some(file) = value.strip_prefix(IMAGE_PREFIX) {
            let valid = !file.is_empty()
                && !file.starts_with('.')
                && std::path::Path::new(file).extension().is_some_and(|extension| extension == "png")
                && file
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.'));
            return valid.then_some(Self::Image(file));
        }
        return None;
    }
}

impl Item {
    pub fn is_external(&self) -> bool {
        matches!(self.storage, MediaStorage::ExternalReference { .. })
    }

    pub fn source_fingerprint(&self) -> Option<&SourceFingerprint> {
        match &self.storage {
            MediaStorage::Managed => None,
            MediaStorage::ExternalReference { fingerprint } => Some(fingerprint),
        }
    }

    /// Intrinsic codec/decode support stays durable. Availability of a linked
    /// file is independent, and unvalidated/replaced sources are never played.
    pub fn is_playable(&self) -> bool {
        self.playable
            && self.availability != Availability::Unavailable
            && (!self.is_external() || (self.kind.supports_reference() && self.availability == Availability::Available))
    }

    pub fn geometry(&self) -> Geometry {
        return self.modes.get(&self.mode).copied().unwrap_or_default();
    }

    // Only a page itself knows whether it will play something.
    pub fn has_sound(&self) -> bool {
        return self.audio_codec.is_some() || self.kind == ItemKind::Web;
    }
}

pub const MAX_PLAYLISTS: usize = 256;
pub const MAX_PLAYLIST_ITEMS: usize = 10_000;
pub const MAX_PLAYLIST_MEMBERSHIPS: usize = 20_000;
pub const MAX_PLAYLIST_NAME: usize = 128;

fn default_playlist_interval() -> u32 {
    30
}

pub const MAX_DAILY_SLOTS: usize = 1440;
pub const MAX_DAILY_SLOTS_TOTAL: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct DailySlot {
    pub id: Uuid,
    #[serde(alias = "start_minute")]
    pub start_minute: u16,
    pub item: ItemId,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PlaylistSchedule {
    #[default]
    Timer,
    Daily {
        slots: Vec<DailySlot>,
    },
    /// Monday is index 0. An unassigned day does not change the current wallpaper.
    Weekly {
        days: [Option<ItemId>; 7],
    },
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarKey {
    Daily { slot_id: Uuid, start_minute: u16 },
    Weekly { day: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarSlot {
    pub key: CalendarKey,
    pub item: Option<ItemId>,
}

impl PlaylistSchedule {
    /// Resolve the local civil minute/weekday right now, not a queued history
    /// of boundaries. A skipped DST minute is never replayed and a repeated
    /// minute is evaluated as it appears on the actual local clock.
    pub fn calendar_slot(&self, weekday: usize, minute: u16) -> Option<CalendarSlot> {
        if weekday >= 7 || minute >= 1440 {
            return None;
        }
        match self {
            Self::Daily { slots } => {
                let position = slots.partition_point(|slot| slot.start_minute <= minute).checked_sub(1)?;
                let slot = slots[position];
                Some(CalendarSlot {
                    key: CalendarKey::Daily { slot_id: slot.id, start_minute: slot.start_minute },
                    item: Some(slot.item),
                })
            }
            Self::Weekly { days } => {
                Some(CalendarSlot { key: CalendarKey::Weekly { day: weekday }, item: days[weekday] })
            }
            Self::Timer | Self::Manual => None,
        }
    }

    fn daily_slot_count(&self) -> usize {
        match self {
            Self::Daily { slots } => slots.len(),
            _ => 0,
        }
    }

    fn validate(&self, members: &[ItemId]) -> Result<(), PlaylistError> {
        if matches!(self, Self::Timer | Self::Manual) {
            return Ok(());
        }
        let known: HashSet<ItemId> = members.iter().copied().collect();
        match self {
            Self::Daily { slots } => {
                if slots.len() > MAX_DAILY_SLOTS {
                    return Err(PlaylistError::Invalid("Daily schedule supports at most 1440 slots."));
                }
                if slots.first().is_some_and(|slot| slot.start_minute != 0)
                    || slots.windows(2).any(|pair| pair[0].start_minute >= pair[1].start_minute)
                    || slots.iter().any(|slot| slot.start_minute >= 1440)
                {
                    return Err(PlaylistError::Invalid(
                        "Daily schedule must start at midnight with increasing minute boundaries.",
                    ));
                }
                let mut ids = HashSet::new();
                if slots.iter().any(|slot| slot.id.is_nil() || !ids.insert(slot.id)) {
                    return Err(PlaylistError::Invalid("Daily schedule slot IDs must be unique."));
                }
                if slots.iter().any(|slot| !known.contains(&slot.item)) {
                    return Err(PlaylistError::Invalid("A scheduled wallpaper must belong to its playlist."));
                }
            }
            Self::Weekly { days } => {
                if days.iter().flatten().any(|item| !known.contains(item)) {
                    return Err(PlaylistError::Invalid("A scheduled wallpaper must belong to its playlist."));
                }
            }
            Self::Timer | Self::Manual => {}
        }
        Ok(())
    }

    /// A day or a week that is empty or still divided equally between the wallpapers is divided again when more are
    /// added. Otherwise a new one would be in the playlist and never be shown.
    fn divided_again(&self, before: &[ItemId], after: &[ItemId]) -> Option<Self> {
        if after.len() <= before.len() {
            return None;
        }
        let equally_divided = |slots: &[DailySlot]| {
            slots.len() == before.len()
                && slots.iter().zip(before).enumerate().all(|(index, (slot, item))| {
                    slot.item == *item && slot.start_minute == equal_start(index, slots.len())
                })
        };
        match self {
            Self::Daily { slots } if slots.is_empty() || equally_divided(slots) => {
                Some(Self::Daily { slots: equal_daily_slots(after).ok()? })
            }
            Self::Weekly { days } if *days == [None; 7] || *days == repeat_weekly_days(before) => {
                Some(Self::Weekly { days: repeat_weekly_days(after) })
            }
            _ => None,
        }
    }

    /// Keep surviving slot identities/boundaries. Removing a middle segment
    /// extends the prior one; removing the first shifts the next to midnight.
    /// Empty schedules remain explicit and never fall into the timer mode.
    fn repair(&mut self, members: &[ItemId], daily_limit: usize) -> bool {
        if matches!(self, Self::Timer | Self::Manual) {
            return false;
        }
        let known: HashSet<ItemId> = members.iter().copied().collect();
        match self {
            Self::Daily { slots } => {
                let before = slots.len();
                let limit = daily_limit.min(MAX_DAILY_SLOTS);
                let mut ids = HashSet::new();
                let mut minutes = HashSet::new();
                slots.retain(|slot| {
                    if ids.len() >= limit
                        || slot.id.is_nil()
                        || slot.start_minute >= 1440
                        || !known.contains(&slot.item)
                        || ids.contains(&slot.id)
                        || minutes.contains(&slot.start_minute)
                    {
                        return false;
                    }
                    ids.insert(slot.id);
                    minutes.insert(slot.start_minute);
                    true
                });
                let mut changed = slots.len() != before;
                if slots.windows(2).any(|pair| pair[0].start_minute >= pair[1].start_minute) {
                    slots.sort_by_key(|slot| slot.start_minute);
                    changed = true;
                }
                if let Some(first) = slots.first_mut()
                    && first.start_minute != 0
                {
                    first.start_minute = 0;
                    changed = true;
                }
                changed
            }
            Self::Weekly { days } => {
                let mut changed = false;
                for day in days {
                    if day.is_some_and(|item| !known.contains(&item)) {
                        *day = None;
                        changed = true;
                    }
                }
                changed
            }
            Self::Timer | Self::Manual => false,
        }
    }
}

/// Nearest five-minute position for dragging a border between its neighbours.
pub fn dragged_daily_minute(previous: u16, next: u16, wanted: u16) -> Option<u16> {
    const STEP: u16 = 5;
    if previous >= next || next > 1440 {
        return None;
    }
    let first = (previous / STEP + 1) * STEP;
    let last = (next - 1) / STEP * STEP;
    (first <= last).then(|| ((wanted.min(next) + STEP / 2) / STEP * STEP).clamp(first, last))
}

fn equal_start(index: usize, count: usize) -> u16 {
    u16::try_from(index * MAX_DAILY_SLOTS / count).unwrap_or_default()
}

/// Equal adjacent whole-minute segments of the 24-hour day. Each new
/// segment gets its own stable identity even when wallpapers are repeated.
pub fn equal_daily_slots(items: &[ItemId]) -> Result<Vec<DailySlot>, PlaylistError> {
    if items.len() > MAX_DAILY_SLOTS {
        return Err(PlaylistError::Invalid("Daily schedule supports at most 1440 slots."));
    }
    let mut slots = Vec::with_capacity(items.len());
    for (index, item) in items.iter().copied().enumerate() {
        let minute = equal_start(index, items.len());
        slots.push(DailySlot { id: Uuid::new_v4(), start_minute: minute, item });
    }
    Ok(slots)
}

/// Initial weekday layout repeats a short list; a later deleted/unassigned day
/// stays empty rather than silently changing the other six assignments.
pub fn repeat_weekly_days(items: &[ItemId]) -> [Option<ItemId>; 7] {
    std::array::from_fn(|day| (!items.is_empty()).then(|| items[day % items.len()]))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools, reason = "independent user-selectable playlist playback options")]
pub struct Playlist {
    pub id: PlaylistId,
    pub name: String,
    #[serde(default)]
    pub items: Vec<ItemId>,
    #[serde(default = "default_playlist_interval")]
    pub interval_minutes: u32,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default = "default_true")]
    pub auto_rotate: bool,
    #[serde(default)]
    pub schedule: PlaylistSchedule,
    #[serde(default)]
    pub wait_video_end: bool,
    #[serde(default)]
    pub change_while_paused: bool,
    #[serde(default)]
    pub start_first: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<KeyCombo>,
    #[serde(default)]
    pub revision: u64,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct PlaylistEdit {
    pub name: Option<String>,
    pub items: Option<Vec<ItemId>>,
    pub interval_minutes: Option<u32>,
    pub shuffle: Option<bool>,
    pub auto_rotate: Option<bool>,
    pub schedule: Option<PlaylistSchedule>,
    pub wait_video_end: Option<bool>,
    pub change_while_paused: Option<bool>,
    pub start_first: Option<bool>,
    pub transition: Option<Transition>,
    pub clear_transition: bool,
    pub hotkey: Option<KeyCombo>,
    pub clear_hotkey: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistError {
    NotFound,
    Invalid(&'static str),
    Conflict,
}

fn playlist_name(name: &str) -> Result<String, PlaylistError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_PLAYLIST_NAME {
        return Err(PlaylistError::Invalid("Playlist name must contain 1–128 characters."));
    }
    Ok(name.to_string())
}

fn playlist_interval(minutes: u32) -> Result<u32, PlaylistError> {
    if !(1..=1440).contains(&minutes) {
        return Err(PlaylistError::Invalid("Playlist interval must be between 1 and 1440 minutes."));
    }
    Ok(minutes)
}

impl Default for Playlist {
    fn default() -> Self {
        Self {
            id: Uuid::nil(),
            name: String::new(),
            items: Vec::new(),
            interval_minutes: default_playlist_interval(),
            shuffle: false,
            auto_rotate: true,
            schedule: PlaylistSchedule::Timer,
            wait_video_end: false,
            change_while_paused: false,
            start_first: false,
            transition: None,
            hotkey: None,
            revision: 0,
        }
    }
}

fn playlist_hotkey(combo: &KeyCombo) -> Result<KeyCombo, PlaylistError> {
    // The app checks collisions with global, item, and other playlist shortcuts
    // and registers the native hotkey before committing. Here only validate/
    // canonicalize the persisted key and at most four distinct modifiers.
    crate::hotkey::validate_shape(combo).map_err(|_| PlaylistError::Invalid("Invalid playlist shortcut."))?;
    crate::hotkey::parse(&crate::hotkey::format(combo))
        .map_err(|_| PlaylistError::Invalid("Invalid playlist shortcut."))
}

impl Playlist {
    fn revise(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn apply_options(&mut self, edit: PlaylistEdit) -> Result<(), PlaylistError> {
        if edit.clear_transition && edit.transition.is_some() {
            return Err(PlaylistError::Invalid("Choose a transition for the playlist or the general one, not both."));
        }
        if edit.clear_hotkey && edit.hotkey.is_some() {
            return Err(PlaylistError::Invalid("Set or clear the playlist shortcut, not both."));
        }
        if let Some(schedule) = edit.schedule {
            // Validate against the proposed membership, after any simultaneous edit.
            schedule.validate(&self.items)?;
            self.schedule = schedule;
        } else {
            self.schedule.repair(&self.items, MAX_DAILY_SLOTS);
        }
        if let Some(wait) = edit.wait_video_end {
            self.wait_video_end = wait;
        }
        if let Some(change) = edit.change_while_paused {
            self.change_while_paused = change;
        }
        if let Some(first) = edit.start_first {
            self.start_first = first;
        }
        if edit.clear_transition {
            self.transition = None;
        } else if let Some(mut transition) = edit.transition {
            transition.normalize();
            self.transition = Some(transition);
        }
        if edit.clear_hotkey {
            self.hotkey = None;
        } else if let Some(hotkey) = edit.hotkey {
            self.hotkey = Some(playlist_hotkey(&hotkey)?);
        }
        Ok(())
    }

    fn normalize_options(&mut self, daily_limit: usize) -> bool {
        let mut changed = self.schedule.repair(&self.items, daily_limit);
        if let Some(transition) = &mut self.transition {
            let before = transition.clone();
            transition.normalize();
            changed |= *transition != before;
        }
        if let Some(hotkey) = &self.hotkey {
            let canonical = playlist_hotkey(hotkey).ok();
            if canonical.as_ref() != Some(hotkey) {
                self.hotkey = canonical;
                changed = true;
            }
        }
        changed
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Assignment {
    #[serde(default)]
    pub item: Option<ItemId>,
    #[serde(default)]
    pub geometry_override: Option<Geometry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist: Option<PlaylistId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
/// The wallpaper and the moment of it that the Lock Screen shows.
pub struct LockAssignment {
    pub item: ItemId,
    #[serde(default)]
    pub time: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Placement {
    #[serde(default)]
    pub default: Assignment,
    #[serde(default)]
    pub spaces: BTreeMap<String, Assignment>,
    #[serde(default, skip_serializing_if = "scoped_assignment::ScopedAssignments::is_empty")]
    pub display_targets: scoped_assignment::ScopedAssignments,
    #[serde(default)]
    pub lock: Option<LockAssignment>,
    #[serde(default)]
    pub safe_default: Option<ItemId>,
    #[serde(default)]
    pub safe: BTreeMap<String, ItemId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut_back: Option<ItemId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut_back_playlist: Option<PlaylistId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut_lock_back: Option<LockAssignment>,
}

impl Placement {
    /// Remembers what a wallpaper's shortcut takes the place of. Its next press brings that back.
    pub fn interrupt(&mut self, shown: &Assignment, by: ItemId) {
        self.shortcut_back = shown.item.filter(|item| *item != by);
        self.shortcut_back_playlist = shown.playlist;
    }
}

/// Authoritative managed-media location (only media, not the bootstrap
/// settings/manifest/locks or caches). The owner marker and generation must
/// be verified by storage before use; no fallback to another path on failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaRoot {
    pub path: String,
    pub owner: Uuid,
    pub generation: Uuid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_root: Option<MediaRoot>,
    pub items: Vec<Item>,
    pub folders: Vec<Folder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub playlists: Vec<Playlist>,
    pub placement: Placement,
}

impl Default for Library {
    fn default() -> Self {
        return Self {
            v: LIBRARY_VERSION,
            media_root: None,
            items: Vec::new(),
            folders: Vec::new(),
            playlists: Vec::new(),
            placement: Placement::default(),
        };
    }
}

impl Library {
    /// Match an already borrowed current row, not a detached copy with the
    /// same ID or an ordinal from an old/redacted projection. This is only
    /// identity within the caller's borrow; it grants no filesystem access.
    pub(crate) fn same_item_at(&self, position: usize, item: &Item) -> Option<&Item> {
        self.items.get(position).filter(|live| std::ptr::eq(*live, item))
    }

    pub fn is_locked_folder(&self, folder: Option<FolderId>) -> bool {
        return folder.is_some_and(|id| self.folders.iter().any(|candidate| candidate.id == id && candidate.locked));
    }

    pub fn is_private(&self, item: &Item) -> bool {
        return self.is_locked_folder(item.folder);
    }

    pub fn is_private_id(&self, id: ItemId) -> bool {
        return self.items.iter().find(|item| item.id == id).is_some_and(|item| self.is_private(item));
    }

    /// The wallpaper chosen for the Lock Screen. A private one is never shown there, so it follows the desktop then.
    pub fn lock_screen(&self) -> Option<LockAssignment> {
        self.placement.lock.filter(|lock| !self.is_private_id(lock.item))
    }

    pub fn playlist(&self, id: PlaylistId) -> Option<&Playlist> {
        self.playlists.iter().find(|playlist| playlist.id == id)
    }

    pub fn playlist_mut(&mut self, id: PlaylistId) -> Option<&mut Playlist> {
        self.playlists.iter_mut().find(|playlist| playlist.id == id)
    }

    /// A playlist with any private member is private as a whole; callers must
    /// redact its metadata rather than expose the hidden membership by its count.
    pub fn playlist_private(&self, id: PlaylistId) -> bool {
        let Some(playlist) = self.playlist(id) else { return false };
        if playlist.items.is_empty() {
            return false;
        }
        let locked = self.locked_folders();
        if locked.is_empty() {
            return false;
        }
        let ids: HashSet<ItemId> = playlist.items.iter().copied().collect();
        self.items.iter().any(|item| ids.contains(&item.id) && item.folder.is_some_and(|id| locked.contains(&id)))
    }

    /// Membership order is independent of library/folder order. Eligibility is
    /// recomputed against the live library every time, including a privacy lock.
    pub fn playlist_eligible(&self, id: PlaylistId, unlocked: bool) -> Vec<ItemId> {
        let Some(playlist) = self.playlist(id).filter(|playlist| !playlist.items.is_empty()) else { return Vec::new() };
        let locked = if unlocked { HashSet::new() } else { self.locked_folders() };
        let usable: HashSet<ItemId> = self
            .items
            .iter()
            .filter(|item| item.is_playable() && (unlocked || item.folder.is_none_or(|id| !locked.contains(&id))))
            .map(|item| item.id)
            .collect();
        playlist.items.iter().copied().filter(|id| usable.contains(id)).collect()
    }

    fn locked_folders(&self) -> HashSet<FolderId> {
        self.folders.iter().filter(|folder| folder.locked).map(|folder| folder.id).collect()
    }

    fn validated_members(&self, items: Vec<ItemId>) -> Result<Vec<ItemId>, PlaylistError> {
        if items.is_empty() {
            return Ok(items);
        }
        let known: HashSet<ItemId> = self.items.iter().map(|item| item.id).collect();
        let mut seen = HashSet::new();
        let mut unique = Vec::new();
        for item in items {
            if !known.contains(&item) {
                return Err(PlaylistError::Invalid("Playlist contains a missing wallpaper."));
            }
            if seen.insert(item) {
                if unique.len() == MAX_PLAYLIST_ITEMS {
                    return Err(PlaylistError::Invalid("Playlist has too many wallpapers."));
                }
                unique.push(item);
            }
        }
        Ok(unique)
    }

    fn check_playlist_capacity(&self, replaced: Option<PlaylistId>, count: usize) -> Result<(), PlaylistError> {
        let existing: usize = self
            .playlists
            .iter()
            .filter(|playlist| Some(playlist.id) != replaced)
            .map(|playlist| playlist.items.len())
            .sum();
        if existing.saturating_add(count) > MAX_PLAYLIST_MEMBERSHIPS {
            return Err(PlaylistError::Invalid("Playlist library has too many wallpaper memberships."));
        }
        Ok(())
    }

    fn check_schedule_capacity(&self, replaced: Option<PlaylistId>, count: usize) -> Result<(), PlaylistError> {
        let existing: usize = self
            .playlists
            .iter()
            .filter(|playlist| Some(playlist.id) != replaced)
            .map(|playlist| playlist.schedule.daily_slot_count())
            .sum();
        if existing.saturating_add(count) > MAX_DAILY_SLOTS_TOTAL {
            return Err(PlaylistError::Invalid("Playlist library has too many daily schedule slots."));
        }
        Ok(())
    }

    pub fn create_playlist(&mut self, mut edit: PlaylistEdit) -> Result<PlaylistId, PlaylistError> {
        if self.playlists.len() >= MAX_PLAYLISTS {
            return Err(PlaylistError::Invalid("Too many playlists."));
        }
        let name = playlist_name(edit.name.as_deref().unwrap_or_default())?;
        let items = self.validated_members(edit.items.take().unwrap_or_default())?;
        let interval_minutes = playlist_interval(edit.interval_minutes.unwrap_or_else(default_playlist_interval))?;
        self.check_playlist_capacity(None, items.len())?;
        let id = Uuid::new_v4();
        let mut playlist = Playlist {
            id,
            name,
            items,
            interval_minutes,
            shuffle: edit.shuffle.unwrap_or(false),
            auto_rotate: edit.auto_rotate.unwrap_or(true),
            ..Playlist::default()
        };
        playlist.apply_options(edit)?;
        self.check_schedule_capacity(None, playlist.schedule.daily_slot_count())?;
        self.playlists.push(playlist);
        Ok(id)
    }

    pub fn edit_playlist(
        &mut self,
        id: PlaylistId,
        expected_revision: Option<u64>,
        mut edit: PlaylistEdit,
    ) -> Result<(), PlaylistError> {
        let original = self.playlist(id).ok_or(PlaylistError::NotFound)?;
        if expected_revision.is_some_and(|revision| revision != original.revision) {
            return Err(PlaylistError::Conflict);
        }
        // Validate every changed field and capacity before mutating anything.
        let mut replacement = original.clone();
        if let Some(name) = edit.name.take() {
            replacement.name = playlist_name(&name)?;
        }
        if let Some(items) = edit.items.take() {
            replacement.items = self.validated_members(items)?;
            if edit.schedule.is_none()
                && let Some(schedule) = original.schedule.divided_again(&original.items, &replacement.items)
                && self.check_schedule_capacity(Some(id), schedule.daily_slot_count()).is_ok()
            {
                replacement.schedule = schedule;
            }
        }
        if let Some(interval) = edit.interval_minutes {
            replacement.interval_minutes = playlist_interval(interval)?;
        }
        if let Some(shuffle) = edit.shuffle {
            replacement.shuffle = shuffle;
        }
        if let Some(auto_rotate) = edit.auto_rotate {
            replacement.auto_rotate = auto_rotate;
        }
        replacement.apply_options(edit)?;
        self.check_playlist_capacity(Some(id), replacement.items.len())?;
        self.check_schedule_capacity(Some(id), replacement.schedule.daily_slot_count())?;
        if replacement != *original {
            replacement.revise();
            // The same playlist is still present: nothing else can mutate this library between the two borrows.
            *self.playlist_mut(id).ok_or(PlaylistError::NotFound)? = replacement;
            self.reconcile_playlist_assignments();
        }
        Ok(())
    }

    pub fn delete_playlist(&mut self, id: PlaylistId, expected_revision: Option<u64>) -> Result<(), PlaylistError> {
        let original = self.playlist(id).ok_or(PlaylistError::NotFound)?;
        if expected_revision.is_some_and(|revision| revision != original.revision) {
            return Err(PlaylistError::Conflict);
        }
        self.playlists.retain(|playlist| playlist.id != id);
        self.clear_playlist_assignments(id);
        Ok(())
    }

    /// A removed list becomes an ordinary static assignment. Retain its current
    /// wallpaper and geometry; deleting a playlist never deletes a media item.
    pub fn clear_playlist_assignments(&mut self, id: PlaylistId) -> bool {
        let mut changed = self.placement.display_targets.forget_playlist(id);
        for assignment in std::iter::once(&mut self.placement.default).chain(self.placement.spaces.values_mut()) {
            if assignment.playlist == Some(id) {
                assignment.playlist = None;
                changed = true;
            }
        }
        if self.placement.shortcut_back_playlist == Some(id) {
            self.placement.shortcut_back_playlist = None;
            changed = true;
        }
        changed
    }

    pub fn forget_playlist_items(&mut self, removed: &[ItemId]) -> bool {
        if removed.is_empty() {
            return false;
        }
        let removed: HashSet<ItemId> = removed.iter().copied().collect();
        let mut changed = false;
        for playlist in &mut self.playlists {
            let before = playlist.items.len();
            playlist.items.retain(|id| !removed.contains(id));
            if before != playlist.items.len() {
                playlist.schedule.repair(&playlist.items, MAX_DAILY_SLOTS);
                playlist.revise();
                changed = true;
            }
        }
        changed | self.reconcile_playlist_assignments()
    }

    /// Version 2.3.0 drops the revision of a converted file when it saves the library. The name of the file still has it.
    pub fn recall_revisions(&mut self) -> bool {
        let mut recalled = false;
        for item in &mut self.items {
            if item.is_external() || item.media_revision.is_some() || !item.kind.supports_reference() {
                continue;
            }
            let id = item.id.to_string();
            let stem = std::path::Path::new(&item.path).file_stem().and_then(std::ffi::OsStr::to_str);
            let named = stem.and_then(|stem| stem.strip_prefix(&id)?.strip_prefix("--"));
            let revision = named.and_then(|text| Uuid::parse_str(text).ok().filter(|found| found.to_string() == text));
            item.media_revision = revision.filter(|revision| !revision.is_nil());
            recalled |= item.media_revision.is_some();
        }
        return recalled;
    }

    /// Repair only playlist-specific data loaded from disk. Legacy assignments
    /// are unchanged, and private members/cursors are preserved through a lock.
    pub fn normalize_playlists(&mut self) -> bool {
        if self.playlists.is_empty() {
            return self.reconcile_playlist_assignments();
        }
        let known: HashSet<ItemId> = self.items.iter().map(|item| item.id).collect();
        let mut seen_playlists = HashSet::new();
        let mut remaining = MAX_PLAYLIST_MEMBERSHIPS;
        let mut daily_remaining = MAX_DAILY_SLOTS_TOTAL;
        let before = self.playlists.len();
        self.playlists.retain(|playlist| {
            !playlist.id.is_nil() && seen_playlists.len() < MAX_PLAYLISTS && seen_playlists.insert(playlist.id)
        });
        let mut changed = before != self.playlists.len();
        for playlist in &mut self.playlists {
            let mut mutated = false;
            let name: String = playlist.name.trim().chars().take(MAX_PLAYLIST_NAME).collect();
            let name = if name.is_empty() { "Playlist".to_string() } else { name };
            if playlist.name != name {
                playlist.name = name;
                mutated = true;
            }
            let interval = playlist.interval_minutes.clamp(1, 1440);
            if playlist.interval_minutes != interval {
                playlist.interval_minutes = interval;
                mutated = true;
            }
            let before = playlist.items.len();
            let limit = MAX_PLAYLIST_ITEMS.min(remaining);
            let mut seen = HashSet::new();
            playlist.items.retain(|id| seen.len() < limit && known.contains(id) && seen.insert(*id));
            remaining -= playlist.items.len();
            if before != playlist.items.len() {
                mutated = true;
            }
            mutated |= playlist.normalize_options(daily_remaining);
            daily_remaining -= playlist.schedule.daily_slot_count();
            if mutated {
                playlist.revise();
                changed = true;
            }
        }
        changed | self.reconcile_playlist_assignments()
    }

    fn reconcile_playlist_assignments(&mut self) -> bool {
        let scoped_before = self.placement.display_targets.clone();
        if self.placement.default.playlist.is_none()
            && self.placement.spaces.values().all(|assignment| assignment.playlist.is_none())
            && self.placement.display_targets.assignments().all(|assignment| assignment.playlist.is_none())
        {
            self.placement.display_targets.prune_invalid_shortcuts();
            return self.placement.display_targets != scoped_before;
        }
        let playable: HashSet<ItemId> = self.items.iter().filter(|item| item.playable).map(|item| item.id).collect();
        let members: HashMap<PlaylistId, HashSet<ItemId>> =
            self.playlists.iter().map(|playlist| (playlist.id, playlist.items.iter().copied().collect())).collect();
        let mut changed = false;
        for assignment in std::iter::once(&mut self.placement.default)
            .chain(self.placement.spaces.values_mut())
            .chain(self.placement.display_targets.assignments_mut())
        {
            let Some(id) = assignment.playlist else { continue };
            if let Some(members) = members.get(&id) {
                if assignment.item.is_some_and(|item| !members.contains(&item) || !playable.contains(&item)) {
                    // The runtime will choose an eligible member using the current privacy state.
                    assignment.item = None;
                    changed = true;
                }
            } else {
                assignment.playlist = None;
                changed = true;
            }
        }
        self.placement.display_targets.prune_invalid_shortcuts();
        changed || self.placement.display_targets != scoped_before
    }

    pub fn create_folder(&mut self, name: String) -> FolderId {
        let id = Uuid::new_v4();
        self.folders.push(Folder { id, name, icon: None, locked: false, hidden: false });
        return id;
    }

    pub fn visible_workshop_item(&self, id: u64, unlocked: bool) -> Option<ItemId> {
        self.items
            .iter()
            .find(|item| item.workshop == Some(id) && (unlocked || !self.is_private(item)))
            .map(|item| item.id)
    }

    pub fn rename_item(&mut self, id: ItemId, title: String) -> bool {
        let Some(item) = self.items.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        item.title = title;
        return true;
    }

    pub fn move_items(&mut self, ids: &[ItemId], folder: Option<FolderId>) -> usize {
        let mut moved = 0usize;
        for item in &mut self.items {
            if ids.contains(&item.id) {
                item.folder = folder;
                moved += 1;
            }
        }
        return moved;
    }

    pub fn has_folder(&self, id: FolderId) -> bool {
        return self.folders.iter().any(|folder| folder.id == id);
    }

    pub fn set_folder_icon(&mut self, id: FolderId, icon: Option<String>) -> bool {
        let Some(folder) = self.folders.iter_mut().find(|folder| folder.id == id) else {
            return false;
        };
        folder.icon = icon;
        return true;
    }

    pub fn drop_icon(&mut self, icon: &str) -> usize {
        let mut cleared = 0;
        for folder in &mut self.folders {
            if folder.icon.as_deref() == Some(icon) {
                folder.icon = None;
                cleared += 1;
            }
        }
        return cleared;
    }

    pub fn rename_folder(&mut self, id: FolderId, name: String) -> bool {
        let Some(folder) = self.folders.iter_mut().find(|folder| folder.id == id) else {
            return false;
        };
        folder.name = name;
        return true;
    }

    pub fn delete_folder(&mut self, id: FolderId) -> Option<usize> {
        let before = self.folders.len();
        self.folders.retain(|folder| folder.id != id);
        if self.folders.len() == before {
            return None;
        }
        let mut moved = 0usize;
        for item in &mut self.items {
            if item.folder == Some(id) {
                item.folder = None;
                moved += 1;
            }
        }
        return Some(moved);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    En,
    Ru,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RuleScope {
    #[default]
    Running,
    Frontmost,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppRule {
    pub bundle_id: String,
    #[serde(default)]
    pub scope: RuleScope,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tools {
    pub install_consent: bool,
}

impl Default for Tools {
    fn default() -> Self {
        return Self { install_consent: false };
    }
}

pub const SCENE_FPS: [u32; 4] = [15, 30, 60, 120];
pub const SPEEDS: std::ops::RangeInclusive<f32> = 0.25..=4.0;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scenes {
    pub fps_limit: u32,
    pub listen: bool,
    pub engine_folder: Option<String>,
    pub steam_account: Option<String>,
}

impl Default for Scenes {
    fn default() -> Self {
        return Self { fps_limit: 30, listen: true, engine_folder: None, steam_account: None };
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Privacy {
    pub lock_on_screen_lock: bool,
    pub lock_on_display: bool,
    pub lock_on_idle: bool,
    pub idle_minutes: u32,
    pub hide_desktop: bool,
}

impl Default for Privacy {
    fn default() -> Self {
        return Self {
            lock_on_screen_lock: true,
            lock_on_display: true,
            lock_on_idle: false,
            idle_minutes: 15,
            hide_desktop: false,
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AppearanceMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Style {
    pub name: String,
    pub accent: String,
    pub canvas: String,
}

pub const STYLE_FORMAT: u32 = 1;

// This controls the *rendered* live wallpaper, never the source or lock-screen still.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum WallpaperTint {
    #[default]
    Original,
    MacosAccent,
    Theme,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub mode: AppearanceMode,
    pub wallpaper_tint: WallpaperTint,
    pub tint_window: bool,
    pub theme: String,
    pub accent: String,
    pub canvas: String,
    pub list: bool,
    pub styles: Vec<Style>,
}

impl Style {
    pub fn new(name: &str, accent: &str, canvas: &str) -> Result<Self, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("a style needs a name".to_string());
        }
        let color = |value: &str| {
            let hex = value.trim().trim_start_matches('#');
            if hex.len() == 6 && hex.chars().all(|character| character.is_ascii_hexdigit()) {
                return Ok(format!("#{}", hex.to_ascii_uppercase()));
            }
            return Err(format!("“{value}” is not a #RRGGBB color"));
        };
        return Ok(Self { name: name.chars().take(40).collect(), accent: color(accent)?, canvas: color(canvas)? });
    }

    pub fn export(&self) -> String {
        let value = serde_json::json!({
            "livewall_style": STYLE_FORMAT,
            "name": self.name,
            "accent": self.accent,
            "canvas": self.canvas,
        });
        return serde_json::to_string_pretty(&value).unwrap_or_default();
    }

    pub fn import(text: &str) -> Result<Vec<Self>, String> {
        let value: Value = serde_json::from_str(text).map_err(|_| "the file is not a LiveWall style".to_string())?;
        let entries: Vec<Value> = match &value {
            Value::Array(list) => list.clone(),
            Value::Object(map) if map.contains_key("styles") => {
                map.get("styles").and_then(Value::as_array).cloned().unwrap_or_default()
            }
            Value::Object(_) => vec![value.clone()],
            _ => Vec::new(),
        };
        let field = |entry: &Value, key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        let styles = entries
            .iter()
            .map(|entry| Self::new(&field(entry, "name"), &field(entry, "accent"), &field(entry, "canvas")))
            .collect::<Result<Vec<_>, _>>()?;
        if styles.is_empty() {
            return Err("the file has no styles".to_string());
        }
        return Ok(styles);
    }
}

impl Appearance {
    pub fn add_style(&mut self, mut style: Style, taken: &[&str]) -> String {
        let base = style.name.clone();
        let used = |name: &str, styles: &[Style]| {
            return taken.iter().any(|other| other.eq_ignore_ascii_case(name))
                || styles.iter().any(|other| other.name.eq_ignore_ascii_case(name));
        };
        let mut counter = 2;
        while used(&style.name, &self.styles) {
            style.name = format!("{base} {counter}");
            counter += 1;
        }
        let name = style.name.clone();
        self.styles.push(style);
        return name;
    }

    pub fn remove_style(&mut self, name: &str, fallback: &str) -> bool {
        let before = self.styles.len();
        self.styles.retain(|style| style.name != name);
        if self.theme == name {
            self.theme = fallback.to_string();
        }
        return self.styles.len() != before;
    }
}

impl Default for Appearance {
    fn default() -> Self {
        return Self {
            mode: AppearanceMode::System,
            wallpaper_tint: WallpaperTint::Original,
            tint_window: true,
            theme: "Violet".to_string(),
            accent: "#866A8C".to_string(),
            canvas: "#947C8E".to_string(),
            list: false,
            styles: Vec::new(),
        };
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Settings {
    pub muted: bool,
    pub volume: f32,
    pub speed: f32,
    pub auto_rotate: bool,
    pub rotate_minutes: u32,
    pub shuffle: bool,
    pub pause_when_focused: bool,
    pub pause_when_maximized: bool,
    pub pause_when_fullscreen: bool,
    pub pause_when_hot: bool,
    pub pause_when_low_power: bool,
    pub workshop_show_mature_results: bool,
    pub app_rules: Vec<AppRule>,
    pub optimize_on_import: bool,
    pub copy_added_files: bool,
    pub optimize_fps_limit: u32,
    pub stop_after_seconds: u32,
    pub adaptive_fps: bool,
    pub launch_at_login: bool,
    pub open_library_at_launch: bool,
    pub dock_icon: bool,
    pub language: Option<Language>,
    pub hotkeys: Hotkeys,
    pub tools: Tools,
    pub transition: Transition,
    pub appearance: Appearance,
    pub privacy: Privacy,
    pub scenes: Scenes,
}

impl Default for Settings {
    fn default() -> Self {
        return Self {
            muted: true,
            volume: 1.0,
            speed: 1.0,
            auto_rotate: false,
            rotate_minutes: 30,
            shuffle: false,
            pause_when_focused: false,
            pause_when_maximized: true,
            pause_when_fullscreen: true,
            pause_when_hot: true,
            pause_when_low_power: true,
            workshop_show_mature_results: false,
            app_rules: Vec::new(),
            optimize_on_import: true,
            copy_added_files: true,
            optimize_fps_limit: 30,
            stop_after_seconds: 30,
            adaptive_fps: false,
            launch_at_login: false,
            open_library_at_launch: true,
            dock_icon: true,
            language: None,
            hotkeys: Hotkeys::default(),
            tools: Tools::default(),
            transition: Transition::default(),
            appearance: Appearance::default(),
            privacy: Privacy::default(),
            scenes: Scenes::default(),
        };
    }
}

impl Settings {
    /// Runtime rate, independent of the import/encode limit and the saved manual scene rate.
    pub fn scene_fps(&self, limited_power: bool) -> u32 {
        return self.adaptive_cap(limited_power).unwrap_or(self.scenes.fps_limit);
    }

    pub fn adaptive_cap(&self, limited_power: bool) -> Option<u32> {
        return self.adaptive_fps.then_some(if limited_power { 30 } else { 60 });
    }

    pub fn normalize(&mut self) {
        self.volume = self.volume.clamp(0.0, 1.0);
        self.speed = self.speed.clamp(*SPEEDS.start(), *SPEEDS.end());
        self.optimize_fps_limit = self.optimize_fps_limit.clamp(15, 120);
        self.rotate_minutes = self.rotate_minutes.clamp(1, 1440);
        self.privacy.idle_minutes = self.privacy.idle_minutes.clamp(1, 1440);
        self.scenes.fps_limit = self.scenes.fps_limit.clamp(SCENE_FPS[0], SCENE_FPS[SCENE_FPS.len() - 1]);
        self.transition.normalize();
    }
}

pub fn apply_patch(settings: &mut Settings, patch: &Value) -> Result<bool, String> {
    let mut base = serde_json::to_value(&*settings).map_err(|error| error.to_string())?;
    merge_patch(&mut base, patch);
    let mut merged: Settings = serde_json::from_value(base).map_err(|error| error.to_string())?;
    merged.normalize();
    if *settings == merged {
        return Ok(false);
    }
    *settings = merged;
    Ok(true)
}

fn merge_patch(target: &mut Value, patch: &Value) {
    let Some(patch_map) = patch.as_object() else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(serde_json::Map::new());
    }
    let Some(target_map) = target.as_object_mut() else {
        return;
    };
    for (key, value) in patch_map {
        if value.is_null() {
            target_map.remove(key);
        } else {
            merge_patch(target_map.entry(key.clone()).or_insert(Value::Null), value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obsolete_prerelease_desktop_preference_is_ignored() {
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        let expected = old.clone();
        for enabled in [false, true] {
            old["default_screen_static_opt_in"] = enabled.into();
            let loaded: Settings = serde_json::from_value(old.clone()).unwrap();
            assert_eq!(serde_json::to_value(loaded).unwrap(), expected);
        }
    }

    #[test]
    fn settings_defaults_from_empty_object() {
        let settings: Settings = serde_json::from_str("{}").expect("empty object");
        assert!(settings.muted);
        assert!((settings.volume - 1.0).abs() < f32::EPSILON);
        assert!((settings.speed - 1.0).abs() < f32::EPSILON);
        assert!(!settings.auto_rotate);
        assert_eq!(settings.rotate_minutes, 30);
        assert!(!settings.shuffle);
        assert!(settings.pause_when_maximized);
        assert!(settings.pause_when_fullscreen);
        assert!(settings.pause_when_hot);
        assert!(!settings.pause_when_focused);
        assert!(settings.optimize_on_import);
        assert_eq!(settings.optimize_fps_limit, 30);
        assert_eq!(settings.stop_after_seconds, 30);
        assert!(!settings.launch_at_login);
        assert!(settings.language.is_none());
        assert_eq!(settings.hotkeys, Hotkeys::default());
    }

    #[test]
    fn settings_partial_object_keeps_other_defaults() {
        let settings: Settings = serde_json::from_str(r#"{"volume":0.5,"shuffle":true}"#).expect("partial");
        assert!((settings.volume - 0.5).abs() < f32::EPSILON);
        assert!(settings.shuffle);
        assert!(settings.muted);
        assert_eq!(settings.stop_after_seconds, 30);
    }

    #[test]
    fn adaptive_frame_rate_migrates_and_keeps_the_manual_rate() {
        let mut settings: Settings = serde_json::from_str(r#"{"scenes":{"fps_limit":120}}"#).expect("old settings");
        assert!(!settings.adaptive_fps);
        assert_eq!(settings.scene_fps(true), 120);
        assert_eq!(settings.adaptive_cap(true), None);
        apply_patch(&mut settings, &serde_json::json!({ "adaptive_fps": true })).expect("enable");
        assert_eq!(settings.scene_fps(true), 30);
        assert_eq!(settings.scene_fps(false), 60);
        assert_eq!(settings.adaptive_cap(true), Some(30));
        settings = serde_json::from_value(serde_json::to_value(&settings).expect("save")).expect("reload");
        assert!(settings.adaptive_fps);
        assert_eq!(settings.scenes.fps_limit, 120);
        assert_eq!(settings.optimize_fps_limit, 30, "import policy is independent");
        apply_patch(&mut settings, &serde_json::json!({ "adaptive_fps": false })).expect("disable");
        assert_eq!(settings.scene_fps(true), 120);
        assert_eq!(settings.scene_fps(false), 120);
        assert_eq!(settings.adaptive_cap(false), None);
    }

    #[test]
    fn normalize_clamps_fps_limit() {
        let mut settings = Settings { optimize_fps_limit: 999, ..Settings::default() };
        settings.normalize();
        assert_eq!(settings.optimize_fps_limit, 120);
        let mut settings = Settings { optimize_fps_limit: 1, ..Settings::default() };
        settings.normalize();
        assert_eq!(settings.optimize_fps_limit, 15);
    }

    #[test]
    fn normalize_clamps_rotate_minutes() {
        let mut settings = Settings { rotate_minutes: 0, ..Settings::default() };
        settings.normalize();
        assert_eq!(settings.rotate_minutes, 1);
        let mut settings = Settings { rotate_minutes: 100_000, ..Settings::default() };
        settings.normalize();
        assert_eq!(settings.rotate_minutes, 1440);
    }

    #[test]
    fn library_defaults_from_empty_object() {
        let library: Library = serde_json::from_str("{}").expect("empty object");
        assert_eq!(library, Library::default());
        assert_eq!(library.v, LIBRARY_VERSION);
    }

    #[test]
    fn legacy_per_display_placement_is_dropped() {
        let library: Library = serde_json::from_str(
            r#"{"v":1,"placement":{"default":{"item":null},"displays":{"D":{"item":"11111111-1111-1111-1111-111111111111"}},"spaces":{"S":{"item":null}}}}"#,
        )
        .expect("legacy placement");
        assert_eq!(library.placement.spaces.len(), 1);
        assert!(library.placement.spaces.contains_key("S"));
    }

    fn fingerprint() -> SourceFingerprint {
        SourceFingerprint {
            identity: SourceIdentity {
                volume: None,
                device: 42,
                inode: 9,
                birth: Some(FileTime { seconds: 100, nanoseconds: 2 }),
            },
            size: 128,
            modified: FileTime { seconds: 100, nanoseconds: 500 },
        }
    }

    #[test]
    fn external_volume_identity_survives_remount_but_never_accepts_another_volume() {
        let legacy = fingerprint().identity;
        let known = SourceIdentity { volume: Some(Uuid::from_u128(1)), ..legacy };
        let reconnected = SourceIdentity { device: legacy.device + 1, ..known };
        let other_volume = SourceIdentity { volume: Some(Uuid::from_u128(2)), ..reconnected };
        assert_eq!(known, reconnected);
        assert!(legacy.accepts_observation(&known));
        assert!(!legacy.accepts_observation(&reconnected));
        assert!(!known.accepts_observation(&other_volume));
        assert!(!known.accepts_observation(&legacy));
    }

    #[test]
    fn media_ownership_and_copy_policy_migrate_without_trusting_saved_availability() {
        let legacy = serde_json::json!({"v":1, "items":[{
            "id":Uuid::from_u128(42),"kind":"video","path":"/tmp/legacy.mp4","title":"Legacy",
            "added_at":"1970-01-01T00:00:00Z"
        }]});
        let mut library: Library = serde_json::from_value(legacy).expect("legacy");
        assert!(library.media_root.is_none());
        assert_eq!(library.items[0].storage, MediaStorage::Managed);
        assert!(library.items[0].is_playable());
        library.items[0].availability = Availability::Unavailable;
        assert!(!library.items[0].is_playable());
        library.items[0].availability = Availability::Unknown;
        assert!(Settings::default().copy_added_files);
        assert!(serde_json::from_str::<Settings>("{}").expect("legacy settings").copy_added_files);
        let mut settings = Settings::default();
        apply_patch(&mut settings, &serde_json::json!({"copy_added_files":false})).expect("settings patch");
        assert!(!serde_json::from_value::<Settings>(serde_json::to_value(settings).unwrap()).unwrap().copy_added_files);

        library.media_root = Some(MediaRoot {
            path: "/tmp/owned-root".into(),
            owner: Uuid::from_u128(11),
            generation: Uuid::from_u128(12),
        });
        library.items[0].storage = MediaStorage::ExternalReference { fingerprint: fingerprint() };
        library.items[0].availability = Availability::Available;
        assert!(library.items[0].is_external() && library.items[0].is_playable());
        let serialized = serde_json::to_value(&library).expect("serialize");
        assert_eq!(serialized["items"][0]["storage"]["kind"], "external-reference");
        assert!(serialized["items"][0].get("availability").is_none());
        let mut injected = serialized;
        injected["items"][0]["availability"] = serde_json::json!("available");
        let loaded: Library = serde_json::from_value(injected).expect("load");
        assert_eq!(loaded.media_root, library.media_root);
        let restored = &loaded.items[0];
        assert_eq!(restored.source_fingerprint(), Some(&fingerprint()));
        assert_eq!(restored.availability, Availability::Unknown);
        assert!(restored.playable && !restored.is_playable());
    }

    #[test]
    fn only_the_own_name_of_a_converted_file_tells_its_revision() {
        let (id, other, revision) = (Uuid::from_u128(0xa1), Uuid::from_u128(0xa2), Uuid::from_u128(0xb1));
        let recalled = |name: String, kind: &str| {
            let mut library: Library = serde_json::from_value(serde_json::json!({"v": 1, "items": [{
                "id": id, "kind": kind, "path": format!("/library/Wallpapers/{name}"), "title": "A",
                "added_at": "1970-01-01T00:00:00Z"
            }]}))
            .unwrap();
            let changed = library.recall_revisions();
            assert_eq!(changed, library.items[0].media_revision.is_some());
            assert!(!library.recall_revisions(), "once");
            return library.items[0].media_revision;
        };
        assert_eq!(recalled(format!("{id}--{revision}.mov"), "video"), Some(revision));
        for name in [
            format!("{id}.mov"),
            format!("{other}--{revision}.mov"),
            format!("{id}--{}.mov", Uuid::nil()),
            format!("{id}--{}.mov", revision.to_string().to_uppercase()),
            format!("{id}--{revision}--{revision}.mov"),
            format!("{id}-{revision}.mov"),
            format!("{id}--{revision}.optimize.mov"),
        ] {
            assert_eq!(recalled(name.clone(), "video"), None, "{name}");
        }
        assert_eq!(recalled(format!("{id}--{revision}.pkg"), "scene"), None);
    }

    #[test]
    fn source_fingerprint_requires_relink_for_identity_change_not_content_edit() {
        let known = fingerprint();
        assert_eq!(known.classify(None), ReferenceChange::Missing);
        assert_eq!(known.classify(Some(&known)), ReferenceChange::Unchanged);
        let mut changed = known;
        changed.modified.nanoseconds += 1;
        assert_eq!(known.classify(Some(&changed)), ReferenceChange::Modified);
        changed = known;
        changed.size += 1;
        assert_eq!(known.classify(Some(&changed)), ReferenceChange::Modified);
        for identity in [
            SourceIdentity { inode: 10, ..known.identity },
            SourceIdentity { device: 43, ..known.identity },
            SourceIdentity { birth: Some(FileTime { seconds: 101, nanoseconds: 2 }), ..known.identity },
            SourceIdentity { birth: None, ..known.identity },
        ] {
            changed = SourceFingerprint { identity, ..known };
            assert_eq!(known.classify(Some(&changed)), ReferenceChange::Replaced);
        }
    }

    #[test]
    fn unavailable_reference_is_not_a_candidate_but_preserves_membership_and_cursor() {
        let (mut library, ids) = playlist_fixture(2);
        let reference = ids[0];
        library.items[0].storage = MediaStorage::ExternalReference { fingerprint: fingerprint() };
        let list = library.create_playlist(playlist_edit("Reference", ids.clone())).expect("playlist");
        library.placement.default.playlist = Some(list);
        library.placement.default.item = Some(reference);
        assert_eq!(library.playlist_eligible(list, true), vec![ids[1]]);
        for availability in [Availability::Unknown, Availability::Unavailable] {
            library.items[0].availability = availability;
            assert_eq!(library.playlist_eligible(list, true), vec![ids[1]]);
            assert!(!library.normalize_playlists());
            assert_eq!(library.playlist(list).unwrap().items, ids);
            assert_eq!(library.placement.default.item, Some(reference));
        }
        library.items[0].availability = Availability::Available;
        assert_eq!(library.playlist_eligible(list, true), ids);
        library.items[0].kind = ItemKind::Web;
        assert!(!library.items[0].is_playable(), "unsupported external kind");
        library.items[0].kind = ItemKind::Video;
        library.items[0].playable = false;
        assert!(!library.items[0].is_playable(), "intrinsic decode failure");
    }

    #[test]
    fn item_round_trips() {
        let item = Item {
            id: Uuid::nil(),
            kind: ItemKind::Video,
            path: "/tmp/a.mp4".into(),
            storage: MediaStorage::Managed,
            media_revision: None,
            availability: Availability::Unknown,
            title: "A".into(),
            added_at: jiff::Timestamp::UNIX_EPOCH,
            folder: None,
            mode: FillMode::Fill,
            modes: BTreeMap::from([(FillMode::Custom, Geometry { x: 0.1, y: 0.2, zoom: 1.5 })]),
            volume: 0.5,
            speed: 2.0,
            muted: false,
            still_time: 4.0,
            optimized: true,
            width: 3840,
            height: 2160,
            duration: 12.5,
            fps: 30.0,
            codec: Some("hvc1".into()),
            audio_codec: Some("aac".into()),
            hdr: true,
            playable: true,
            needs_optimize: false,
            optimize_reason: None,
            hotkey: None,
            workshop: None,
            properties: BTreeMap::new(),
        };
        let text = serde_json::to_string(&item).expect("serialize");
        let back: Item = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(item, back);
    }

    #[test]
    fn same_item_at_refuses_detached_copies_and_old_ordinals_after_reordering() {
        let mut library = Library { items: vec![sample_item(), sample_item()], ..Library::default() };
        let saved = library.items[0].clone();
        let same_revision = library.items[0].clone();
        let live = &library.items[0];
        assert!(library.same_item_at(0, live).is_some());
        assert!(library.same_item_at(1, live).is_none());
        assert!(library.same_item_at(0, &same_revision).is_none());
        assert!(library.same_item_at(usize::MAX, live).is_none());
        library.items.swap(0, 1);
        let moved = &library.items[1];
        assert_eq!(moved.id, saved.id);
        assert!(library.same_item_at(1, moved).is_some());
        assert!(library.same_item_at(0, moved).is_none());
        assert!(library.same_item_at(1, &saved).is_none());
        library.items[1].media_revision = Some(Uuid::new_v4());
        assert!(library.same_item_at(1, &saved).is_none());
        assert!(library.same_item_at(1, &library.items[1]).is_some());
    }

    fn sample_item() -> Item {
        return Item {
            id: Uuid::new_v4(),
            kind: ItemKind::Video,
            path: "/tmp/a.mp4".into(),
            storage: MediaStorage::Managed,
            media_revision: None,
            availability: Availability::Unknown,
            title: "A".into(),
            added_at: jiff::Timestamp::UNIX_EPOCH,
            folder: None,
            mode: FillMode::Fill,
            modes: BTreeMap::new(),
            volume: 1.0,
            speed: 1.0,
            muted: true,
            still_time: 0.0,
            optimized: false,
            width: 0,
            height: 0,
            duration: 0.0,
            fps: 0.0,
            codec: None,
            audio_codec: None,
            hdr: false,
            playable: true,
            needs_optimize: false,
            optimize_reason: None,
            hotkey: None,
            workshop: None,
            properties: BTreeMap::new(),
        };
    }

    fn playlist_fixture(count: usize) -> (Library, Vec<ItemId>) {
        let mut library = Library::default();
        let ids: Vec<ItemId> = (1..=count).map(|id| Uuid::from_u128(id as u128)).collect();
        let template = sample_item();
        library.items = ids.iter().map(|id| Item { id: *id, ..template.clone() }).collect();
        (library, ids)
    }

    fn playlist_edit(name: &str, items: Vec<ItemId>) -> PlaylistEdit {
        PlaylistEdit { name: Some(name.to_string()), items: Some(items), ..PlaylistEdit::default() }
    }

    #[test]
    fn playlist_edits_preserve_order_and_reject_stale_or_invalid_requests_atomically() {
        let (mut library, items) = playlist_fixture(4);
        let id = library
            .create_playlist(playlist_edit("  Evening  ", vec![items[2], items[1], items[2], items[0]]))
            .unwrap();
        let playlist = library.playlist(id).unwrap();
        assert_eq!(playlist.name, "Evening");
        assert_eq!(playlist.items, vec![items[2], items[1], items[0]]);
        assert_eq!(playlist.interval_minutes, 30);
        assert!(playlist.auto_rotate && !playlist.shuffle);
        let revision = playlist.revision;

        let old = library.clone();
        let invalid = [
            PlaylistEdit { name: Some(" ".into()), ..PlaylistEdit::default() },
            PlaylistEdit { name: Some("я".repeat(MAX_PLAYLIST_NAME + 1)), ..PlaylistEdit::default() },
            PlaylistEdit {
                name: Some("Should not be saved".into()),
                interval_minutes: Some(0),
                ..PlaylistEdit::default()
            },
            PlaylistEdit { interval_minutes: Some(1441), ..PlaylistEdit::default() },
            PlaylistEdit { items: Some(vec![items[0], Uuid::nil()]), ..PlaylistEdit::default() },
        ];
        for edit in invalid {
            assert!(matches!(library.edit_playlist(id, Some(revision), edit), Err(PlaylistError::Invalid(_))));
            assert_eq!(library, old, "invalid mutation must not affect any field, revision or assignment");
        }
        library
            .edit_playlist(
                id,
                Some(revision),
                PlaylistEdit {
                    name: Some("Night".into()),
                    interval_minutes: Some(5),
                    shuffle: Some(true),
                    auto_rotate: Some(false),
                    items: Some(vec![items[0], items[3], items[0]]),
                    ..PlaylistEdit::default()
                },
            )
            .unwrap();
        let updated = library.playlist(id).unwrap();
        assert_eq!(updated.revision, revision.wrapping_add(1));
        assert_eq!(updated.items, vec![items[0], items[3]]);
        assert!(updated.shuffle && !updated.auto_rotate);
        let old = library.clone();
        assert_eq!(
            library.edit_playlist(id, Some(revision), playlist_edit("Stale", vec![])),
            Err(PlaylistError::Conflict)
        );
        assert_eq!(library.delete_playlist(id, Some(revision)), Err(PlaylistError::Conflict));
        library.edit_playlist(id, Some(revision.wrapping_add(1)), PlaylistEdit::default()).unwrap();
        assert_eq!(library, old, "no-op edits do not increment the revision");
    }

    #[test]
    fn playlist_cursor_and_eligibility_follow_membership_not_library_order_or_privacy() {
        let (mut library, items) = playlist_fixture(4);
        let folder = library.create_folder("Private".into());
        library.folders[0].locked = true;
        library.items[2].folder = Some(folder);
        library.items[1].playable = false;
        let id = library.create_playlist(playlist_edit("Mixed", vec![items[3], items[2], items[1], items[0]])).unwrap();
        let revision = library.playlist(id).unwrap().revision;
        let geometry = Geometry { x: 0.1, y: 0.2, zoom: 1.2 };
        library.placement.default =
            Assignment { item: Some(items[2]), playlist: Some(id), geometry_override: Some(geometry) };
        library
            .placement
            .spaces
            .insert("s".into(), Assignment { item: Some(items[3]), playlist: Some(id), ..Assignment::default() });
        assert!(library.playlist_private(id));
        assert_eq!(library.playlist_eligible(id, false), vec![items[3], items[0]]);
        assert_eq!(library.playlist_eligible(id, true), vec![items[3], items[2], items[0]]);
        assert!(!library.normalize_playlists());
        assert_eq!(library.placement.default.item, Some(items[2]), "a privacy lock must not erase the raw cursor");
        library
            .edit_playlist(
                id,
                Some(revision),
                PlaylistEdit { items: Some(vec![items[3], items[0]]), ..PlaylistEdit::default() },
            )
            .unwrap();
        assert_eq!(library.placement.default.item, None);
        assert_eq!(library.placement.default.playlist, Some(id));
        assert_eq!(library.placement.default.geometry_override, Some(geometry));
        assert!(!library.playlist_private(id));
        assert_eq!(library.placement.spaces["s"].item, Some(items[3]));

        library.items.retain(|item| item.id != items[3]);
        assert!(library.forget_playlist_items(&[items[3]]));
        assert_eq!(library.playlist(id).unwrap().items, vec![items[0]]);
        assert_eq!(library.playlist(id).unwrap().revision, revision + 2);
        assert_eq!(library.placement.spaces["s"].item, None);
        library.placement.default.item = Some(items[0]);
        library.delete_playlist(id, Some(revision + 2)).unwrap();
        assert_eq!(library.placement.default.playlist, None);
        assert_eq!(
            library.placement.default.item,
            Some(items[0]),
            "deleting a list does not remove its current wallpaper"
        );
        assert_eq!(library.placement.default.geometry_override, Some(geometry));
        assert_eq!(library.items.len(), 3);
    }

    #[test]
    fn repairs_stale_playlist_memberships_without_touching_legacy_assignments() {
        let (mut library, items) = playlist_fixture(3);
        let id = Uuid::from_u128(111);
        let missing = Uuid::from_u128(222);
        let corrupt = Playlist {
            id,
            name: " ".into(),
            items: vec![items[1], missing, items[1], items[0]],
            interval_minutes: 0,
            shuffle: false,
            auto_rotate: true,
            revision: u64::MAX,
            ..Playlist::default()
        };
        library.playlists = vec![
            corrupt.clone(),
            corrupt,
            Playlist {
                id: Uuid::nil(),
                name: "invalid".into(),
                items: vec![],
                interval_minutes: 2000,
                shuffle: false,
                auto_rotate: true,
                revision: 0,
                ..Playlist::default()
            },
        ];
        library.placement.default = Assignment { item: Some(items[2]), ..Assignment::default() };
        library.placement.spaces.insert(
            "missing-list".into(),
            Assignment { item: Some(items[0]), playlist: Some(missing), ..Assignment::default() },
        );
        library.placement.spaces.insert(
            "stale-cursor".into(),
            Assignment { item: Some(items[2]), playlist: Some(id), ..Assignment::default() },
        );
        library.items[1].playable = false;
        library.placement.spaces.insert(
            "unplayable-cursor".into(),
            Assignment { item: Some(items[1]), playlist: Some(id), ..Assignment::default() },
        );

        assert!(library.normalize_playlists());
        assert_eq!(library.playlists.len(), 1);
        let fixed = library.playlist(id).unwrap();
        assert_eq!(fixed.name, "Playlist");
        assert_eq!(fixed.items, vec![items[1], items[0]]);
        assert_eq!(fixed.revision, 0, "wrapped revisions still invalidate the previous edit token");
        assert_eq!(fixed.interval_minutes, 1);
        assert_eq!(library.placement.default.item, Some(items[2]));
        assert_eq!(library.placement.spaces["missing-list"].playlist, None);
        assert_eq!(library.placement.spaces["missing-list"].item, Some(items[0]));
        assert_eq!(library.placement.spaces["stale-cursor"].playlist, Some(id));
        assert_eq!(library.placement.spaces["stale-cursor"].item, None);
        assert_eq!(library.placement.spaces["unplayable-cursor"].item, None);
        assert!(!library.normalize_playlists(), "repair is idempotent");
    }

    #[test]
    fn playlist_limits_and_revision_stress_match_the_ordered_reference_model() {
        let (mut library, items) = playlist_fixture(MAX_PLAYLIST_ITEMS + 1);
        assert!(matches!(
            library.create_playlist(playlist_edit("Too large", items.clone())),
            Err(PlaylistError::Invalid(_))
        ));
        let capped = items[..MAX_PLAYLIST_ITEMS].to_vec();
        let full = library.create_playlist(playlist_edit("Full", capped.clone())).unwrap();
        let other = library.create_playlist(playlist_edit("Another", capped.clone())).unwrap();
        assert_eq!(library.playlist(full).unwrap().items.len(), MAX_PLAYLIST_ITEMS);
        assert!(matches!(
            library.create_playlist(playlist_edit("Aggregate overflow", vec![items[0]])),
            Err(PlaylistError::Invalid(_))
        ));
        library.delete_playlist(other, None).unwrap();

        // Larger ordered membership requests are deduplicated stably, stale
        // editors never overwrite a later revision, and invalid input is atomic.
        for turn in 0..1_000 {
            let begin = turn % 500;
            let order: Vec<_> = (0..100).map(|i| items[(begin + i * 19) % items.len()]).collect();
            let requested: Vec<_> = order.iter().flat_map(|id| [*id, *id]).collect();
            let revision = library.playlist(full).unwrap().revision;
            library
                .edit_playlist(full, Some(revision), PlaylistEdit { items: Some(requested), ..PlaylistEdit::default() })
                .unwrap();
            let current = library.playlist(full).unwrap();
            assert_eq!(current.items, order);
            assert_eq!(current.revision, revision.wrapping_add(1));
            assert_eq!(
                library.edit_playlist(full, Some(revision), PlaylistEdit::default()),
                Err(PlaylistError::Conflict)
            );
        }

        for n in 1..MAX_PLAYLISTS {
            library.create_playlist(playlist_edit(&format!("List {n}"), vec![])).unwrap();
        }
        assert_eq!(library.playlists.len(), MAX_PLAYLISTS);
        assert!(matches!(library.create_playlist(playlist_edit("One more", vec![])), Err(PlaylistError::Invalid(_))));
    }

    fn slot(id: u128, start_minute: u16, item: ItemId) -> DailySlot {
        DailySlot { id: Uuid::from_u128(id), start_minute, item }
    }

    #[test]
    fn legacy_playlist_defaults_and_new_settings_flags_are_independent() {
        let id = Uuid::from_u128(17);
        let old: Playlist = serde_json::from_value(serde_json::json!({
            "id": id, "name": "Old", "items": [], "interval_minutes": 5, "shuffle": true,
            "auto_rotate": false, "revision": 7,
        }))
        .unwrap();
        assert_eq!(old.schedule, PlaylistSchedule::Timer);
        assert!(old.shuffle && !old.auto_rotate);
        assert!(!old.wait_video_end && !old.change_while_paused && !old.start_first);
        assert!(old.transition.is_none() && old.hotkey.is_none());
        assert_eq!(old.revision, 7);

        let mut settings: Settings = serde_json::from_value(serde_json::json!({
            "appearance": {"theme": "Ocean", "wallpaper_tint": "theme"},
            "rotate_minutes": 13, "pause_when_focused": true, "muted": false,
        }))
        .unwrap();
        assert!(settings.appearance.tint_window && settings.pause_when_low_power);
        assert!(!settings.workshop_show_mature_results);
        apply_patch(
            &mut settings,
            &serde_json::json!({
                "appearance": {"tint_window": false},
                "pause_when_low_power": false, "workshop_show_mature_results": true,
            }),
        )
        .unwrap();
        let saved = serde_json::to_value(&settings).unwrap();
        assert_eq!(saved["appearance"]["tint_window"], false);
        assert_eq!(saved["pause_when_low_power"], false);
        assert_eq!(saved["workshop_show_mature_results"], true);
        let reloaded: Settings = serde_json::from_value(saved).unwrap();
        assert_eq!(reloaded, settings);
        assert_eq!(settings.appearance.wallpaper_tint, WallpaperTint::Theme);
        assert_eq!(settings.appearance.theme, "Ocean");
        assert_eq!(settings.rotate_minutes, 13);
        assert!(settings.pause_when_focused && !settings.muted);
        let before = settings.clone();
        assert!(
            apply_patch(
                &mut settings,
                &serde_json::json!({
                    "appearance": {"tint_window": "invalid"}, "pause_when_low_power": true,
                })
            )
            .is_err()
        );
        assert_eq!(settings, before);
    }

    #[test]
    fn daily_schedule_validation_is_atomic_and_uses_proposed_membership() {
        let (mut library, items) = playlist_fixture(4);
        let a = items[0];
        let b = items[1];
        let c = items[2];
        let id = library
            .create_playlist(PlaylistEdit {
                schedule: Some(PlaylistSchedule::Daily { slots: vec![slot(1, 0, a), slot(2, 720, a)] }),
                ..playlist_edit("Schedule", vec![a, b])
            })
            .unwrap();
        let original = library.clone();
        let invalid = [
            vec![slot(1, 1, a)],
            vec![slot(1, 0, a), slot(2, 0, b)],
            vec![slot(1, 0, a), slot(2, 800, b), slot(3, 500, a)],
            vec![slot(1, 0, a), slot(2, 1440, b)],
            vec![slot(0, 0, a)],
            vec![slot(1, 0, a), slot(1, 100, b)],
            vec![slot(1, 0, c)],
        ];
        for slots in invalid {
            assert!(matches!(
                library.edit_playlist(
                    id,
                    Some(0),
                    PlaylistEdit {
                        name: Some("Must stay unchanged".into()),
                        schedule: Some(PlaylistSchedule::Daily { slots }),
                        ..PlaylistEdit::default()
                    }
                ),
                Err(PlaylistError::Invalid(_))
            ));
            assert_eq!(library, original);
        }
        let invalid_week = PlaylistSchedule::Weekly { days: [Some(c); 7] };
        assert!(matches!(
            library.edit_playlist(
                id,
                Some(0),
                PlaylistEdit { schedule: Some(invalid_week), ..PlaylistEdit::default() }
            ),
            Err(PlaylistError::Invalid(_))
        ));
        assert_eq!(library, original);

        // A schedule may include a wallpaper added in the same revision, but
        // may not keep an explicitly scheduled wallpaper removed in that edit.
        assert!(matches!(
            library.edit_playlist(
                id,
                Some(0),
                PlaylistEdit {
                    items: Some(vec![c]),
                    schedule: Some(PlaylistSchedule::Daily { slots: vec![slot(1, 0, a)] }),
                    ..PlaylistEdit::default()
                }
            ),
            Err(PlaylistError::Invalid(_))
        ));
        assert_eq!(library, original);
        library
            .edit_playlist(
                id,
                Some(0),
                PlaylistEdit {
                    items: Some(vec![c]),
                    schedule: Some(PlaylistSchedule::Daily { slots: vec![slot(3, 0, c)] }),
                    ..PlaylistEdit::default()
                },
            )
            .unwrap();
        let list = library.playlist(id).unwrap();
        assert_eq!(list.revision, 1);
        assert_eq!(list.schedule, PlaylistSchedule::Daily { slots: vec![slot(3, 0, c)] });
        let saved = serde_json::to_value(list).unwrap();
        assert_eq!(saved["schedule"]["kind"], "daily");
        assert_eq!(saved["schedule"]["slots"][0]["start-minute"], 0);
        assert_eq!(serde_json::from_value::<Playlist>(saved).unwrap(), *list);
        let alias: DailySlot = serde_json::from_value(serde_json::json!({
            "id": Uuid::from_u128(4), "start_minute": 12, "item": c
        }))
        .unwrap();
        assert_eq!(alias.start_minute, 12);
    }

    #[test]
    fn calendar_member_removal_preserves_other_segment_ids_and_weekdays() {
        let (mut library, items) = playlist_fixture(4);
        let [a, b, c] = [items[0], items[1], items[2]];
        let daily = library
            .create_playlist(PlaylistEdit {
                schedule: Some(PlaylistSchedule::Daily {
                    slots: vec![slot(41, 0, a), slot(42, 600, b), slot(43, 800, c), slot(44, 1200, a)],
                }),
                ..playlist_edit("Daily", vec![a, b, c])
            })
            .unwrap();
        let weekly = library
            .create_playlist(PlaylistEdit {
                schedule: Some(PlaylistSchedule::Weekly {
                    days: [Some(a), Some(b), Some(a), None, Some(c), None, Some(b)],
                }),
                ..playlist_edit("Weekly", vec![a, b, c])
            })
            .unwrap();
        // Removing the middle segment through a membership edit extends the first.
        library
            .edit_playlist(daily, Some(0), PlaylistEdit { items: Some(vec![a, c]), ..PlaylistEdit::default() })
            .unwrap();
        let schedule = &library.playlist(daily).unwrap().schedule;
        assert_eq!(
            *schedule,
            PlaylistSchedule::Daily { slots: vec![slot(41, 0, a), slot(43, 800, c), slot(44, 1200, a)] }
        );
        assert_eq!(schedule.calendar_slot(0, 799).unwrap().item, Some(a));
        assert_eq!(schedule.calendar_slot(0, 800).unwrap().item, Some(c));

        // Deleting the underlying wallpaper removes every repeated slot/day.
        library.items.retain(|entry| entry.id != a);
        assert!(library.forget_playlist_items(&[a]));
        let list = library.playlist(daily).unwrap();
        assert_eq!(list.revision, 2);
        assert_eq!(list.schedule, PlaylistSchedule::Daily { slots: vec![slot(43, 0, c)] });
        let list = library.playlist(weekly).unwrap();
        assert_eq!(list.revision, 1);
        assert_eq!(
            list.schedule,
            PlaylistSchedule::Weekly { days: [None, Some(b), None, None, Some(c), None, Some(b)] }
        );
        assert_eq!(list.schedule.calendar_slot(0, 100).unwrap().item, None);
        assert_eq!(list.schedule.calendar_slot(1, 100).unwrap().item, Some(b));
        library.items.retain(|entry| entry.id != c);
        assert!(library.forget_playlist_items(&[c]));
        let list = library.playlist(daily).unwrap();
        assert_eq!(list.schedule, PlaylistSchedule::Daily { slots: vec![] });
        assert!(list.schedule.calendar_slot(0, 0).is_none());
        assert_eq!(library.playlist(weekly).unwrap().schedule.calendar_slot(4, 0).unwrap().item, None);
        assert!(!library.normalize_playlists());
    }

    #[test]
    fn added_wallpapers_join_a_schedule_that_nobody_has_changed() {
        let (mut library, items) = playlist_fixture(4);
        let [a, b, c, d] = [items[0], items[1], items[2], items[3]];
        let add = |library: &mut Library, id, items: &[ItemId]| {
            let edit = PlaylistEdit { items: Some(items.to_vec()), ..PlaylistEdit::default() };
            library.edit_playlist(id, None, edit).unwrap();
            library.playlist(id).unwrap().schedule.clone()
        };
        let parts = |schedule: &PlaylistSchedule| match schedule {
            PlaylistSchedule::Daily { slots } => slots.iter().map(|slot| (slot.start_minute, slot.item)).collect(),
            _ => Vec::new(),
        };
        let empty = PlaylistEdit {
            schedule: Some(PlaylistSchedule::Daily { slots: Vec::new() }),
            ..playlist_edit("Daily", Vec::new())
        };
        let daily = library.create_playlist(empty).unwrap();
        assert_eq!(parts(&add(&mut library, daily, &[a])), [(0, a)]);
        assert_eq!(parts(&add(&mut library, daily, &[a, b])), [(0, a), (720, b)]);
        let schedule = add(&mut library, daily, &[a, b, c]);
        assert_eq!(parts(&schedule), [(0, a), (480, b), (960, c)]);

        // One border is moved: from now on only the user changes the day.
        let PlaylistSchedule::Daily { mut slots } = schedule else { panic!("the kind of the schedule changed") };
        slots[1].start_minute = 490;
        let moved = PlaylistEdit { schedule: Some(PlaylistSchedule::Daily { slots }), ..PlaylistEdit::default() };
        library.edit_playlist(daily, None, moved).unwrap();
        assert_eq!(parts(&add(&mut library, daily, &[a, b, c, d])), [(0, a), (490, b), (960, c)]);
        // Without any part there is nothing to keep.
        let none = PlaylistEdit {
            items: Some(vec![a]),
            schedule: Some(PlaylistSchedule::Daily { slots: Vec::new() }),
            ..PlaylistEdit::default()
        };
        library.edit_playlist(daily, None, none).unwrap();
        assert_eq!(parts(&add(&mut library, daily, &[a, b])), [(0, a), (720, b)]);

        let empty = PlaylistEdit {
            schedule: Some(PlaylistSchedule::Weekly { days: [None; 7] }),
            ..playlist_edit("Weekly", Vec::new())
        };
        let weekly = library.create_playlist(empty).unwrap();
        let week = |items: &[ItemId]| PlaylistSchedule::Weekly { days: repeat_weekly_days(items) };
        assert_eq!(add(&mut library, weekly, &[a]), week(&[a]));
        assert_eq!(add(&mut library, weekly, &[a, b]), week(&[a, b]));
        assert_eq!(
            add(&mut library, weekly, &[b]),
            PlaylistSchedule::Weekly { days: [None, Some(b), None, Some(b), None, Some(b), None] }
        );
        assert_eq!(
            add(&mut library, weekly, &[b, c]),
            PlaylistSchedule::Weekly { days: [None, Some(b), None, Some(b), None, Some(b), None] }
        );
    }

    fn schedule_random() -> impl FnMut(u16) -> u16 {
        let seed = std::env::var("LIVEWALL_QA_SEED").map_or(0x3714_026a_u32, |s| s.parse().unwrap());
        println!("reproduce with LIVEWALL_QA_SEED={seed}");
        assert_ne!(seed, 0);
        let mut state = seed;
        move |bound: u16| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            u16::try_from(state % u32::from(bound)).unwrap()
        }
    }

    #[test]
    fn adding_members_only_redivides_empty_or_untouched_schedules() {
        let mut random = schedule_random();
        for run in 0..96 {
            let count = if run == 0 { 1439 } else { 2 + usize::from(random(48)) };
            let add = if run == 0 { 1 } else { 1 + usize::from(random(9)) };
            let after: Vec<_> = (1..=count + add).map(|id| Uuid::from_u128(id as u128)).collect();
            let before = &after[..count];
            let mut original = equal_daily_slots(before).unwrap();
            let kind = run % 3;
            if kind == 1 {
                original.clear();
            } else if kind == 2 {
                let at = usize::from(random(u16::try_from(count - 1).unwrap())) + 1;
                original[at].start_minute -= 1;
            }
            let saved = PlaylistSchedule::Daily { slots: original };
            let changed = saved.divided_again(before, &after);
            if kind == 2 {
                assert!(changed.is_none(), "custom day, run {run}");
            } else {
                let Some(PlaylistSchedule::Daily { slots }) = changed else { panic!("no day, run {run}") };
                assert_eq!(slots.len(), after.len());
                assert_eq!(slots.iter().map(|slot| slot.id).collect::<HashSet<_>>().len(), slots.len());
                assert_eq!(slots[0].start_minute, 0);
                assert!(slots.windows(2).all(|pair| pair[0].start_minute < pair[1].start_minute));
                let schedule = PlaylistSchedule::Daily { slots };
                for minute in 0..1440 {
                    let owner = ((usize::from(minute) + 1) * after.len() - 1) / 1440;
                    assert_eq!(schedule.calendar_slot(0, minute).unwrap().item, Some(after[owner]), "run {run}");
                }
            }

            let mut days = std::array::from_fn(|day| Some(before[day % count]));
            if kind == 1 {
                days = [None; 7];
            } else if kind == 2 {
                days[usize::from(random(7))] = None;
            }
            let expected = (kind != 2)
                .then(|| PlaylistSchedule::Weekly { days: std::array::from_fn(|day| Some(after[day % after.len()])) });
            assert_eq!(PlaylistSchedule::Weekly { days }.divided_again(before, &after), expected, "week, run {run}");
        }
    }

    #[test]
    fn dragged_borders_match_the_nearest_legal_five_minute_mark() {
        let mut random = schedule_random();
        let mut samples = vec![(0, 900, 0), (0, 900, 1200), (1435, 1440, 1440), (3, 8, 4), (0, 1440, 1439)];
        for _ in 0..2048 {
            let previous = random(1439);
            let next = previous + 2 + random(1439 - previous);
            samples.push((previous, next, random(1441)));
        }
        for (previous, next, wanted) in samples {
            let expected = (previous + 1..next).filter(|m| m % 5 == 0).min_by_key(|m| (m.abs_diff(wanted), *m));
            assert_eq!(dragged_daily_minute(previous, next, wanted), expected, "{previous}..{next}, wanted {wanted}");
        }
    }

    #[test]
    fn playlist_options_are_retained_by_mode_switches_and_explicit_clear_is_unambiguous() {
        let (mut library, items) = playlist_fixture(2);
        let id = library
            .create_playlist(PlaylistEdit {
                wait_video_end: Some(true),
                change_while_paused: Some(true),
                start_first: Some(true),
                transition: Some(Transition {
                    kind: Some(proto::TransitionKind::Random),
                    duration: Some(-20.0),
                    ..Transition::default()
                }),
                hotkey: Some(KeyCombo::new("F18", vec![proto::Modifier::Control, proto::Modifier::Control])),
                ..playlist_edit("Options", items.clone())
            })
            .unwrap();
        let original = library.clone();
        let list = library.playlist(id).unwrap();
        assert_eq!(list.transition.as_ref().unwrap().duration.map(f64::to_bits), Some(0.0f64.to_bits()));
        assert_eq!(list.hotkey, Some(KeyCombo::new("f18", vec![proto::Modifier::Control])));
        for edit in [
            PlaylistEdit { clear_transition: true, transition: Some(Transition::default()), ..PlaylistEdit::default() },
            PlaylistEdit { clear_hotkey: true, hotkey: list.hotkey.clone(), ..PlaylistEdit::default() },
            PlaylistEdit { hotkey: Some(KeyCombo::new("a", vec![])), ..PlaylistEdit::default() },
        ] {
            assert!(matches!(library.edit_playlist(id, Some(0), edit), Err(PlaylistError::Invalid(_))));
            assert_eq!(library, original);
        }
        library
            .edit_playlist(
                id,
                Some(0),
                PlaylistEdit { schedule: Some(PlaylistSchedule::Manual), ..PlaylistEdit::default() },
            )
            .unwrap();
        let list = library.playlist(id).unwrap();
        assert_eq!(list.schedule, PlaylistSchedule::Manual);
        assert!(list.wait_video_end && list.change_while_paused && list.start_first);
        assert_eq!(list.transition, original.playlist(id).unwrap().transition);
        assert_eq!(list.hotkey, original.playlist(id).unwrap().hotkey);
        library
            .edit_playlist(
                id,
                Some(1),
                PlaylistEdit { clear_transition: true, clear_hotkey: true, ..PlaylistEdit::default() },
            )
            .unwrap();
        let list = library.playlist(id).unwrap();
        assert!(list.transition.is_none() && list.hotkey.is_none());
        assert_eq!(list.revision, 2);
        assert!(list.wait_video_end && list.change_while_paused && list.start_first);
    }

    #[test]
    fn repairs_corrupt_calendar_data_and_keeps_stable_remaining_slots() {
        let (mut library, items) = playlist_fixture(3);
        let id = library.create_playlist(playlist_edit("Damaged", items.clone())).unwrap();
        let list = library.playlist_mut(id).unwrap();
        list.schedule = PlaylistSchedule::Daily {
            slots: vec![
                slot(44, 800, items[1]),
                slot(45, 600, items[0]),
                slot(46, 600, items[2]),
                slot(44, 900, items[1]),
                slot(0, 100, items[2]),
                slot(47, 1440, items[2]),
                slot(48, 10, Uuid::nil()),
            ],
        };
        list.hotkey = Some(KeyCombo::new("a", vec![]));
        list.transition = Some(Transition { duration: Some(5000.0), ..Transition::default() });
        assert!(library.normalize_playlists());
        let list = library.playlist(id).unwrap();
        assert_eq!(
            list.schedule,
            PlaylistSchedule::Daily { slots: vec![slot(45, 0, items[0]), slot(44, 800, items[1])] }
        );
        assert!(list.hotkey.is_none());
        assert_eq!(list.transition.as_ref().unwrap().duration.map(f64::to_bits), Some(3600.0f64.to_bits()));
        assert_eq!(list.revision, 1);
        assert!(!library.normalize_playlists());
    }

    #[test]
    fn equal_split_and_aggregate_calendar_capacity_remain_bounded() {
        let (mut library, items) = playlist_fixture(1);
        let id = items[0];
        assert!(equal_daily_slots(&[]).unwrap().is_empty());
        let thirds = equal_daily_slots(&[id; 3]).unwrap();
        assert_eq!(thirds.iter().map(|slot| slot.start_minute).collect::<Vec<_>>(), vec![0, 480, 960]);
        assert_eq!(thirds.iter().map(|slot| slot.id).collect::<HashSet<_>>().len(), 3);
        assert_eq!(repeat_weekly_days(&[id]), [Some(id); 7]);
        assert_eq!(repeat_weekly_days(&[]), [None; 7]);
        let every = equal_daily_slots(&vec![id; MAX_DAILY_SLOTS]).unwrap();
        assert_eq!(every.last().unwrap().start_minute, 1439);
        let schedule = PlaylistSchedule::Daily { slots: every };
        for minute in 0..1440 {
            let slot = schedule.calendar_slot(6, minute).unwrap();
            assert!(matches!(slot.key, CalendarKey::Daily { start_minute, .. } if start_minute == minute));
            assert_eq!(slot.item, Some(id));
        }
        assert!(equal_daily_slots(&vec![id; MAX_DAILY_SLOTS + 1]).is_err());

        let mut remaining = MAX_DAILY_SLOTS_TOTAL;
        while remaining != 0 {
            let count = remaining.min(MAX_DAILY_SLOTS);
            library
                .create_playlist(PlaylistEdit {
                    schedule: Some(PlaylistSchedule::Daily { slots: equal_daily_slots(&vec![id; count]).unwrap() }),
                    ..playlist_edit("Full", items.clone())
                })
                .unwrap();
            remaining -= count;
        }
        assert!(matches!(
            library.create_playlist(PlaylistEdit {
                schedule: Some(PlaylistSchedule::Daily { slots: equal_daily_slots(&[id]).unwrap() }),
                ..playlist_edit("Too large", items)
            }),
            Err(PlaylistError::Invalid(_))
        ));
        assert_eq!(
            library.playlists.iter().map(|list| list.schedule.daily_slot_count()).sum::<usize>(),
            MAX_DAILY_SLOTS_TOTAL
        );
        assert!(!library.normalize_playlists());
    }

    #[test]
    fn calendar_uses_current_civil_time_across_spring_gap_fall_fold_and_zone_change() {
        use jiff::tz::TimeZone;
        let zone = TimeZone::get("America/New_York").expect("IANA zone data");
        let utc = TimeZone::UTC;
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let c = Uuid::from_u128(3);
        let d = Uuid::from_u128(4);
        let at = |schedule: &PlaylistSchedule, instant: &str, zone: &TimeZone| {
            let now = instant.parse::<jiff::Timestamp>().unwrap().to_zoned(zone.clone());
            let day = usize::try_from(now.weekday().to_monday_zero_offset()).unwrap();
            let minute = u16::try_from(i16::from(now.hour()) * 60 + i16::from(now.minute())).unwrap();
            schedule.calendar_slot(day, minute)
        };
        let spring =
            PlaylistSchedule::Daily { slots: vec![slot(1, 0, a), slot(2, 120, b), slot(3, 150, c), slot(4, 240, d)] };
        assert_eq!(at(&spring, "2024-03-10T06:59:00Z", &zone).unwrap().item, Some(a));
        // At the forward jump we select the segment covering current 03:00;
        // the 02:00–02:30 segment is never replayed.
        assert_eq!(at(&spring, "2024-03-10T07:00:00Z", &zone).unwrap().item, Some(c));
        assert_eq!(at(&spring, "2024-03-10T08:00:00Z", &zone).unwrap().item, Some(d));
        let fold =
            PlaylistSchedule::Daily { slots: vec![slot(1, 0, a), slot(2, 60, b), slot(3, 90, c), slot(4, 120, d)] };
        let first = at(&fold, "2024-11-03T05:45:00Z", &zone).unwrap();
        assert_eq!(first.item, Some(c));
        assert_eq!(at(&fold, "2024-11-03T06:15:00Z", &zone).unwrap().item, Some(b));
        assert_eq!(at(&fold, "2024-11-03T06:45:00Z", &zone).unwrap(), first);
        let weekly = PlaylistSchedule::Weekly { days: [Some(a), None, None, None, None, None, Some(d)] };
        assert_eq!(at(&weekly, "2024-03-11T01:00:00Z", &utc).unwrap().item, Some(a)); // Monday UTC
        assert_eq!(at(&weekly, "2024-03-11T01:00:00Z", &zone).unwrap().item, Some(d)); // Sunday New York
        assert!(PlaylistSchedule::Manual.calendar_slot(0, 0).is_none());
        assert!(PlaylistSchedule::Timer.calendar_slot(0, 0).is_none());
        assert!(spring.calendar_slot(7, 0).is_none() && spring.calendar_slot(0, 1440).is_none());
    }

    #[test]
    fn folder_delete_moves_items_to_root() {
        let mut library = Library::default();
        let folder = library.create_folder("Trips".into());
        assert!(library.has_folder(folder));
        let mut item = sample_item();
        item.folder = Some(folder);
        let id = item.id;
        library.items.push(item);
        assert_eq!(library.move_items(&[id], Some(folder)), 1);
        assert_eq!(library.items[0].folder, Some(folder));
        assert!(library.rename_folder(folder, "Holidays".into()));
        assert_eq!(library.folders[0].name, "Holidays");
        assert_eq!(library.delete_folder(folder), Some(1));
        assert!(!library.has_folder(folder));
        assert_eq!(library.items.len(), 1);
        assert_eq!(library.items[0].folder, None);
        assert_eq!(library.delete_folder(folder), None);
    }

    #[test]
    fn folder_flags_default_to_false_for_legacy_folders() {
        let folder: Folder =
            serde_json::from_str(r#"{"id":"11111111-1111-1111-1111-111111111111","name":"x"}"#).expect("legacy folder");
        assert!(!folder.locked);
        assert!(!folder.hidden);
    }

    #[test]
    fn placement_history_defaults_from_legacy_placement() {
        let library: Library = serde_json::from_str(r#"{"placement":{"default":{"item":null}}}"#).expect("legacy");
        assert!(library.placement.safe_default.is_none());
        assert!(library.placement.safe.is_empty());
    }

    #[test]
    fn privacy_defaults_and_patch() {
        let settings: Settings = serde_json::from_str("{}").expect("empty object");
        assert_eq!(settings.privacy, Privacy::default());
        assert!(settings.privacy.lock_on_screen_lock);
        assert!(settings.privacy.lock_on_display);
        assert!(!settings.privacy.lock_on_idle);
        assert_eq!(settings.privacy.idle_minutes, 15);
        let mut settings = settings;
        apply_patch(&mut settings, &serde_json::json!({ "privacy": { "lock_on_idle": true, "idle_minutes": 0 } }))
            .expect("patch");
        assert!(settings.privacy.lock_on_idle);
        assert_eq!(settings.privacy.idle_minutes, 1);
        assert!(settings.privacy.lock_on_display);
        apply_patch(&mut settings, &serde_json::json!({ "privacy": { "idle_minutes": null } })).expect("reset");
        assert_eq!(settings.privacy.idle_minutes, 15);
    }

    #[test]
    fn scene_details_are_kept_and_absent_elsewhere() {
        let mut library = Library::default();
        let plain = serde_json::to_string(&sample_item()).expect("serialize");
        assert!(!plain.contains("workshop") && !plain.contains("properties"), "{plain}");
        let mut item = Item { kind: ItemKind::Scene, workshop: Some(3_263_183_365), ..sample_item() };
        item.properties.insert("speed".into(), serde_json::json!(2));
        let text = serde_json::to_string(&item).expect("serialize");
        assert!(text.contains(r#""kind":"scene""#), "{text}");
        assert_eq!(serde_json::from_str::<Item>(&text).expect("deserialize"), item);
        let id = item.id;
        library.items.push(item);
        assert_eq!(library.visible_workshop_item(3_263_183_365, false), Some(id));
        assert_eq!(library.visible_workshop_item(1, true), None);
        let folder = library.create_folder("Private".into());
        library.set_folder_flags(folder, Some(true), None);
        library.items[0].folder = Some(folder);
        assert_eq!(library.visible_workshop_item(3_263_183_365, false), None);
        assert_eq!(library.visible_workshop_item(3_263_183_365, true), Some(id));
    }

    #[test]
    fn scene_settings_have_safe_defaults() {
        let mut settings: Settings = serde_json::from_str("{}").expect("older settings");
        assert_eq!(settings.scenes, Scenes { fps_limit: 30, listen: true, engine_folder: None, steam_account: None });
        apply_patch(&mut settings, &serde_json::json!({ "scenes": { "fps_limit": 5, "engine_folder": "/we" } }))
            .expect("patch");
        assert_eq!((settings.scenes.fps_limit, settings.scenes.engine_folder.as_deref()), (15, Some("/we")));
        apply_patch(&mut settings, &serde_json::json!({ "scenes": { "engine_folder": null } })).expect("patch");
        assert_eq!(settings.scenes.engine_folder, None);
    }

    #[test]
    fn wallpaper_titles_are_labels_not_paths() {
        assert!(valid_wallpaper_title("AC/DC \\ favourites"));
        assert!(valid_wallpaper_title(&"🎞".repeat(512)));
        assert!(!valid_wallpaper_title(&"x".repeat(513)));
        assert!(!valid_wallpaper_title("a\nb"));
        assert!(!valid_wallpaper_title("   "));
    }

    #[test]
    fn rename_item_reports_missing() {
        let mut library = Library::default();
        assert!(!library.rename_item(Uuid::new_v4(), "x".into()));
        let item = sample_item();
        let id = item.id;
        library.items.push(item);
        assert!(library.rename_item(id, "New".into()));
        assert_eq!(library.items[0].title, "New");
    }

    #[test]
    fn merge_patch_nests_objects_and_deletes_nulls() {
        let mut settings = Settings::default();
        settings.hotkeys.random = Some(proto::KeyCombo::new("r", vec![proto::Modifier::Control]));
        apply_patch(
            &mut settings,
            &serde_json::json!({
                "volume": 0.25,
                "hotkeys": { "random": null },
                "tools": { "install_consent": true },
            }),
        )
        .expect("patch");
        assert!((settings.volume - 0.25).abs() < f32::EPSILON);
        assert!(settings.hotkeys.random.is_none());
        assert!(settings.hotkeys.next.is_some());
        assert!(settings.tools.install_consent);
        assert!(settings.optimize_on_import);
    }

    #[test]
    fn merge_patch_null_resets_fields_to_default() {
        let mut settings = Settings { volume: 0.25, rotate_minutes: 5, ..Settings::default() };
        apply_patch(&mut settings, &serde_json::json!({ "volume": null, "rotate_minutes": null })).expect("patch");
        assert!((settings.volume - 1.0).abs() < f32::EPSILON);
        assert_eq!(settings.rotate_minutes, 30);
    }

    #[test]
    fn merge_patch_rejects_invalid_and_keeps_settings() {
        let mut settings = Settings::default();
        let before = settings.clone();
        assert!(apply_patch(&mut settings, &serde_json::json!({ "volume": "loud" })).is_err());
        assert_eq!(settings, before);
        assert!(apply_patch(&mut settings, &serde_json::json!("not an object")).is_err());
        assert_eq!(settings, before);
    }

    #[test]
    fn dock_icon_is_on_by_default_and_patchable() {
        assert!(Settings::default().dock_icon);
        let older: Settings = serde_json::from_str(r#"{"open_library_at_launch":false}"#).expect("older settings");
        assert!(older.dock_icon, "settings saved before the option keep the Dock icon");
        let mut settings = older;
        apply_patch(&mut settings, &serde_json::json!({ "dock_icon": false })).expect("patch");
        assert!(!settings.dock_icon);
        assert!(!settings.open_library_at_launch, "unrelated field kept");
    }

    #[test]
    fn styles_normalise_colours_and_reject_bad_input() {
        let style = Style::new("  Night  ", "1a2b3c", "#FFEEDD").expect("style");
        assert_eq!(style, Style { name: "Night".into(), accent: "#1A2B3C".into(), canvas: "#FFEEDD".into() });
        assert!(Style::new("", "#000000", "#000000").is_err());
        assert!(Style::new("x", "#12345", "#000000").is_err());
        assert!(Style::new("x", "#000000", "red").is_err());
        assert_eq!(Style::new(&"n".repeat(80), "#000000", "#000000").expect("long").name.len(), 40);
    }

    #[test]
    fn styles_export_and_import_in_every_shape() {
        let style = Style::new("Dusk", "#112233", "#445566").expect("style");
        assert_eq!(Style::import(&style.export()).expect("own file"), vec![style.clone()]);
        let bundle = r##"{"styles":[{"name":"A","accent":"#000000","canvas":"#FFFFFF"},{"name":"B","accent":"#111111","canvas":"#222222"}]}"##;
        assert_eq!(Style::import(bundle).expect("bundle").len(), 2);
        let list = r##"[{"name":"C","accent":"#333333","canvas":"#444444"}]"##;
        assert_eq!(Style::import(list).expect("list")[0].name, "C");
        assert!(Style::import("not json").is_err());
        assert!(Style::import("[]").is_err());
        assert!(Style::import(r##"{"name":"D","accent":"#nothex","canvas":"#000000"}"##).is_err());
    }

    #[test]
    fn saved_styles_get_free_names_and_removal_falls_back() {
        let mut appearance = Appearance::default();
        let style = |name: &str| Style::new(name, "#000000", "#FFFFFF").expect("style");
        assert_eq!(appearance.add_style(style("Mine"), &["Violet", "Custom"]), "Mine");
        assert_eq!(appearance.add_style(style("mine"), &["Violet", "Custom"]), "mine 2");
        assert_eq!(appearance.add_style(style("Violet"), &["Violet", "Custom"]), "Violet 2");
        assert_eq!(appearance.styles.len(), 3);
        appearance.theme = "Mine".into();
        assert!(appearance.remove_style("Mine", "Violet"));
        assert_eq!(appearance.theme, "Violet");
        assert!(!appearance.remove_style("Mine", "Violet"));
        let settings: Settings = serde_json::from_str(r#"{"appearance":{"theme":"Ocean"}}"#).expect("older settings");
        assert!(settings.appearance.styles.is_empty());
    }

    #[test]
    fn wallpaper_tint_migrates_and_round_trips_without_changing_the_palette() {
        let mut settings: Settings = serde_json::from_str(r#"{"appearance":{"theme":"Ocean"}}"#).expect("old file");
        assert_eq!(settings.appearance.wallpaper_tint, WallpaperTint::Original);
        for (wire, expected) in [
            ("macos-accent", WallpaperTint::MacosAccent),
            ("theme", WallpaperTint::Theme),
            ("original", WallpaperTint::Original),
        ] {
            apply_patch(&mut settings, &serde_json::json!({ "appearance": { "wallpaper_tint": wire } }))
                .expect("patch");
            let saved = serde_json::to_value(&settings).expect("save");
            assert_eq!(saved["appearance"]["wallpaper_tint"], wire);
            settings = serde_json::from_value(saved).expect("restart");
            assert_eq!(settings.appearance.wallpaper_tint, expected);
            assert_eq!(settings.appearance.theme, "Ocean");
        }
        let before = settings.clone();
        assert!(apply_patch(&mut settings, &serde_json::json!({ "appearance": { "wallpaper_tint": "bad" } })).is_err());
        assert_eq!(settings, before);
    }

    #[test]
    fn item_hotkeys_round_trip_and_older_items_have_none() {
        let mut item = sample_item();
        item.hotkey = Some(ItemHotkey {
            combo: KeyCombo::new("1", vec![proto::Modifier::Control, proto::Modifier::Option]),
            scope: HotkeyScope::Both,
        });
        let text = serde_json::to_string(&item).expect("serialize");
        assert!(text.contains("\"scope\":\"both\""), "{text}");
        let back: Item = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back, item);
        let mut plain = sample_item();
        plain.hotkey = None;
        let text = serde_json::to_string(&plain).expect("serialize");
        assert!(!text.contains("hotkey"), "no key is written for wallpapers without a shortcut");
        let legacy: Item = serde_json::from_str(&text).expect("legacy");
        assert!(legacy.hotkey.is_none());
        let scoped: ItemHotkey =
            serde_json::from_str(r#"{"combo":{"key":"2","modifiers":["control"]}}"#).expect("no scope");
        assert_eq!(scoped.scope, HotkeyScope::Desktop);
    }

    #[test]
    fn folder_icons_parse_safely() {
        assert_eq!(Icon::parse("symbol:star.fill"), Some(Icon::Symbol("star.fill")));
        assert_eq!(Icon::parse("image:3F2A-b_c.png"), Some(Icon::Image("3F2A-b_c.png")));
        for bad in [
            "",
            "star.fill",
            "symbol:",
            "symbol:Star",
            "symbol:a b",
            "image:../x.png",
            "image:a/b.png",
            "image:.png",
            "image:x.jpg",
        ] {
            assert_eq!(Icon::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn folder_icons_are_set_and_dropped() {
        let mut library = Library::default();
        let first = library.create_folder("A".into());
        let second = library.create_folder("B".into());
        assert!(library.set_folder_icon(first, Some("image:x.png".into())));
        assert!(library.set_folder_icon(second, Some("image:x.png".into())));
        assert!(!library.set_folder_icon(Uuid::new_v4(), None));
        assert_eq!(library.drop_icon("image:x.png"), 2);
        assert!(library.folders.iter().all(|folder| folder.icon.is_none()));
    }

    #[test]
    fn transition_defaults_to_empty() {
        let settings: Settings = serde_json::from_str("{}").expect("empty object");
        assert_eq!(settings.transition, Transition::default());
    }

    #[test]
    fn merge_patch_merges_and_clears_transition_fields() {
        let mut settings = Settings::default();
        apply_patch(&mut settings, &serde_json::json!({ "transition": { "kind": "wipe", "angle": 90.0 } }))
            .expect("patch");
        assert_eq!(settings.transition.kind, Some(proto::TransitionKind::Wipe));
        assert_eq!(settings.transition.angle, Some(90.0));

        apply_patch(&mut settings, &serde_json::json!({ "transition": { "angle": null } })).expect("patch");
        assert_eq!(settings.transition.kind, Some(proto::TransitionKind::Wipe));
        assert!(settings.transition.angle.is_none());
        assert!((settings.volume - 1.0).abs() < f32::EPSILON, "unrelated field clobbered");
    }

    #[test]
    fn transition_patch_with_bad_values_is_rejected() {
        let mut settings = Settings::default();
        let before = settings.clone();
        assert!(apply_patch(&mut settings, &serde_json::json!({ "transition": { "bezier": [1.0, 2.0] } })).is_err());
        assert_eq!(settings, before);
        assert!(apply_patch(&mut settings, &serde_json::json!({ "transition": { "pos": "nowhere" } })).is_err());
        assert_eq!(settings, before);
    }

    #[test]
    fn normalize_clamps_transition_duration_and_wave() {
        let mut settings = Settings::default();
        settings.transition.duration = Some(-3.0);
        settings.transition.wave = Some([-1.0, 5.0]);
        settings.normalize();
        assert_eq!(settings.transition.duration, Some(0.0));
        assert_eq!(settings.transition.wave, Some([0.0, 5.0]));
    }
}
