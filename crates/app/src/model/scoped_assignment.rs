//! Proposed Phase12 durable logical display scopes. No native setter authority.
//!
//! The App must admit a mutation only from the current verified topology and
//! fresh observation ticket. This module never accepts raw numeric display or
//! Space IDs and never reads the OS. Dormant keys survive topology changes.
//! Direct logical mutations and resolver are admitted by the guarded App.
//! New playlist/shortcut actions remain test-only until their own lifecycle.
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::marker::PhantomData;

use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::model::{Assignment, ItemId, PlaylistId};

/// Durable history capacity is deliberately separate from connected topology
/// limits. At capacity refuse the new binding; never evict a detached user's
/// saved assignment or silently truncate a manifest.
pub const MAX_SAVED_DISPLAYS: usize = 32;
pub const MAX_SAVED_SPACES_PER_DISPLAY: usize = 64;
pub const MAX_SAVED_SPACES_TOTAL: usize = 512;

fn canonical_uuid(raw: &str) -> Option<String> {
    if raw.len() != 36 {
        return None;
    }
    let mut nonzero = false;
    for (index, byte) in raw.bytes().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return None;
            }
        } else {
            if !byte.is_ascii_hexdigit() {
                return None;
            }
            nonzero |= byte != b'0';
        }
    }
    nonzero.then(|| raw.to_ascii_lowercase())
}

macro_rules! canonical_key {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Native observations may report either hex case. No localized
            /// labels, wildcard, missing UUID, alternate syntax or zero key.
            pub fn parse(raw: &str) -> Option<Self> {
                canonical_uuid(raw).map(Self)
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
                let raw = String::deserialize(de)?;
                let key = Self::parse(&raw).ok_or_else(|| D::Error::custom("invalid durable display scope UUID"))?;
                // Persisted keys are exactly canonical. Refuse aliases instead
                // of normalizing a second spelling into a different row.
                if key.0 != raw {
                    return Err(D::Error::custom("noncanonical durable display scope UUID"));
                }
                Ok(key)
            }
        }
    };
}

canonical_key!(DisplayKey);
canonical_key!(VerifiedSpaceKey);

/// Separate from a topology observation ticket and from native `SurfaceKey`.
/// These are durable *logical* assignment keys, not authority to pin a window
/// or set a system desktop picture.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ScopedTarget {
    Display(DisplayKey),
    Space { display: DisplayKey, space: VerifiedSpaceKey },
}

impl ScopedTarget {
    fn display(&self) -> &DisplayKey {
        match self {
            Self::Display(key) | Self::Space { display: key, .. } => key,
        }
    }
}

fn bounded_unique_map<'de, D, K, V, const LIMIT: usize>(de: D) -> Result<BTreeMap<K, V>, D::Error>
where
    D: Deserializer<'de>,
    K: Ord + Deserialize<'de>,
    V: Deserialize<'de>,
{
    struct UniqueMap<K, V, const LIMIT: usize>(PhantomData<(K, V)>);

    impl<'de, K, V, const LIMIT: usize> Visitor<'de> for UniqueMap<K, V, LIMIT>
    where
        K: Ord + Deserialize<'de>,
        V: Deserialize<'de>,
    {
        type Value = BTreeMap<K, V>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "a unique map with at most {LIMIT} entries")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut rows = BTreeMap::new();
            while let Some(key) = map.next_key()? {
                if rows.len() >= LIMIT {
                    return Err(A::Error::custom("durable display scope capacity exceeded"));
                }
                if rows.contains_key(&key) {
                    return Err(A::Error::custom("duplicate durable display scope"));
                }
                rows.insert(key, map.next_value()?);
            }
            Ok(rows)
        }
    }

    de.deserialize_map(UniqueMap::<K, V, LIMIT>(PhantomData))
}

fn deserialize_spaces<'de, D: Deserializer<'de>>(
    de: D,
) -> Result<BTreeMap<VerifiedSpaceKey, ScopedAssignment>, D::Error> {
    bounded_unique_map::<D, _, _, MAX_SAVED_SPACES_PER_DISPLAY>(de)
}

fn deserialize_displays<'de, D: Deserializer<'de>>(de: D) -> Result<BTreeMap<DisplayKey, DisplayPlacement>, D::Error> {
    let displays: BTreeMap<DisplayKey, DisplayPlacement> = bounded_unique_map::<D, _, _, MAX_SAVED_DISPLAYS>(de)?;
    if displays.values().map(|display| display.spaces.len()).sum::<usize>() > MAX_SAVED_SPACES_TOTAL {
        return Err(D::Error::custom("total durable Space scope capacity exceeded"));
    }
    Ok(displays)
}

