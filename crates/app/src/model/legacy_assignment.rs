//! Wallpapers of desktops under the name the system gives them, and what is shown in the place of a private one.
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

    /// Do not activate or overwrite an alias of a historical raw Space
    /// key whose spelling does not match the currently verified observation.
    pub(crate) fn legacy_scope_ambiguous(&self, raw: &str) -> bool {
        use crate::model::scoped_assignment::VerifiedSpaceKey;
        let Some(key) = VerifiedSpaceKey::parse(raw) else { return !raw.is_empty() };
        self.placement.spaces.iter().any(|(other, assignment)| {
            other != raw
                && (assignment.item.is_some() || assignment.playlist.is_some())
                && VerifiedSpaceKey::parse(other).as_ref() == Some(&key)
        })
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

    /// Drop references in the manifest only; the transaction caller owns media files and cursor selection.
    pub fn remove_items_from_manifest(&mut self, ids: &[ItemId]) {
        if ids.is_empty() {
            return;
        }
        let removed: std::collections::HashSet<_> = ids.iter().copied().collect();
        let keep = |id: &ItemId| !removed.contains(id);
        self.items.retain(|item| keep(&item.id));
        for assignment in std::iter::once(&mut self.placement.default).chain(self.placement.spaces.values_mut()) {
            assignment.item = assignment.item.filter(keep);
        }
        self.placement.lock = self.placement.lock.filter(|lock| keep(&lock.item));
        self.placement.shortcut_back = self.placement.shortcut_back.filter(keep);
        self.placement.shortcut_lock_back = self.placement.shortcut_lock_back.filter(|lock| keep(&lock.item));
        self.placement.safe_default = self.placement.safe_default.filter(keep);
        self.placement.safe.retain(|_, id| keep(id));
        self.placement.display_targets.forget_items(ids);
        self.forget_playlist_items(ids);
    }

    pub fn forget_safe(&mut self, removed: &[ItemId]) {
        self.placement.safe_default = self.placement.safe_default.filter(|id| !removed.contains(id));
        self.placement.safe.retain(|_, id| !removed.contains(id));
        self.placement.display_targets.forget_safe(removed);
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{Assignment, Library};

    #[test]
    fn a_desktop_saved_under_two_spellings_is_ambiguous() {
        let lower = "abcdef01-2345-4321-9876-abcdef012345";
        let upper = lower.to_ascii_uppercase();
        let chosen = Assignment { item: Some(uuid::Uuid::from_u128(1)), ..Assignment::default() };
        let mut library = Library::default();
        library.placement.spaces.insert(upper.clone(), chosen.clone());
        library.placement.spaces.insert(lower.into(), Assignment::default());
        assert!(!library.legacy_scope_ambiguous(&upper), "the other one has no wallpaper");
        assert!(library.legacy_scope_ambiguous(lower));
        library.placement.spaces.insert(lower.into(), chosen);
        assert!(library.legacy_scope_ambiguous(&upper) && library.legacy_scope_ambiguous(lower));
        assert!(!library.legacy_scope_ambiguous(""), "the first desktop has an empty name");
        assert!(library.legacy_scope_ambiguous("*") && library.legacy_scope_ambiguous("Main"));
    }
}
