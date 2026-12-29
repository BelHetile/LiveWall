//! Pure legacy assignment and privacy helpers, moved from C1 app/privacy.
//! Keep old raw scope behavior and native selection independent of the
//! dormant typed model until a fresh verified renderer route is introduced.
use crate::model::{FolderId, Item, ItemId, Library};

impl Library {
    pub fn set_folder_flags(&mut self, id: FolderId, locked: Option<bool>, hidden: Option<bool>) -> bool {
        let Some(folder) = self.folders.iter_mut().find(|folder| folder.id == id) else {
            return false;
        };
        if let Some(locked) = locked {
            folder.locked = locked;
        }
        if let Some(hidden) = hidden {
            folder.hidden = hidden;
        }
        return true;
    }

    pub fn replacement(&self, space: Option<&str>) -> Option<ItemId> {
        let remembered = match space {
            Some(space) => self.placement.safe.get(space).copied(),
            None => self.placement.safe_default,
        };
        let usable = |id: ItemId| {
            return self
                .items
                .iter()
                .find(|item| item.id == id)
                .is_some_and(|item| item.is_playable() && !self.is_private(item));
        };
        return remembered.filter(|id| usable(*id)).or_else(|| {
            self.items.iter().find(|item| item.is_playable() && !self.is_private(item)).map(|item| item.id)
        });
    }

    pub fn resolve(&self, space: Option<&str>, reveal: bool) -> Option<ItemId> {
        let scoped = space.and_then(|space| {
            let assignment = self.placement.spaces.get(space)?;
            (assignment.item.is_some() || assignment.playlist.is_some()).then_some((assignment, Some(space)))
        });
        let (assignment, key) = scoped.unwrap_or((&self.placement.default, None));
        // An explicitly bound empty Space playlist is not an inherited default assignment.
        let assigned = assignment.item?;
        if reveal || !self.is_private_id(assigned) {
            return Some(assigned);
        }
        // Prefer a public eligible member of the same playlist before falling back to the usual safe wallpaper.
        return assignment
            .playlist
            .and_then(|id| self.playlist_eligible(id, false).first().copied())
            .or_else(|| self.replacement(key));
    }

    /// The actual display may temporarily use an available member of an
    /// automatic timer playlist when its persisted reference cursor is
    /// unavailable. This is a read-only projection: the raw assignment still
    /// resumes the referenced wallpaper if the same source returns.
    pub fn effective_wallpaper(&self, space: Option<&str>, reveal: bool, unlocked: bool) -> Option<ItemId> {
        let resolved = self.resolve(space, reveal)?;
        if let Some(ready) = self.playable_item(Some(resolved)) {
            return Some(ready);
        }
        let assignment = space
            .and_then(|space| self.placement.spaces.get(space))
            .filter(|assignment| assignment.item.is_some() || assignment.playlist.is_some())
            .unwrap_or(&self.placement.default);
        // Keep the existing private substitute and explicit empty-Space
        // semantics. Only the missing *raw external reference* is eligible.
        if assignment.item != Some(resolved) || !self.items.iter().any(|item| item.id == resolved && item.is_external())
        {
            return None;
        }
        let id = assignment.playlist?;
        let list = self.playlist(id)?;
        if !list.auto_rotate
            || !matches!(list.schedule, crate::model::PlaylistSchedule::Timer)
            || (!unlocked && self.playlist_private(id))
        {
            return None;
        }
        self.playlist_eligible(id, unlocked && reveal).first().copied()
    }

    /// C1 legacy compatibility only: caller has positively verified the
    /// exact current ordinary User Space. A raw UUID is not native setter
    /// authority. Old malformed, wildcard, missing or canonical-alias
    /// collisions stay saved but dormant; no implicit remapping.
    pub(crate) fn raw_assignment_for_verified_legacy(
        &self,
        raw: Option<&str>,
    ) -> (&crate::model::Assignment, Option<&str>) {
        use crate::model::scoped_assignment::VerifiedSpaceKey;
        let scoped = raw.and_then(|raw| {
            VerifiedSpaceKey::parse(raw)?;
            let (exact, assignment) = self.placement.spaces.get_key_value(raw)?;
            if self.legacy_scope_ambiguous(exact) {
                return None;
            }
            (assignment.item.is_some() || assignment.playlist.is_some()).then_some((assignment, Some(exact.as_str())))
        });
        scoped.unwrap_or((&self.placement.default, None))
    }

    /// Do not activate or overwrite an alias of a historical raw Space
    /// key whose spelling does not match the currently verified observation.
    pub(crate) fn legacy_scope_ambiguous(&self, raw: &str) -> bool {
        use crate::model::scoped_assignment::VerifiedSpaceKey;
        let Some(key) = VerifiedSpaceKey::parse(raw) else { return true };
        self.placement.spaces.iter().any(|(other, assignment)| {
            other != raw
                && (assignment.item.is_some() || assignment.playlist.is_some())
                && VerifiedSpaceKey::parse(other).as_ref() == Some(&key)
        })
    }

    #[cfg(test)]
    pub(crate) fn verified_legacy_protected(&self, raw: Option<&str>, unlocked: bool) -> bool {
        if unlocked {
            return false;
        }
        let (assignment, _) = self.raw_assignment_for_verified_legacy(raw);
        assignment.item.is_some_and(|id| self.is_private_id(id))
            || assignment.playlist.is_some_and(|id| self.playlist_private(id))
    }