/// A typed scope can eventually support a toggle-back only for its own
/// exact current static shortcut binding. This is not a native lease or a
/// general restore of a different monitor's wallpaper. Never project it
/// while sealed; the initial C-step keeps new typed shortcut actions off
/// until the real transaction and every invalidation path are wired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShortcutBack {
    pub shown: ItemId,
    pub previous: Option<ItemId>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScopedAssignment {
    assignment: Assignment,
    #[serde(skip_serializing_if = "Option::is_none")]
    safe: Option<ItemId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shortcut_back: Option<ShortcutBack>,
}

impl ScopedAssignment {
    fn has_binding(&self) -> bool {
        // Exactly preserve the v1 semantics: a geometry/history-only row
        // inherits; a bound list does NOT inherit just because its cursor is
        // None, missing, sealed, disabled or all members are unavailable.
        self.assignment.item.is_some() || self.assignment.playlist.is_some()
    }

    fn shortcut_matches(&self, proof: ShortcutBack) -> bool {
        self.assignment.playlist.is_none()
            && self.assignment.item == Some(proof.shown)
            && !proof.shown.is_nil()
            && proof.previous.is_none_or(|id| !id.is_nil() && id != proof.shown)
    }

    fn is_empty(&self) -> bool {
        self.assignment == Assignment::default() && self.safe.is_none() && self.shortcut_back.is_none()
    }

    fn unbind(&mut self) {
        self.assignment.item = None;
        self.assignment.playlist = None;
        self.shortcut_back = None;
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct DisplayPlacement {
    #[serde(skip_serializing_if = "Option::is_none")]
    default: Option<ScopedAssignment>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "deserialize_spaces")]
    spaces: BTreeMap<VerifiedSpaceKey, ScopedAssignment>,
}

impl DisplayPlacement {
    fn entries_mut(&mut self) -> impl Iterator<Item = &mut ScopedAssignment> {
        self.default.iter_mut().chain(self.spaces.values_mut())
    }
}

/// Proposed additive `Placement.display_targets` field. Existing `Placement.default`,
/// `spaces`, `safe_default`/`safe` and the Lock Screen remain separate/unmigrated.
/// Omit this field when empty so a legacy manifest retains its existing schema
/// and semantic signature.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScopedAssignments(
    #[serde(deserialize_with = "deserialize_displays")] BTreeMap<DisplayKey, DisplayPlacement>,
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeError {
    Capacity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingOrigin<'a> {
    Global,
    Display(&'a DisplayKey),
    VerifiedSpace(&'a DisplayKey, &'a VerifiedSpaceKey),
    LegacySpace(&'a str),
}

#[derive(Debug, Clone, Copy)]
pub struct RawBinding<'a> {
    pub origin: BindingOrigin<'a>,
    pub assignment: &'a Assignment,
    pub safe: Option<ItemId>,
}

/// A desktop of a display as the system tells it now. The library keeps wallpapers of desktops under the exact spelling
/// of the system, so that is passed on next to the key.
#[derive(Debug, Clone, Copy)]
pub struct VerifiedTarget<'a> {
    pub display: &'a DisplayKey,
    /// The first desktop of a display has none.
    pub space: Option<&'a VerifiedSpaceKey>,
    /// Empty for the first desktop, missing while the desktop is unknown.
    pub raw_space: Option<&'a str>,
}

impl VerifiedTarget<'_> {
    fn consistent(&self) -> bool {
        match (self.space, self.raw_space) {
            (Some(space), Some(raw)) => VerifiedSpaceKey::parse(raw).as_ref() == Some(space),
            (Some(_), None) => false,
            (None, raw) => raw.is_none_or(str::is_empty),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VerifiedLegacy<'a> {
    raw: &'a str,
    assignment: &'a Assignment,
    safe: Option<ItemId>,
}

/// Build this projection only when the library or topology changes, not per
/// frame. The adapter already refused duplicate current physical/Space
/// identities; here we independently refuse ambiguous historical raw aliases.
/// The original map is never modified, even on refusal.
pub fn exact_legacy<'a>(
    observed: VerifiedTarget<'_>,
    assignments: &'a BTreeMap<String, Assignment>,
    safe: &BTreeMap<String, ItemId>,
) -> Option<VerifiedLegacy<'a>> {
    if !observed.consistent() {
        return None;
    }
    let (raw, assignment) = assignments.get_key_value(observed.raw_space?)?;
    if observed.space.is_some_and(|space| {
        assignments.iter().any(|(key, other)| {
            key != raw
                && (other.item.is_some() || other.playlist.is_some())
                && VerifiedSpaceKey::parse(key).as_ref() == Some(space)
        })
    }) {
        return None;
    }
    Some(VerifiedLegacy { raw, assignment, safe: safe.get(raw).copied() })
}

