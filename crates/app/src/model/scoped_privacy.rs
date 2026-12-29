//! Proposed C-step pure privacy/effective playback projection. No native setter
//! authority; actual renderer admission and topology ticket checks are separate.
//!
//! On integration, old `Library::resolve` and `Library::effective_wallpaper` should
//! delegate to these same exact-origin helpers using the existing legacy
//! assignment/safe selection, so old primary behavior cannot drift.
use crate::model::scoped_assignment::{RawBinding, VerifiedTarget, exact_legacy};
use crate::model::{Assignment, ItemId, Library, PlaylistSchedule};

impl Library {
    pub(crate) fn raw_scoped_binding<'a>(&'a self, observed: Option<VerifiedTarget<'a>>) -> RawBinding<'a> {
        let legacy = observed.and_then(|scope| exact_legacy(scope, &self.placement.spaces, &self.placement.safe));
        self.placement.display_targets.resolve(observed, legacy, &self.placement.default, self.placement.safe_default)
    }

    /// The remembered safe item belongs only to the actual selected binding
    /// origin. If missing/unplayable/private, the usual library-wide public
    /// fallback is allowed; another display's history is never consulted.
    fn public_replacement_for(&self, remembered: Option<ItemId>) -> Option<ItemId> {
        let usable = |id| {
            self.items
                .iter()
                .find(|item| item.id == id)
                .is_some_and(|item| item.is_playable() && !self.is_private(item))
        };
        remembered
            .filter(|id| usable(*id))
            .or_else(|| self.items.iter().find(|item| item.is_playable() && !self.is_private(item)).map(|item| item.id))
    }

    pub(crate) fn resolve_assignment(
        &self,
        assignment: &Assignment,
        safe: Option<ItemId>,
        reveal: bool,
    ) -> Option<ItemId> {
        // Explicit empty binding never inherits another scope. The assignment
        // origin was selected before privacy and availability are projected.
        let assigned = assignment.item?;
        if reveal || !self.is_private_id(assigned) {
            return Some(assigned);
        }
        assignment
            .playlist
            .and_then(|id| self.playlist_eligible(id, false).first().copied())
            .or_else(|| self.public_replacement_for(safe))
    }

    pub(crate) fn effective_assignment(
        &self,
        assignment: &Assignment,
        safe: Option<ItemId>,
        reveal: bool,
        unlocked: bool,
    ) -> Option<ItemId> {
        let resolved = self.resolve_assignment(assignment, safe, reveal)?;
        if let Some(ready) = self.playable_item(Some(resolved)) {
            return Some(ready);
        }
        // Privacy substitution and missing raw reference are distinct. Only
        // the missing raw cursor of an enabled, accessible Timer list may
        // transiently use a same-list available member. Preserve raw cursor.
        if assignment.item != Some(resolved) || !self.items.iter().any(|item| item.id == resolved && item.is_external())
        {
            return None;
        }
        let id = assignment.playlist?;
        let list = self.playlist(id)?;
        if !list.auto_rotate
            || !matches!(list.schedule, PlaylistSchedule::Timer)
            || (!unlocked && self.playlist_private(id))
        {
            return None;
        }
        self.playlist_eligible(id, unlocked && reveal).first().copied()
    }