    pub(crate) fn effective_wallpaper_for_verified_legacy(
        &self,
        raw: Option<&str>,
        reveal: bool,
        unlocked: bool,
    ) -> Option<ItemId> {
        let (_, origin) = self.raw_assignment_for_verified_legacy(raw);
        self.effective_wallpaper(origin, reveal, unlocked)
    }

    pub fn playable_item(&self, item: Option<ItemId>) -> Option<ItemId> {
        return item.filter(|id| self.items.iter().find(|entry| entry.id == *id).is_some_and(Item::is_playable));
    }

    pub fn blanked(&self, space: &str) -> bool {
        let assignment = self
            .placement
            .spaces
            .get(space)
            .filter(|assignment| assignment.item.is_some() || assignment.playlist.is_some())
            .unwrap_or(&self.placement.default);
        // Removing the final member of an active playlist must not retain an obsolete system still.
        return (assignment.playlist.is_some() && assignment.item.is_none())
            || (self.resolve(Some(space), false).is_none() && self.resolve(Some(space), true).is_some())
            || self.resolve(Some(space), false).is_some_and(|id| self.playable_item(Some(id)).is_none());
    }

    pub fn remember(&mut self, space: Option<&str>, item: Option<ItemId>) {
        let Some(item) = item.filter(|id| !self.is_private_id(*id)) else {
            return;
        };
        match space {
            Some(space) => {
                self.placement.safe.insert(space.to_string(), item);
            }
            None => self.placement.safe_default = Some(item),
        }
    }

    pub fn forget_safe(&mut self, removed: &[ItemId]) {
        self.placement.safe_default = self.placement.safe_default.filter(|id| !removed.contains(id));
        self.placement.safe.retain(|_, id| !removed.contains(id));
        self.placement.display_targets.forget_safe(removed);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::model::Assignment;
    use crate::model::scoped_assignment::{DisplayKey, ScopedTarget, VerifiedSpaceKey, VerifiedTarget};

    fn item(n: u128) -> Item {
        serde_json::from_value(json!({
            "id":Uuid::from_u128(n),"kind":"image","path":format!("fixture-{n}.png"),
            "title":"fixture","added_at":"2024-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn c1_exact_legacy_projection_ignores_dormant_typed_rows_and_only_bound_alias_conflicts() {
        let open = Uuid::from_u128(1);
        let hidden = Uuid::from_u128(2);
        let typed = Uuid::from_u128(3);
        let mut library = Library { items: vec![item(1), item(2), item(3)], ..Default::default() };
        let folder = library.create_folder("fixture vault".into());
        assert!(library.set_folder_flags(folder, Some(true), Some(true)));
        assert_eq!(library.move_items(&[hidden], Some(folder)), 1);
        library.placement.default.item = Some(open);
        let lower = "abcdef01-2345-4321-9876-abcdef012345";
        let upper = lower.to_ascii_uppercase();
        library.placement.spaces.insert(upper.clone(), Assignment { item: Some(hidden), ..Default::default() });
        library.placement.spaces.insert(lower.into(), Assignment::default());
        library.remember(Some(&upper), Some(open));
        let display = DisplayKey::parse("00000000-0000-4000-8000-000000000001").unwrap();
        let space = VerifiedSpaceKey::parse(lower).unwrap();
        let target = ScopedTarget::Space { display: display.clone(), space: space.clone() };
        library
            .placement
            .display_targets
            .set_assignment(&target, Assignment { item: Some(typed), ..Default::default() })
            .unwrap();
        let observed = VerifiedTarget { display: &display, space: &space, raw_space: &upper };
        let before = library.placement.clone();
        assert!(!library.legacy_scope_ambiguous(&upper));
        assert_eq!(library.raw_assignment_for_verified_legacy(Some(&upper)).1, Some(upper.as_str()));
        assert!(library.verified_legacy_protected(Some(&upper), false));
        assert_eq!(library.effective_wallpaper_for_verified_legacy(Some(&upper), false, false), Some(open));
        assert_eq!(library.effective_wallpaper_for_verified_legacy(Some(&upper), true, true), Some(hidden));
        assert_eq!(library.effective_wallpaper_for_scope(Some(observed), true, true), Some(typed));
        assert_eq!(library.placement, before);
        library.placement.spaces.get_mut(lower).unwrap().playlist = Some(Uuid::from_u128(9));
        let conflict = library.placement.clone();
        assert!(library.legacy_scope_ambiguous(&upper));
        assert!(library.legacy_scope_ambiguous(lower));
        assert_eq!(library.raw_assignment_for_verified_legacy(Some(&upper)).1, None);
        assert!(!library.verified_legacy_protected(Some(&upper), false));
        assert_eq!(library.effective_wallpaper_for_verified_legacy(Some(&upper), true, true), Some(open));
        assert_eq!(library.effective_wallpaper_for_verified_legacy(None, true, true), Some(open));
        assert_eq!(library.effective_wallpaper_for_scope(Some(observed), true, true), Some(typed));
        assert_eq!(library.placement, conflict);
    }
}