impl ScopedAssignments {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn entry(&self, target: &ScopedTarget) -> Option<&ScopedAssignment> {
        let display = self.0.get(target.display())?;
        match target {
            ScopedTarget::Display(_) => display.default.as_ref(),
            ScopedTarget::Space { space, .. } => display.spaces.get(space),
        }
    }

    fn entry_mut(&mut self, target: &ScopedTarget) -> Option<&mut ScopedAssignment> {
        let display = self.0.get_mut(target.display())?;
        match target {
            ScopedTarget::Display(_) => display.default.as_mut(),
            ScopedTarget::Space { space, .. } => display.spaces.get_mut(space),
        }
    }

    pub fn assignment(&self, target: &ScopedTarget) -> Option<&Assignment> {
        self.entry(target).map(|row| &row.assignment)
    }

    #[cfg(test)]
    pub fn assignment_mut(&mut self, target: &ScopedTarget) -> Option<&mut Assignment> {
        self.entry_mut(target).map(|row| {
            row.shortcut_back = None;
            &mut row.assignment
        })
    }

    /// The caller already checked a fresh verified topology/ticket; no
    /// allocation on capacity or malformed scope failure.
    fn admit(&self, target: &ScopedTarget) -> Result<(), ScopeError> {
        let display = self.0.get(target.display());
        if display.is_none() && self.0.len() >= MAX_SAVED_DISPLAYS {
            return Err(ScopeError::Capacity);
        }
        if let ScopedTarget::Space { space, .. } = target
            && display.is_none_or(|display| !display.spaces.contains_key(space))
            && (display.is_some_and(|display| display.spaces.len() >= MAX_SAVED_SPACES_PER_DISPLAY)
                || self.0.values().map(|display| display.spaces.len()).sum::<usize>() >= MAX_SAVED_SPACES_TOTAL)
        {
            return Err(ScopeError::Capacity);
        }
        Ok(())
    }

    pub fn set_assignment(&mut self, target: &ScopedTarget, assignment: Assignment) -> Result<(), ScopeError> {
        if assignment == Assignment::default() && self.entry(target).is_none() {
            return Ok(());
        }
        self.admit(target)?;
        let display = self.0.entry(target.display().clone()).or_default();
        let entry = match target {
            ScopedTarget::Display(_) => display.default.get_or_insert_with(ScopedAssignment::default),
            ScopedTarget::Space { space, .. } => display.spaces.entry(space.clone()).or_default(),
        };
        entry.assignment = assignment;
        // An ordinary explicit assignment (even to the same wallpaper)
        // supersedes any older shortcut restore intent.
        entry.shortcut_back = None;
        self.prune_empty();
        Ok(())
    }

    /// Keep a public safe substitute only for the exact effective assignment
    /// origin. Never write another monitor's history; the Library caller
    /// validates the wallpaper still exists and is public before passing it.
    pub fn remember_public(&mut self, target: &ScopedTarget, id: ItemId, public: bool) {
        if public && let Some(entry) = self.entry_mut(target).filter(|entry| entry.has_binding()) {
            entry.safe = Some(id);
        }
    }

    /// Call only after the actual shortcut's candidate selects this exact
    /// wallpaper and clears any playlist. The caller validates item access
    /// and ownership and durably commits the candidate with this proof.
    #[cfg(test)]
    pub fn remember_shortcut(&mut self, target: &ScopedTarget, proof: ShortcutBack) -> bool {
        let Some(row) = self.entry_mut(target).filter(|row| row.shortcut_matches(proof)) else {
            return false;
        };
        row.shortcut_back = Some(proof);
        true
    }

    /// Consume only the same active typed binding+shown item. None means no
    /// proof; Some(previous=None) is a real one-use restore-to-inherit intent.
    /// A delayed wrong-item callback cannot consume a still-valid proof.
    /// The caller validates the previous item and commits the exact changed
    /// assignment and consumed history in one durable candidate.
    #[cfg(test)]
    pub fn take_shortcut_back(&mut self, target: &ScopedTarget, shown: ItemId) -> Option<ShortcutBack> {
        let row = self.entry_mut(target)?;
        let proof = row.shortcut_back?;
        if !row.shortcut_matches(proof) {
            row.shortcut_back = None;
            return None;
        }
        if proof.shown != shown {
            return None;
        }
        row.shortcut_back.take()
    }

    /// Library source/member/playlist normalization may mutate all rows.
    /// Invalidate mismatched history afterwards; no stale item/playlist
    /// cursor can regain authority when a detached display later returns.
    pub fn prune_invalid_shortcuts(&mut self) {
        for row in self.entries_mut() {
            if row.shortcut_back.is_some_and(|proof| !row.shortcut_matches(proof)) {
                row.shortcut_back = None;
            }
        }
        self.prune_empty();
    }