    /// None is the strict runtime-default-only lane. Never guess a durable
    /// monitor/Space from a raw empty UUID, wildcard, ordinal or name.
    pub(crate) fn effective_wallpaper_for_scope(
        &self,
        verified: Option<VerifiedTarget<'_>>,
        reveal: bool,
        unlocked: bool,
    ) -> Option<ItemId> {
        let binding = self.raw_scoped_binding(verified);
        self.effective_assignment(binding.assignment, binding.safe, reveal, unlocked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::scoped_assignment::{BindingOrigin, DisplayKey, ScopedTarget, VerifiedSpaceKey};
    use crate::model::{Availability, FileTime, Item, MediaStorage, PlaylistEdit, SourceFingerprint, SourceIdentity};
    use uuid::Uuid;

    fn id(n: u128) -> ItemId {
        Uuid::from_u128(n)
    }

    fn item(n: u128) -> Item {
        serde_json::from_value(serde_json::json!({
            "id": id(n), "kind": "image", "path": format!("/fixture/{n}.png"),
            "title": "fixture", "added_at":"2024-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    fn wallpaper(n: u128) -> Assignment {
        Assignment { item: Some(id(n)), ..Assignment::default() }
    }

    struct FixtureScope {
        display: DisplayKey,
        space: VerifiedSpaceKey,
    }

    impl FixtureScope {
        fn new(display: u128, space: u128) -> Self {
            Self {
                display: DisplayKey::parse(&id(display).to_string()).unwrap(),
                space: VerifiedSpaceKey::parse(&id(space).to_string()).unwrap(),
            }
        }

        fn observed(&self) -> VerifiedTarget<'_> {
            VerifiedTarget { display: &self.display, space: &self.space, raw_space: self.space.as_str() }
        }

        fn target(&self) -> ScopedTarget {
            ScopedTarget::Space { display: self.display.clone(), space: self.space.clone() }
        }
    }

    #[test]
    fn typed_scope_privacy_uses_only_exact_origin_history_and_never_mutates_manifest() {
        let first = FixtureScope::new(101, 201);
        let second = FixtureScope::new(102, 202);
        let mut library = Library { items: (1..=4).map(item).collect(), ..Library::default() };
        let folder = library.create_folder("Private".into());
        library.set_folder_flags(folder, Some(true), Some(true));
        library.move_items(&[id(4)], Some(folder));
        library.placement.default = wallpaper(4);
        library.placement.safe_default = Some(id(1));
        for scope in [&first, &second] {
            library.placement.display_targets.set_assignment(&scope.target(), wallpaper(4)).unwrap();
        }
        library.placement.display_targets.remember_public(&first.target(), id(2), true);
        library.placement.display_targets.remember_public(&second.target(), id(3), true);
        // Existing legacy exact raw scope is more specific than display
        // default but never the new typed pair and doesn't share its history.
        library.placement.spaces.insert(first.space.as_str().into(), wallpaper(4));
        library.placement.safe.insert(first.space.as_str().into(), id(3));
        let before = serde_json::to_vec(&library).unwrap();
        for (observed, expected) in [(first.observed(), id(2)), (second.observed(), id(3))] {
            assert_eq!(library.effective_wallpaper_for_scope(Some(observed), false, false), Some(expected));
            assert_eq!(library.effective_wallpaper_for_scope(Some(observed), true, false), Some(id(4)));
            assert_eq!(library.effective_wallpaper_for_scope(Some(observed), true, true), Some(id(4)));
        }
        assert_eq!(library.effective_wallpaper_for_scope(None, false, false), Some(id(1)));
        assert_eq!(library.effective_wallpaper_for_scope(None, true, true), Some(id(4)));
        assert_eq!(serde_json::to_vec(&library).unwrap(), before);
        library.placement.display_targets.inherit(&first.target());
        let binding = library.raw_scoped_binding(Some(first.observed()));
        assert_eq!(binding.origin, BindingOrigin::LegacySpace(first.space.as_str()));
        assert_eq!(binding.safe, Some(id(3)));
        assert_eq!(library.effective_wallpaper_for_scope(Some(first.observed()), false, false), Some(id(3)));
        library.placement.spaces.clear();
        assert_eq!(library.effective_wallpaper_for_scope(Some(first.observed()), false, false), Some(id(1)));
    }

    #[test]
    fn typed_timer_missing_reference_and_empty_bound_lists_never_inherit_or_rewrite_cursor() {
        let first = FixtureScope::new(101, 201);
        let second = FixtureScope::new(102, 202);
        let mut linked = item(1);
        linked.storage = MediaStorage::ExternalReference {
            fingerprint: SourceFingerprint {
                identity: SourceIdentity { device: 1, inode: 42, birth: None },
                size: 1,
                modified: FileTime { seconds: 1, nanoseconds: 1 },
            },
        };
        linked.availability = Availability::Unavailable;
        let mut library = Library { items: vec![linked, item(2), item(3)], ..Library::default() };
        library.placement.default = wallpaper(3);
        let list = library
            .create_playlist(PlaylistEdit {
                name: Some("Timer".into()),
                items: Some(vec![id(1), id(2)]),
                ..PlaylistEdit::default()
            })
            .unwrap();
        library
            .placement
            .display_targets
            .set_assignment(
                &first.target(),
                Assignment { item: Some(id(1)), playlist: Some(list), ..Assignment::default() },
            )
            .unwrap();
        library
            .placement
            .display_targets
            .set_assignment(&second.target(), Assignment { playlist: Some(list), ..Assignment::default() })
            .unwrap();
        let before = library.placement.clone();
        let resolve = |library: &Library, unlocked, reveal| {
            library.effective_wallpaper_for_scope(Some(first.observed()), reveal, unlocked)
        };
        assert_eq!(resolve(&library, true, true), Some(id(2)));
        assert_eq!(resolve(&library, false, false), Some(id(2)));
        assert_eq!(library.effective_wallpaper_for_scope(Some(second.observed()), true, true), None);
        assert_eq!(library.effective_wallpaper_for_scope(None, true, true), Some(id(3)));
        library.items[0].availability = Availability::Available;
        assert_eq!(resolve(&library, true, true), Some(id(1)));
        library.items[0].availability = Availability::Unavailable;
        for schedule in [
            PlaylistSchedule::Manual,
            PlaylistSchedule::Daily { slots: Vec::new() },
            PlaylistSchedule::Weekly { days: [None; 7] },
        ] {
            library.playlist_mut(list).unwrap().schedule = schedule;
            assert_eq!(resolve(&library, true, true), None);
        }
        library.playlist_mut(list).unwrap().schedule = PlaylistSchedule::Timer;
        library.playlist_mut(list).unwrap().auto_rotate = false;
        assert_eq!(resolve(&library, true, true), None);
        library.playlist_mut(list).unwrap().auto_rotate = true;
        let folder = library.create_folder("Private".into());
        library.set_folder_flags(folder, Some(true), Some(true));
        library.move_items(&[id(2)], Some(folder));
        assert_eq!(resolve(&library, false, true), None);
        assert_eq!(resolve(&library, false, false), None);
        assert_eq!(resolve(&library, true, true), Some(id(2)));
        assert_eq!(library.placement, before);
    }

    #[test]
    fn global_runtime_only_projection_matches_existing_default_privacy_with_all_legacy_overrides_ignored() {
        let mut library = Library { items: vec![item(1), item(2), item(3)], ..Library::default() };
        let folder = library.create_folder("private".into());
        library.set_folder_flags(folder, Some(true), Some(true));
        library.move_items(&[id(3)], Some(folder));
        // Historically possible unrelated invalid keys remain stored but
        // have no authority over the new runtime-only fallback.
        library.placement.spaces.insert(String::new(), wallpaper(2));
        library.placement.spaces.insert("*".into(), wallpaper(2));
        for assign in [None, Some(id(1)), Some(id(3)), Some(id(999))] {
            library.placement.default.item = assign;
            for safe in [None, Some(id(1)), Some(id(3)), Some(id(999))] {
                library.placement.safe_default = safe;
                for unlocked in [false, true] {
                    for reveal in [false, true] {
                        assert_eq!(
                            library.effective_wallpaper_for_scope(None, reveal, unlocked),
                            library.effective_wallpaper(None, reveal, unlocked)
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "scoped_privacy_stress.rs"]
mod scoped_privacy_stress;