    /// Remove an explicit ordinary binding, retaining safe history/geometry as
    /// in v1. The next resolve inherits. An empty *bound playlist* is distinct
    /// and is only unbound by an explicit action.
    pub fn inherit(&mut self, target: &ScopedTarget) {
        if let Some(entry) = self.entry_mut(target) {
            entry.unbind();
        }
        self.prune_empty();
    }

    /// The same for a display and all its desktops.
    pub fn inherit_all(&mut self, display: &DisplayKey) {
        for entry in self.0.get_mut(display).into_iter().flat_map(DisplayPlacement::entries_mut) {
            entry.unbind();
        }
        self.prune_empty();
    }

    /// An explicitly global "Everywhere (reset overrides)" action uses this
    /// alongside the v1 raw Space map. Plain global Default updates must NOT.
    pub fn clear_bindings(&mut self) {
        for entry in self.entries_mut() {
            entry.unbind();
        }
        self.prune_empty();
    }

    fn entries_mut(&mut self) -> impl Iterator<Item = &mut ScopedAssignment> {
        self.0.values_mut().flat_map(DisplayPlacement::entries_mut)
    }

    /// All durable rows, including detached monitors/Spaces, participate in
    /// library normalization, playlist deletion, member cleanup and journaling.
    /// The scheduler must independently filter by current verified topology.
    pub fn assignments_mut(&mut self) -> impl Iterator<Item = &mut Assignment> {
        self.entries_mut().map(|entry| &mut entry.assignment)
    }

    pub fn assignments(&self) -> impl Iterator<Item = &Assignment> {
        self.0
            .values()
            .flat_map(|display| display.default.iter().chain(display.spaces.values()))
            .map(|entry| &entry.assignment)
    }

    pub fn forget_items(&mut self, removed: &[ItemId]) {
        let removed: HashSet<_> = removed.iter().copied().collect();
        for entry in self.entries_mut() {
            entry.assignment.item = entry.assignment.item.filter(|id| !removed.contains(id));
            entry.safe = entry.safe.filter(|id| !removed.contains(id));
            entry.shortcut_back = entry.shortcut_back.filter(|proof| {
                !removed.contains(&proof.shown) && proof.previous.is_none_or(|id| !removed.contains(&id))
            });
        }
        self.prune_empty();
    }

    pub fn forget_safe(&mut self, removed: &[ItemId]) {
        let removed: HashSet<_> = removed.iter().copied().collect();
        for entry in self.entries_mut() {
            entry.safe = entry.safe.filter(|id| !removed.contains(id));
        }
        self.prune_empty();
    }

    pub fn forget_playlist(&mut self, id: PlaylistId) -> bool {
        let mut changed = false;
        for entry in self.entries_mut() {
            if entry.assignment.playlist == Some(id) {
                entry.assignment.playlist = None;
                entry.shortcut_back = None;
                changed = true;
            }
        }
        self.prune_empty();
        changed
    }

    pub fn prune_empty(&mut self) {
        self.0.retain(|_, display| {
            if display.default.as_ref().is_some_and(ScopedAssignment::is_empty) {
                display.default = None;
            }
            display.spaces.retain(|_, entry| !entry.is_empty());
            display.default.is_some() || !display.spaces.is_empty()
        });
    }

    /// This is raw assignment resolution, not current playback, eligibility,
    /// privacy projection or native authorization.
    pub fn resolve<'a>(
        &'a self,
        verified: Option<VerifiedTarget<'a>>,
        legacy: Option<VerifiedLegacy<'a>>,
        global: &'a Assignment,
        safe_global: Option<ItemId>,
    ) -> RawBinding<'a> {
        if let Some(VerifiedTarget { display, space, raw_space }) = verified.filter(VerifiedTarget::consistent) {
            let saved = self.0.get(display);
            if let Some(space) = space
                && let Some(entry) = saved.and_then(|saved| saved.spaces.get(space)).filter(|entry| entry.has_binding())
            {
                return RawBinding {
                    origin: BindingOrigin::VerifiedSpace(display, space),
                    assignment: &entry.assignment,
                    safe: entry.safe,
                };
            }
            if let Some(legacy) = legacy.filter(|legacy| {
                // Recheck the exact raw observation, never merely its
                // canonical case alias. Only exact_legacy constructs this.
                raw_space == Some(legacy.raw)
                    && (legacy.assignment.item.is_some() || legacy.assignment.playlist.is_some())
            }) {
                return RawBinding {
                    origin: BindingOrigin::LegacySpace(legacy.raw),
                    assignment: legacy.assignment,
                    safe: legacy.safe,
                };
            }
            if let Some(entry) = saved.and_then(|saved| saved.default.as_ref()).filter(|entry| entry.has_binding()) {
                return RawBinding {
                    origin: BindingOrigin::Display(display),
                    assignment: &entry.assignment,
                    safe: entry.safe,
                };
            }
        }
        RawBinding { origin: BindingOrigin::Global, assignment: global, safe: safe_global }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn display(number: u128) -> DisplayKey {
        DisplayKey::parse(&Uuid::from_u128(number).to_string()).unwrap()
    }

    fn space(number: u128) -> VerifiedSpaceKey {
        VerifiedSpaceKey::parse(&Uuid::from_u128(number).to_string()).unwrap()
    }

    fn id(number: u128) -> ItemId {
        Uuid::from_u128(number)
    }

    fn wallpaper(number: u128) -> Assignment {
        Assignment { item: Some(id(number)), ..Assignment::default() }
    }

    fn scope(display: &DisplayKey, space: &VerifiedSpaceKey) -> ScopedTarget {
        ScopedTarget::Space { display: display.clone(), space: space.clone() }
    }

    #[test]
    #[allow(
        clippy::unicode_not_nfc,
        reason = "The non-NFC Kelvin sign is intentional adversarial UUID input; normalization would change the fixture."
    )]
    fn exact_uuid_keys_refuse_fallback_and_persist_only_canonical() {
        for raw in [
            "",
            "*",
            "Main",
            "Internal Display",
            "1",
            "00000000-0000-0000-0000-000000000000",
            "ABCDEF01234543219876ABCDEF012345",
            "{abcdef01-2345-4321-9876-abcdef012345}",
            "abcdef01-2345-4321-9876-abcdef012345 ",
            "abKdef01-2345-4321-9876-abcdef012345",
        ] {
            assert!(DisplayKey::parse(raw).is_none(), "{raw}");
            assert!(VerifiedSpaceKey::parse(raw).is_none(), "{raw}");
        }
        let uppercase = "ABCDEF01-2345-4321-9876-ABCDEF012345";
        let canonical = uppercase.to_ascii_lowercase();
        let key = DisplayKey::parse(uppercase).unwrap();
        assert_eq!(key.as_str(), canonical);
        assert!(serde_json::from_value::<DisplayKey>(serde_json::json!(uppercase)).is_err());
        assert_eq!(serde_json::to_value(&key).unwrap(), serde_json::json!(canonical));
    }

    #[test]
    fn scoped_resolution_preserves_legacy_and_empty_bound_playlist_without_cross_target_history() {
        let first = display(1);
        let second = display(2);
        let first_space = space(3);
        let second_space = space(4);
        let global = wallpaper(10);
        let legacy = BTreeMap::from([(first_space.as_str().to_owned(), wallpaper(20))]);
        let legacy_safe = BTreeMap::from([(first_space.as_str().to_owned(), id(300))]);
        let first_observed =
            VerifiedTarget { display: &first, space: Some(&first_space), raw_space: Some(first_space.as_str()) };
        let second_observed =
            VerifiedTarget { display: &second, space: Some(&second_space), raw_space: Some(second_space.as_str()) };
        let mut scopes = ScopedAssignments::default();
        let first_default = ScopedTarget::Display(first.clone());
        let second_default = ScopedTarget::Display(second.clone());
        let exact = scope(&first, &first_space);
        scopes.set_assignment(&first_default, wallpaper(11)).unwrap();
        scopes.set_assignment(&second_default, wallpaper(12)).unwrap();
        scopes.remember_public(&first_default, id(100), true);
        scopes.remember_public(&second_default, id(200), true);
        scopes.remember_public(&second_default, id(999), false);
        let legacy_raw = exact_legacy(first_observed, &legacy, &legacy_safe).unwrap();
        let resolve = |scopes: &ScopedAssignments| {
            scopes.resolve(Some(first_observed), Some(legacy_raw), &global, Some(id(400))).assignment.item
        };
        assert_eq!(resolve(&scopes), Some(id(20)));
        scopes.set_assignment(&exact, wallpaper(13)).unwrap();
        assert_eq!(resolve(&scopes), Some(id(13)));
        scopes.remember_public(&exact, id(500), true);
        let bound = Assignment { playlist: Some(id(30)), ..Assignment::default() };
        scopes.set_assignment(&exact, bound.clone()).unwrap();
        let actual = scopes.resolve(Some(first_observed), Some(legacy_raw), &global, Some(id(400)));
        assert_eq!(actual.origin, BindingOrigin::VerifiedSpace(&first, &first_space));
        assert_eq!(actual.assignment, &bound);
        assert_eq!(actual.safe, Some(id(500)));
        assert_eq!(actual.assignment.item, None);
        let second = scopes.resolve(Some(second_observed), Some(legacy_raw), &global, Some(id(400)));
        assert_eq!(second.assignment.item, Some(id(12)));
        assert_eq!(second.safe, Some(id(200)));
        let fallback = scopes.resolve(None, Some(legacy_raw), &global, Some(id(400)));
        assert_eq!(fallback.origin, BindingOrigin::Global);
        assert_eq!(fallback.assignment, &global);
        assert_eq!(fallback.safe, Some(id(400)));
        scopes.inherit(&exact);
        assert_eq!(resolve(&scopes), Some(id(20)));
        let no_legacy = scopes.resolve(Some(first_observed), None, &global, None);
        assert_eq!(no_legacy.assignment.item, Some(id(11)));
        assert_eq!(no_legacy.safe, Some(id(100)));
    }

    #[test]
    fn legacy_scope_uses_only_exact_raw_current_uuid_and_never_ambiguous_alias() {
        let display = display(1);
        let canonical = "abcdef01-2345-4321-9876-abcdef012345";
        let upper = canonical.to_ascii_uppercase();
        let other = "abcdef01-2345-4321-9876-abcdef012346";
        let key = VerifiedSpaceKey::parse(canonical).unwrap();
        let lower_observed = VerifiedTarget { display: &display, space: Some(&key), raw_space: Some(canonical) };
        let upper_observed = VerifiedTarget { raw_space: Some(&upper), ..lower_observed };
        let wrong_observed = VerifiedTarget { raw_space: Some(other), ..lower_observed };
        let mut history = BTreeMap::from([(upper.clone(), wallpaper(10))]);
        let safe = BTreeMap::from([(upper.clone(), id(11))]);
        let before = history.clone();
        assert!(exact_legacy(lower_observed, &history, &safe).is_none());
        assert!(exact_legacy(wrong_observed, &history, &safe).is_none());
        let exact = exact_legacy(upper_observed, &history, &safe).unwrap();
        assert_eq!(exact.assignment.item, Some(id(10)));
        assert_eq!(exact.safe, Some(id(11)));
        let scopes = ScopedAssignments::default();
        let global = wallpaper(12);
        assert_eq!(scopes.resolve(Some(lower_observed), Some(exact), &global, None).assignment, &global);
        assert_eq!(history, before);
        history.insert(canonical.to_owned(), wallpaper(13));
        let ambiguous = history.clone();
        assert!(exact_legacy(lower_observed, &history, &safe).is_none());
        assert!(exact_legacy(upper_observed, &history, &safe).is_none());
        assert_eq!(history, ambiguous);
        // An explicitly cleared alias is preserved but no longer binds.
        // This permits a fresh exact current rebind after Everywhere reset.
        history.insert(canonical.to_owned(), Assignment::default());
        let cleared = history.clone();
        let exact = exact_legacy(upper_observed, &history, &safe).unwrap();
        assert_eq!(exact.assignment.item, Some(id(10)));
        assert_eq!(history, cleared);
        history.insert(canonical.to_owned(), Assignment { playlist: Some(id(14)), ..Assignment::default() });
        assert!(exact_legacy(upper_observed, &history, &safe).is_none());
    }

    #[test]
    fn the_first_desktop_has_its_old_wallpaper_then_the_one_of_its_display() {
        let here = display(1);
        let other = display(2);
        let global = wallpaper(10);
        let history = BTreeMap::from([(String::new(), wallpaper(20))]);
        let safe = BTreeMap::from([(String::new(), id(21))]);
        let mut scopes = ScopedAssignments::default();
        scopes.set_assignment(&ScopedTarget::Display(here.clone()), wallpaper(30)).unwrap();
        let first = VerifiedTarget { display: &here, space: None, raw_space: Some("") };
        let old = exact_legacy(first, &history, &safe).unwrap();
        let shown = scopes.resolve(Some(first), Some(old), &global, None);
        assert_eq!(
            (shown.origin, shown.assignment.item, shown.safe),
            (BindingOrigin::LegacySpace(""), Some(id(20)), Some(id(21)))
        );
        let without = scopes.resolve(Some(first), None, &global, None);
        assert_eq!((without.origin, without.assignment.item), (BindingOrigin::Display(&here), Some(id(30))));
        let elsewhere = VerifiedTarget { display: &other, ..first };
        assert_eq!(scopes.resolve(Some(elsewhere), None, &global, None).origin, BindingOrigin::Global);
        // Of a display whose desktops are unknown only its own wallpaper is known.
        let unknown = VerifiedTarget { raw_space: None, ..first };
        assert!(exact_legacy(unknown, &history, &safe).is_none());
        assert_eq!(scopes.resolve(Some(unknown), Some(old), &global, None).origin, BindingOrigin::Display(&here));
        let key = space(3);
        for wrong in [
            VerifiedTarget { space: Some(&key), ..first },
            VerifiedTarget { space: Some(&key), ..unknown },
            VerifiedTarget { raw_space: Some("*"), ..first },
        ] {
            assert!(exact_legacy(wrong, &history, &safe).is_none());
            assert_eq!(scopes.resolve(Some(wrong), Some(old), &global, None).origin, BindingOrigin::Global);
        }
    }

    #[test]
    fn durable_scopes_roundtrip_and_detached_cleanup_never_changes_other_origin() {
        let first = display(1);
        let second = display(2);
        let a = scope(&first, &space(11));
        let b = scope(&second, &space(22));
        let mut scopes = ScopedAssignments::default();
        scopes
            .set_assignment(&a, Assignment { item: Some(id(31)), playlist: Some(id(41)), ..Assignment::default() })
            .unwrap();
        scopes.remember_public(&a, id(31), true);
        scopes.set_assignment(&b, wallpaper(32)).unwrap();
        scopes.remember_public(&b, id(33), true);
        let before = serde_json::to_vec(&scopes).unwrap();
        let mut reopened: ScopedAssignments = serde_json::from_slice(&before).unwrap();
        assert_eq!(reopened, scopes);
        assert_eq!(serde_json::to_vec(&reopened).unwrap(), before);
        reopened.forget_items(&[id(31)]);
        assert_eq!(reopened.assignment(&a).unwrap().item, None);
        assert_eq!(reopened.assignment(&a).unwrap().playlist, Some(id(41)));
        assert_eq!(reopened.assignment(&b), Some(&wallpaper(32)));
        assert!(reopened.forget_playlist(id(41)));
        assert!(reopened.assignment(&a).is_none());
        assert_eq!(reopened.assignment(&b), Some(&wallpaper(32)));
        reopened.clear_bindings();
        assert_eq!(reopened.assignment(&b), Some(&Assignment::default()));
        reopened.forget_safe(&[id(33)]);
        assert!(reopened.is_empty());
    }

    #[test]
    fn shortcut_proof_never_crosses_scope_or_replays_after_binding_change() {
        let a = scope(&display(1), &space(2));
        let b = scope(&display(3), &space(4));
        let mut scopes = ScopedAssignments::default();
        for target in [&a, &b] {
            scopes.set_assignment(target, wallpaper(100)).unwrap();
        }
        let first = ShortcutBack { shown: id(100), previous: Some(id(101)) };
        let second = ShortcutBack { shown: id(100), previous: None };
        assert!(scopes.remember_shortcut(&a, first));
        assert!(scopes.remember_shortcut(&b, second));
        assert!(!scopes.remember_shortcut(&a, ShortcutBack { shown: id(100), previous: Some(id(100)) }));
        assert!(!scopes.remember_shortcut(&a, ShortcutBack { shown: id(999), previous: None }));
        let bytes = serde_json::to_vec(&scopes).unwrap();
        let mut reopened: ScopedAssignments = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(scopes, reopened);
        assert!(reopened.take_shortcut_back(&a, id(999)).is_none());
        assert_eq!(reopened.take_shortcut_back(&b, id(100)), Some(second));
        assert_eq!(reopened.take_shortcut_back(&a, id(100)), Some(first));
        assert!(reopened.take_shortcut_back(&a, id(100)).is_none());
        assert!(reopened.take_shortcut_back(&b, id(100)).is_none());

        assert!(reopened.remember_shortcut(&a, first));
        reopened.set_assignment(&a, wallpaper(100)).unwrap();
        assert!(reopened.take_shortcut_back(&a, id(100)).is_none(), "ordinary reapply supersedes");
        assert!(reopened.remember_shortcut(&a, first));
        reopened.forget_items(&[id(101)]);
        assert!(reopened.take_shortcut_back(&a, id(100)).is_none(), "removed previous invalidates");
        reopened
            .set_assignment(&b, Assignment { item: Some(id(100)), playlist: Some(id(200)), ..Assignment::default() })
            .unwrap();
        assert!(!reopened.remember_shortcut(&b, second), "playlist never authorizes shortcut back");
        reopened.inherit(&b);
        assert!(reopened.take_shortcut_back(&b, id(100)).is_none());
        assert!(reopened.remember_shortcut(&a, first));
        for assignment in reopened.assignments_mut() {
            assignment.item = Some(id(103));
        }
        reopened.prune_invalid_shortcuts();
        assert!(reopened.take_shortcut_back(&a, id(100)).is_none());
    }

    #[test]
    fn refuses_duplicate_alias_nil_and_oversized_manifest_without_truncating() {
        let key = display(1);
        let raw = format!(r#"{{"{}":{{}},"{}":{{}}}}"#, key.as_str(), key.as_str());
        assert!(serde_json::from_str::<ScopedAssignments>(&raw).is_err());
        let key = "abcdef01-2345-4321-9876-abcdef012345";
        let raw = format!(r#"{{"{key}":{{}},"{}":{{}}}}"#, key.to_ascii_uppercase());
        assert!(serde_json::from_str::<ScopedAssignments>(&raw).is_err());
        let raw = r#"{"00000000-0000-0000-0000-000000000000":{}}"#;
        assert!(serde_json::from_str::<ScopedAssignments>(raw).is_err());
        let key = display(2);
        let s = space(3);
        let raw = format!(r#"{{"{}":{{"spaces":{{"{}":{{}},"{}":{{}}}}}}}}"#, key.as_str(), s.as_str(), s.as_str());
        assert!(serde_json::from_str::<ScopedAssignments>(&raw).is_err());

        let oversized: BTreeMap<_, _> =
            (1..=MAX_SAVED_DISPLAYS + 1).map(|n| (display(n as u128), DisplayPlacement::default())).collect();
        assert!(serde_json::from_value::<ScopedAssignments>(serde_json::to_value(oversized).unwrap()).is_err());
        let spaces: BTreeMap<_, _> =
            (1..=MAX_SAVED_SPACES_PER_DISPLAY + 1).map(|n| (space(n as u128), ScopedAssignment::default())).collect();
        let oversized = BTreeMap::from([(display(1), DisplayPlacement { spaces, ..DisplayPlacement::default() })]);
        assert!(serde_json::from_value::<ScopedAssignments>(serde_json::to_value(oversized).unwrap()).is_err());
        let too_many = MAX_SAVED_SPACES_TOTAL / MAX_SAVED_SPACES_PER_DISPLAY + 1;
        let oversized: BTreeMap<_, _> = (1..=too_many)
            .map(|d| {
                let spaces = (1..=MAX_SAVED_SPACES_PER_DISPLAY)
                    .map(|n| (space(n as u128), ScopedAssignment::default()))
                    .collect();
                (display(d as u128), DisplayPlacement { spaces, ..DisplayPlacement::default() })
            })
            .collect();
        assert!(serde_json::from_value::<ScopedAssignments>(serde_json::to_value(oversized).unwrap()).is_err());
    }

    #[test]
    fn additive_field_absent_legacy_manifest_stays_exact_and_typed_rows_roundtrip() {
        #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
        #[serde(default)]
        struct PlacementFixture {
            default: Assignment,
            spaces: BTreeMap<String, Assignment>,
            #[serde(default, skip_serializing_if = "ScopedAssignments::is_empty")]
            display_targets: ScopedAssignments,
        }
        let legacy = PlacementFixture {
            default: wallpaper(100),
            spaces: BTreeMap::from([(String::new(), wallpaper(101)), ("fallback".into(), wallpaper(102))]),
            ..PlacementFixture::default()
        };
        let bytes = serde_json::to_vec(&legacy).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(value.get("display_targets").is_none());
        let mut reopened: PlacementFixture = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(legacy, reopened);
        assert_eq!(serde_json::to_vec(&reopened).unwrap(), bytes);
        reopened.display_targets.set_assignment(&ScopedTarget::Display(display(1)), wallpaper(103)).unwrap();
        let full = serde_json::to_vec(&reopened).unwrap();
        let typed: PlacementFixture = serde_json::from_slice(&full).unwrap();
        assert_eq!(typed, reopened);
        assert_eq!(typed.spaces, legacy.spaces);
        assert_eq!(typed.default, legacy.default);
        assert!(serde_json::from_slice::<serde_json::Value>(&full).unwrap().get("display_targets").is_some());
    }

    #[test]
    fn capacity_refusal_preserves_detached_bindings_and_allows_existing_update() {
        let mut scopes = ScopedAssignments::default();
        for n in 1..=MAX_SAVED_DISPLAYS {
            scopes.set_assignment(&ScopedTarget::Display(display(n as u128)), wallpaper(10)).unwrap();
        }
        let before = serde_json::to_vec(&scopes).unwrap();
        assert_eq!(
            scopes.set_assignment(&ScopedTarget::Display(display(999)), wallpaper(20)),
            Err(ScopeError::Capacity)
        );
        assert_eq!(serde_json::to_vec(&scopes).unwrap(), before);
        scopes.set_assignment(&ScopedTarget::Display(display(1)), wallpaper(20)).unwrap();
        assert_eq!(scopes.assignment(&ScopedTarget::Display(display(1))).unwrap().item, Some(id(20)));

        let mut scopes = ScopedAssignments::default();
        for n in 0..MAX_SAVED_SPACES_TOTAL {
            let target = scope(&display(1 + (n / MAX_SAVED_SPACES_PER_DISPLAY) as u128), &space(1 + n as u128));
            scopes.set_assignment(&target, wallpaper(10)).unwrap();
        }
        let before = serde_json::to_vec(&scopes).unwrap();
        let fresh = scope(&display(999), &space(999));
        assert_eq!(scopes.set_assignment(&fresh, wallpaper(20)), Err(ScopeError::Capacity));
        assert_eq!(serde_json::to_vec(&scopes).unwrap(), before);
        assert!(serde_json::from_slice::<ScopedAssignments>(&before).is_ok());
    }
}
