use std::collections::{HashMap, HashSet};

use proto::{ErrorCode, Request, Response};
use serde::Serialize;

use super::{App, BEING_CONVERTED, LOCKED, NO_SUCH_FOLDER, NO_SUCH_ITEM, ok, persistence};
use crate::media::{privacy_transaction::Plan, thumb};
use crate::model::{Folder, FolderId, Item, ItemId, Library, PlaylistId, Privacy};
use crate::paths::Visibility;

#[derive(Serialize)]
pub struct LibraryView<'a> {
    items: Vec<ItemView<'a>>,
    folders: Vec<&'a Folder>,
}

#[derive(Serialize)]
struct ItemView<'a> {
    #[serde(flatten)]
    item: &'a Item,
    availability: crate::model::Availability,
    #[serde(rename = "effective-playable")]
    effective_playable: bool,
}

impl Library {
    pub fn visibility(&self, item: &Item) -> Visibility {
        return Visibility::from(self.is_private(item));
    }

    pub fn folder_items(&self, folder: FolderId) -> Vec<ItemId> {
        return self.items.iter().filter(|item| item.folder == Some(folder)).map(|item| item.id).collect();
    }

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
        use crate::platform::multi_display_planner::VerifiedSpaceKey;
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
        use crate::platform::multi_display_planner::VerifiedSpaceKey;
        let Some(key) = VerifiedSpaceKey::parse(raw) else { return true };
        self.placement.spaces.iter().any(|(other, assignment)| {
            other != raw
                && (assignment.item.is_some() || assignment.playlist.is_some())
                && VerifiedSpaceKey::parse(other).as_ref() == Some(&key)
        })
    }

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
    }
}

pub fn reveals_desktop(unlocked: bool, privacy: &Privacy) -> bool {
    return unlocked || !privacy.hide_desktop;
}

pub fn holds_private(library: &Library, unlocked: bool, privacy: &Privacy) -> bool {
    return !unlocked
        && reveals_desktop(unlocked, privacy)
        && library.resolve(None, true).is_some_and(|id| library.is_private_id(id));
}

#[derive(Debug, PartialEq, Eq)]
pub enum Title {
    Name(String),
    Private,
}

pub fn title_for_item(library: &Library, id: ItemId, unlocked: bool) -> Option<Title> {
    if !unlocked && library.is_private_id(id) {
        return Some(Title::Private);
    }
    library.items.iter().find(|item| item.id == id).map(|item| Title::Name(item.title.clone()))
}

#[cfg(test)]
fn menu_title(library: &Library, space: Option<&str>, unlocked: bool, privacy: &Privacy) -> Option<Title> {
    let reveal = reveals_desktop(unlocked, privacy);
    title_for_item(library, library.resolve(space, reveal)?, unlocked)
}

pub fn visible_items(library: &Library, unlocked: bool) -> Vec<&Item> {
    return library.items.iter().filter(|item| unlocked || !library.is_private(item)).collect();
}

pub fn visible_folders(library: &Library, unlocked: bool) -> Vec<&Folder> {
    return library.folders.iter().filter(|folder| unlocked || !(folder.locked && folder.hidden)).collect();
}

pub fn denies(library: &Library, request: &Request) -> bool {
    let item = |id: &String| id.parse::<ItemId>().is_ok_and(|id| library.is_private_id(id));
    let folder = |id: &String| id.parse::<FolderId>().is_ok_and(|id| library.is_locked_folder(Some(id)));
    let playlist = |id: &String| id.parse::<PlaylistId>().is_ok_and(|id| library.playlist_private(id));
    let schedule = |schedule: &proto::PlaylistSchedule| match schedule {
        proto::PlaylistSchedule::Daily { slots } => slots.iter().any(|slot| item(&slot.item)),
        proto::PlaylistSchedule::Weekly { days } => days.iter().flatten().any(item),
        _ => false,
    };
    return match request {
        Request::LibraryRemove { ids } => ids.iter().any(item),
        Request::LibraryMove { ids, folder: target } => ids.iter().any(item) || target.as_ref().is_some_and(folder),
        Request::LibraryAdd { folder: target, .. } => target.as_ref().is_some_and(folder),
        Request::PlaylistCreate { items, schedule: requested, .. } => items.iter().any(item) || schedule(requested),
        Request::PlaylistUpdate { id, items, schedule: requested, .. } => {
            playlist(id)
                || items.as_ref().is_some_and(|ids| ids.iter().any(item))
                || requested.as_ref().is_some_and(schedule)
        }
        Request::PlaylistDelete { id, .. } | Request::PlaylistAssign { playlist: Some(id), .. } => playlist(id),
        Request::LibraryRename { id, .. }
        | Request::Optimize { id }
        | Request::OptimizeCancel { id }
        | Request::Rotate { id, .. }
        | Request::ItemHotkey { item: id, .. }
        | Request::SetGeometry { item: id, .. }
        | Request::SetItem { item: id, .. }
        | Request::Properties { item: id }
        | Request::SetProperty { item: id, .. }
        | Request::Apply { item: Some(id), .. } => item(id),
        Request::FolderRename { id, .. } | Request::FolderDelete { id } | Request::FolderIcon { id, .. } => folder(id),
        _ => false,
    };
}

impl App {
    pub fn library_view(&self) -> LibraryView<'_> {
        return LibraryView {
            items: visible_items(&self.library, self.unlocked)
                .into_iter()
                .map(|item| ItemView { item, availability: item.availability, effective_playable: item.is_playable() })
                .collect(),
            folders: visible_folders(&self.library, self.unlocked),
        };
    }

    pub fn refresh_visibility(&mut self) {
        self.sync_playlist_hotkeys();
        if self.storage_busy() {
            return;
        }
        if self.repair_playlist_assignments() {
            self.persist_library();
        }
        self.restart_rotation();
        if self.unlocked {
            self.reapply();
            return;
        }
        let playback = self.playback();
        self.engine.hide_private(&self.library, &playback);
        self.engine.refresh_desktop(&self.library, false);
        self.refresh_power();
        self.publish_live_projection();
    }

    /// Freeze before returning an ambiguous privacy outcome. The disk's
    /// exact authoritative manifest is resolved only on reopen; the transient
    /// display must not expose either side's potentially private metadata.
    fn quarantine_privacy(&mut self, next: &Library, ids: &[ItemId]) -> Response {
        self.persistence.mark_privacy_recovery();
        let ids: HashSet<_> = ids.iter().copied().collect();
        let private_folders: HashSet<_> =
            next.folders.iter().filter(|folder| folder.locked).map(|folder| folder.id).collect();
        for folder in &mut self.library.folders {
            if folder.locked || private_folders.contains(&folder.id) {
                folder.locked = true;
                folder.hidden = true;
            }
        }
        if !ids.is_empty() {
            let group = self.library.create_folder(String::new());
            self.library.set_folder_flags(group, Some(true), Some(true));
            for item in &mut self.library.items {
                if ids.contains(&item.id) {
                    item.folder = Some(group);
                    item.availability = crate::model::Availability::Unavailable;
                }
            }
        }
        self.enter_persistence_recovery();
        self.freeze_persistence();
        self.lock();
        self.sync_menu();
        crate::ui::changed();
        Response::err(ErrorCode::Internal, persistence::PRIVACY_RECOVERY_REQUIRED)
    }

    /// Every folder operation commits a proposed clone. Cross-visibility
    /// paths are different: no media, thumbnails or live membership is moved
    /// until all source/destination and OS-retirement checks pass.
    // Keep ordered preflight, publication and failure/recovery branches together
    // so ownership and privacy authority can be audited without hidden steps.
    #[allow(clippy::too_many_lines)]
    pub(super) fn commit_privacy_candidate(&mut self, mut next: Library) -> Result<(), Response> {
        if let Some(error) = self.storage_guard() {
            return Err(error);
        }
        let old_locked: HashSet<_> =
            self.library.folders.iter().filter(|folder| folder.locked).map(|folder| folder.id).collect();
        let new_locked: HashSet<_> =
            next.folders.iter().filter(|folder| folder.locked).map(|folder| folder.id).collect();
        let previous: HashMap<_, _> = self
            .library
            .items
            .iter()
            .map(|item| (item.id, item.folder.is_some_and(|id| old_locked.contains(&id))))
            .collect();
        let mut ids = Vec::new();
        for item in &next.items {
            let private = item.folder.is_some_and(|id| new_locked.contains(&id));
            if previous.get(&item.id).is_some_and(|old| *old != private) {
                if item.is_external() {
                    return Err(Response::err(
                        ErrorCode::Invalid,
                        "Make a managed copy before using a private folder.",
                    ));
                }
                ids.push(item.id);
            }
        }
        if ids.is_empty() {
            if let Err(error) = self.commit_candidate(&next) {
                if error.replaced || self.persistence.recovery_required() {
                    return Err(self.quarantine_privacy(&next, &ids));
                }
                return Err(Response::err(
                    ErrorCode::Internal,
                    "Cannot save the folder change; the previous library was retained.",
                ));
            }
            self.library = next;
            return Ok(());
        }
        if let Some(error) = self.media_mutation_guard() {
            return Err(error);
        }
        if ids.iter().any(|id| self.optimizing_item(*id) || self.is_rotating(*id)) {
            return Err(Response::err(ErrorCode::Busy, BEING_CONVERTED));
        }
        if self.pending_property_copies != 0 || !self.reference_jobs_idle() || self.pending_imports != 0 {
            return Err(Response::err(
                ErrorCode::Busy,
                "Wait for imports and wallpaper changes to finish. The privacy change was not applied.",
            ));
        }
        let Some((control, owner)) = self.storage.conversion_owner() else {
            return Err(Response::err(ErrorCode::Internal, "Cannot verify the privacy relocation owner."));
        };
        // Flush older legitimate debounced edits before binding the journal to
        // the authoritative old manifest. A failed save never starts a move.
        if self.persistence_status().library_dirty && !self.persist_library_checked() {
            return Err(Response::err(ErrorCode::Internal, persistence::UNSAVED));
        }
        super::playlists::repair_assignments(&mut next, self.unlocked);
        let plan = match Plan::prepare(&self.paths, &self.library, &mut next, owner) {
            Ok(Some(plan)) => plan,
            Ok(None) => return Err(Response::err(ErrorCode::Internal, "Cannot verify the privacy relocation.")),
            Err(error) => {
                tracing::warn!(%error, "privacy relocation preflight refused");
                return Err(Response::err(
                    ErrorCode::Invalid,
                    "Cannot verify all privacy relocation files and destinations. No change was applied.",
                ));
            }
        };
        let ids = plan.ids();
        if self.engine.prepare_privacy_move(&ids).is_err() {
            return Err(Response::err(
                ErrorCode::Busy,
                "The privacy change was not applied. Switch away from affected wallpapers and retry when desktop pictures can be verified.",
            ));
        }
        // Preview files are expendable caches, never authoritative media.
        // Retire both old and destination cache names before committing so a
        // newly private item cannot leave a public thumbnail after a crash.
        for visibility in [Visibility::Public, Visibility::Private] {
            if thumb::discard_owned_many(&self.paths, visibility, &ids).is_err() {
                return Err(Response::err(
                    ErrorCode::Busy,
                    "Cannot verify privacy artwork cleanup. No change was applied.",
                ));
            }
        }
        for id in &ids {
            self.engine.forget(*id);
        }
        let prepared = match plan.begin(&control, &self.paths, &self.library, &next, owner) {
            Ok(prepared) => prepared,
            Err(error) => {
                tracing::warn!(%error.cause, "privacy relocation staging refused");
                if error.recovery {
                    return Err(self.quarantine_privacy(&next, &ids));
                }
                self.reapply();
                return Err(Response::err(
                    ErrorCode::Internal,
                    "Cannot move wallpaper files; the previous library was retained.",
                ));
            }
        };
        if let Err(error) =
            self.commit_candidate_checked(&next, || prepared.verify(&control, &self.paths, &self.library, &next, owner))
        {
            if error.replaced
                || self.persistence.recovery_required()
                || crate::media::privacy_transaction::recover(&control, &self.paths, &self.library, owner).is_err()
            {
                return Err(self.quarantine_privacy(&next, &ids));
            }
            self.reapply();
            return Err(Response::err(
                ErrorCode::Internal,
                "Cannot save the folder change; the previous library was retained.",
            ));
        }
        // No private-to-public final name is created before the verified new
        // manifest. If publication fails now, preserve stage/journal and block
        // every item-bearing projection until exact authoritative recovery.
        if crate::media::privacy_transaction::recover(&control, &self.paths, &next, owner).is_err() {
            return Err(self.quarantine_privacy(&next, &ids));
        }
        self.library = next;
        for id in ids {
            self.engine.forget(id);
        }
        Ok(())
    }

    pub fn move_to_folder(&mut self, ids: &[ItemId], folder: Option<FolderId>) -> Response {
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if folder.is_some_and(|id| !self.library.has_folder(id)) {
            return Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER);
        }
        let ids: HashSet<_> = ids.iter().copied().collect();
        let members: Vec<_> = self.library.items.iter().filter(|item| ids.contains(&item.id)).collect();
        if members.len() != ids.len() {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        }
        if !self.unlocked
            && (self.library.is_locked_folder(folder) || members.iter().any(|item| self.library.is_private(item)))
        {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        let mut next = self.library.clone();
        let mut moved = 0;
        for item in &mut next.items {
            if ids.contains(&item.id) {
                item.folder = folder;
                moved += 1;
            }
        }
        if let Err(error) = self.commit_privacy_candidate(next) {
            return error;
        }
        self.refresh_visibility();
        ok(&serde_json::json!({"moved": moved}))
    }

    pub fn delete_folder(&mut self, id: FolderId) -> Response {
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if !self.unlocked && self.library.is_locked_folder(Some(id)) {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        let mut next = self.library.clone();
        let Some(moved) = next.delete_folder(id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER);
        };
        if let Err(error) = self.commit_privacy_candidate(next) {
            return error;
        }
        self.refresh_visibility();
        ok(&serde_json::json!({"deleted": true, "moved": moved}))
    }

    pub fn set_folder_lock(&mut self, id: FolderId, locked: Option<bool>, hidden: Option<bool>) -> Response {
        if let Some(error) = self.staging_forbidden() {
            return error;
        }
        if let Some(error) = self.storage_guard() {
            return error;
        }
        let Some(folder) = self.library.folders.iter().find(|folder| folder.id == id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER);
        };
        let (was_locked, was_hidden) = (folder.locked, folder.hidden);
        let unlocking = locked == Some(false);
        let restyling = hidden.is_some_and(|hidden| hidden != was_hidden);
        if was_locked && !self.unlocked && (unlocking || restyling) {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        let mut next = self.library.clone();
        next.set_folder_flags(id, locked, hidden);
        if let Err(error) = self.commit_privacy_candidate(next) {
            return error;
        }
        if locked == Some(true) && !was_locked {
            self.lock();
        }
        self.refresh_visibility();
        ok(&serde_json::json!({"id":id.to_string(), "locked":locked,"hidden":hidden}))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proto::{ApplyTarget, FillMode};
    use uuid::Uuid;

    use super::*;
    use crate::model::{Assignment, ItemKind, LockAssignment};

    fn item(path: &str) -> Item {
        return Item {
            id: Uuid::new_v4(),
            kind: ItemKind::Image,
            path: path.to_string(),
            storage: crate::model::MediaStorage::Managed,
            media_revision: None,
            availability: crate::model::Availability::Unknown,
            title: "t".into(),
            added_at: jiff::Timestamp::UNIX_EPOCH,
            folder: None,
            mode: FillMode::Fill,
            modes: BTreeMap::new(),
            volume: 1.0,
            speed: 1.0,
            muted: true,
            still_time: 2.0,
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

    fn vault() -> (Library, Item, Item) {
        let mut library = Library::default();
        let id = library.create_folder("Vault".into());
        library.set_folder_flags(id, Some(true), None);
        let open = item("/open.png");
        let mut private = item("/private.png");
        private.folder = Some(id);
        library.items.extend([open.clone(), private.clone()]);
        return (library, open, private);
    }

    #[test]
    fn visibility_hides_private_items_and_hidden_locked_folders_only_while_locked() {
        let (mut library, open, private) = vault();
        let shown = |library: &Library, unlocked| {
            return visible_items(library, unlocked).iter().map(|item| item.id).collect::<Vec<_>>();
        };
        assert_eq!(shown(&library, false), vec![open.id]);
        assert_eq!(shown(&library, true), vec![open.id, private.id]);
        assert_eq!(visible_folders(&library, false).len(), 1);
        let id = library.folders[0].id;
        library.set_folder_flags(id, None, Some(true));
        assert!(visible_folders(&library, false).is_empty());
        assert_eq!(visible_folders(&library, true).len(), 1);
    }

    #[test]
    fn locked_session_denies_mutations_on_private_items_and_locked_folders() {
        let (library, open, private) = vault();
        let folder = library.folders[0].id.to_string();
        let (open, private) = (open.id.to_string(), private.id.to_string());
        let denied = [
            Request::LibraryRemove { ids: vec![open.clone(), private.clone()] },
            Request::LibraryMove { ids: vec![private.clone()], folder: None },
            Request::LibraryMove { ids: vec![open.clone()], folder: Some(folder.clone()) },
            Request::LibraryRename { id: private.clone(), title: "x".into() },
            Request::SetItem { item: private.clone(), volume: None, speed: None, muted: None, still_time: None },
            Request::SetGeometry { item: private.clone(), mode: FillMode::Fill, geometry: proto::Geometry::default() },
            Request::Apply { item: Some(private.clone()), target: ApplyTarget::Default, transition: None },
            Request::Optimize { id: private.clone() },
            Request::OptimizeCancel { id: private.clone() },
            Request::Rotate { id: private.clone(), turns: 1 },
            Request::ItemHotkey { item: private, combo: None, scope: proto::HotkeyScope::Desktop },
            Request::FolderIcon { id: folder.clone(), icon: None },
            Request::FolderRename { id: folder.clone(), name: "x".into() },
            Request::FolderDelete { id: folder.clone() },
        ];
        for request in denied {
            assert!(denies(&library, &request), "{request:?}");
        }
        let allowed = [
            Request::LibraryRemove { ids: vec![open.clone()] },
            Request::LibraryMove { ids: vec![open.clone()], folder: None },
            Request::Apply { item: Some(open.clone()), target: ApplyTarget::Default, transition: None },
            Request::Apply { item: None, target: ApplyTarget::Default, transition: None },
            Request::SetItem { item: open, volume: None, speed: None, muted: None, still_time: None },
            Request::FolderCreate { name: "x".into() },
            Request::Status,
            Request::Lock,
        ];
        for request in allowed {
            assert!(!denies(&library, &request), "{request:?}");
        }
    }

    fn private_library() -> (Library, ItemId, ItemId, ItemId) {
        let mut library = Library::default();
        let vault = library.create_folder("Vault".into());
        library.set_folder_flags(vault, Some(true), None);
        let (open, mut hidden, spare) = (item("/open.png"), item("/hidden.png"), item("/spare.png"));
        hidden.folder = Some(vault);
        let ids = (open.id, hidden.id, spare.id);
        library.items.extend([open, hidden, spare]);
        return (library, ids.0, ids.1, ids.2);
    }

    #[test]
    fn items_are_private_only_in_locked_folders() {
        let (mut library, open, hidden, _) = private_library();
        assert!(library.is_private_id(hidden));
        assert!(!library.is_private_id(open));
        assert!(!library.is_private_id(Uuid::new_v4()));
        let vault = library.folders[0].id;
        library.set_folder_flags(vault, Some(false), None);
        assert!(!library.is_private_id(hidden));
        assert!(!library.set_folder_flags(Uuid::new_v4(), Some(true), None));
    }

    #[test]
    fn remember_records_only_non_private_items() {
        let (mut library, open, hidden, _) = private_library();
        library.remember(None, Some(hidden));
        library.remember(Some("S"), Some(hidden));
        assert!(library.placement.safe_default.is_none());
        assert!(library.placement.safe.is_empty());
        library.remember(None, Some(open));
        library.remember(Some("S"), Some(open));
        library.remember(Some("S"), None);
        assert_eq!(library.placement.safe_default, Some(open));
        assert_eq!(library.placement.safe.get("S"), Some(&open));
    }

    #[test]
    fn resolve_substitutes_private_items_only_when_hidden() {
        let (mut library, open, hidden, spare) = private_library();
        library.placement.default.item = Some(hidden);
        library.placement.safe_default = Some(spare);
        assert_eq!(library.resolve(Some("S"), true), Some(hidden));
        assert_eq!(library.resolve(Some("S"), false), Some(spare));
        assert_eq!(library.resolve(None, false), Some(spare));
        library.placement.spaces.insert("S".into(), Assignment { item: Some(hidden), ..Assignment::default() });
        library.placement.safe.insert("S".into(), open);
        assert_eq!(library.resolve(Some("S"), false), Some(open));
        assert_eq!(library.resolve(Some("T"), false), Some(spare));
        library.placement.spaces.insert("S".into(), Assignment { item: Some(spare), ..Assignment::default() });
        assert_eq!(library.resolve(Some("S"), false), Some(spare));
    }

    #[test]
    fn replacement_falls_back_to_first_public_playable_item_then_nothing() {
        let (mut library, open, hidden, _) = private_library();
        library.placement.default.item = Some(hidden);
        assert_eq!(library.resolve(None, false), Some(open));
        library.placement.safe_default = Some(hidden);
        assert_eq!(library.resolve(None, false), Some(open));
        library.placement.safe_default = Some(Uuid::new_v4());
        assert_eq!(library.resolve(None, false), Some(open));
        assert!(!library.blanked("S"));
        library.items.retain(|item| item.id == hidden);
        assert_eq!(library.resolve(None, false), None);
        assert_eq!(library.resolve(None, true), Some(hidden));
        assert!(library.blanked("S"));
        library.placement.default.item = None;
        assert!(!library.blanked("S"));
    }

    #[test]
    fn unavailable_timer_reference_temporarily_shows_remaining_member_without_mutating_cursor() {
        use crate::model::{
            Availability, FileTime, MediaStorage, PlaylistEdit, PlaylistSchedule, SourceFingerprint, SourceIdentity,
        };
        let mut linked = item("/linked.png");
        linked.storage = MediaStorage::ExternalReference {
            fingerprint: SourceFingerprint {
                identity: SourceIdentity { device: 1, inode: 42, birth: None },
                size: 1,
                modified: FileTime { seconds: 1, nanoseconds: 1 },
            },
        };
        linked.availability = Availability::Unavailable;
        let fallback = item("/managed.png");
        let (linked_id, fallback_id) = (linked.id, fallback.id);
        let mut library = Library { items: vec![linked, fallback], ..Library::default() };
        let list = library
            .create_playlist(PlaylistEdit {
                name: Some("Timer".into()),
                items: Some(vec![linked_id, fallback_id]),
                ..PlaylistEdit::default()
            })
            .unwrap();
        library.placement.default = Assignment { item: Some(linked_id), playlist: Some(list), ..Assignment::default() };
        let raw = library.placement.clone();
        assert_eq!(library.resolve(None, true), Some(linked_id));
        assert_eq!(library.effective_wallpaper(None, true, true), Some(fallback_id));
        assert_eq!(library.effective_wallpaper(None, false, false), Some(fallback_id), "public timer");
        assert_eq!(library.placement, raw);
        library.items[0].availability = Availability::Available;
        assert_eq!(library.effective_wallpaper(None, true, true), Some(linked_id), "same source returns");
        library.items[0].availability = Availability::Unavailable;
        for schedule in [
            PlaylistSchedule::Manual,
            PlaylistSchedule::Daily { slots: Vec::new() },
            PlaylistSchedule::Weekly { days: [None; 7] },
        ] {
            library.playlist_mut(list).unwrap().schedule = schedule;
            assert_eq!(library.effective_wallpaper(None, true, true), None, "non-timer mode");
        }
        library.playlist_mut(list).unwrap().schedule = PlaylistSchedule::Timer;
        library.playlist_mut(list).unwrap().auto_rotate = false;
        assert_eq!(library.effective_wallpaper(None, true, true), None, "disabled timer");
        library.playlist_mut(list).unwrap().auto_rotate = true;
        let vault = library.create_folder("Private".into());
        library.set_folder_flags(vault, Some(true), Some(true));
        library.move_items(&[fallback_id], Some(vault));
        assert_eq!(
            library.effective_wallpaper(None, true, false),
            None,
            "sealed timer even when desktop reveal is allowed"
        );
        assert_eq!(library.effective_wallpaper(None, false, false), None);
        assert_eq!(library.effective_wallpaper(None, true, true), Some(fallback_id));
        assert_eq!(library.placement, raw);
        library
            .placement
            .spaces
            .insert("S".into(), Assignment { item: None, playlist: Some(list), ..Assignment::default() });
        assert_eq!(library.effective_wallpaper(Some("S"), true, true), None, "explicit empty Space never inherits");
    }

    #[test]
    fn verified_legacy_origin_refuses_raw_empty_wildcard_and_historical_case_alias_without_mutating() {
        let global = item("/global.png");
        let scoped = item("/scope.png");
        let (global_id, scoped_id) = (global.id, scoped.id);
        let mut library = Library { items: vec![global, scoped], ..Library::default() };
        library.placement.default.item = Some(global_id);
        let lower = "abcdef01-2345-4321-9876-abcdef012345";
        let upper = lower.to_ascii_uppercase();
        let assignment = Assignment { item: Some(scoped_id), ..Assignment::default() };
        for raw in ["", "*", "Main"] {
            library.placement.spaces.insert(raw.into(), assignment.clone());
        }
        library.placement.spaces.insert(upper.clone(), assignment);
        let before = library.placement.clone();
        assert_eq!(library.effective_wallpaper_for_verified_legacy(Some(&upper), true, true), Some(scoped_id));
        for raw in [None, Some(lower), Some(""), Some("*"), Some("Main")] {
            assert_eq!(library.effective_wallpaper_for_verified_legacy(raw, true, true), Some(global_id));
        }
        assert_eq!(library.placement, before);
        library.placement.spaces.insert(lower.into(), Assignment { item: Some(global_id), ..Assignment::default() });
        let ambiguous = library.placement.clone();
        for raw in [Some(lower), Some(upper.as_str())] {
            assert_eq!(library.raw_assignment_for_verified_legacy(raw).1, None);
            assert_eq!(library.effective_wallpaper_for_verified_legacy(raw, true, true), Some(global_id));
        }
        assert_eq!(library.placement, ambiguous);
    }

    #[test]
    fn protected_active_raw_origin_masks_even_public_cursor_or_unsupported_empty_playlist() {
        use crate::model::PlaylistEdit;
        let (mut library, public, private) = vault();
        let raw = "abcdef01-2345-4321-9876-abcdef012345";
        library.placement.default.item = Some(public.id);
        assert!(!library.verified_legacy_protected(None, false));
        library.placement.spaces.insert(raw.into(), Assignment { item: Some(private.id), ..Assignment::default() });
        assert!(library.verified_legacy_protected(Some(raw), false));
        assert!(!library.verified_legacy_protected(Some(raw), true));
        assert!(!library.verified_legacy_protected(None, false));
        let mixed = library
            .create_playlist(PlaylistEdit {
                name: Some("fixture".into()),
                items: Some(vec![public.id, private.id]),
                ..Default::default()
            })
            .unwrap();
        for cursor in [Some(public.id), None] {
            library
                .placement
                .spaces
                .insert(raw.into(), Assignment { item: cursor, playlist: Some(mixed), ..Default::default() });
            assert!(library.verified_legacy_protected(Some(raw), false));
            assert!(!library.verified_legacy_protected(Some(raw), true));
        }
        let legacy = library.placement.clone();
        assert_eq!(library.raw_assignment_for_verified_legacy(Some(raw)).0.item, None);
        assert_eq!(library.effective_wallpaper_for_verified_legacy(Some(raw), true, true), None);
        assert_eq!(library.placement, legacy);
    }

    #[test]
    fn unavailable_local_lock_preview_never_selects_or_blanks_native_desktop() {
        let mut unavailable = item("/missing.png");
        unavailable.availability = crate::model::Availability::Unavailable;
        let open = item("/open.png");
        let (hidden, available) = (unavailable.id, open.id);
        let mut library = Library { items: vec![unavailable, open], ..Library::default() };
        library.placement.lock = Some(LockAssignment { item: hidden, time: 0.0 });
        assert!(!library.blanked("S"), "local-only missing preview is not a desktop assignment");
        library.placement.default.item = Some(available);
        assert!(!library.blanked("S"), "valid desktop fallback is retained");
        assert!(!library.blanked("another"));
        library.placement.default.item = None;
        library.placement.lock = None;
        assert!(!library.blanked("S"), "nothing assigned is not a stale unavailable takeover");
    }

    #[test]
    fn replacement_skips_unplayable_items_and_forgotten_history() {
        let (mut library, open, hidden, spare) = private_library();
        library.placement.default.item = Some(hidden);
        library.items[0].playable = false;
        assert_eq!(library.resolve(None, false), Some(spare));
        library.placement.safe_default = Some(spare);
        library.placement.safe.insert("S".into(), open);
        library.forget_safe(&[spare]);
        assert!(library.placement.safe_default.is_none());
        assert_eq!(library.placement.safe.get("S"), Some(&open));
        library.forget_safe(&[open]);
        assert!(library.placement.safe.is_empty());
    }

    fn hiding(hide_desktop: bool) -> Privacy {
        return Privacy { hide_desktop, ..Privacy::default() };
    }

    #[test]
    fn locking_keeps_private_wallpapers_on_the_desktop_by_default() {
        assert!(!Privacy::default().hide_desktop);
        assert!(reveals_desktop(false, &Privacy::default()));
        assert!(reveals_desktop(true, &hiding(true)));
        assert!(!reveals_desktop(false, &hiding(true)));
        let (mut library, open, hidden, _) = private_library();
        library.placement.default.item = Some(hidden);
        library.placement.safe_default = Some(open);
        let shown = |privacy: &Privacy| library.resolve(Some("S"), reveals_desktop(false, privacy));
        assert_eq!(shown(&Privacy::default()), Some(hidden));
        assert_eq!(shown(&hiding(true)), Some(open));
    }

    #[test]
    fn menu_title_never_names_a_private_wallpaper_while_locked() {
        let (mut library, open, hidden, _) = private_library();
        library.items.iter_mut().for_each(|item| item.title = item.path.clone());
        library.placement.default.item = Some(hidden);
        library.placement.safe_default = Some(open);
        assert_eq!(menu_title(&library, None, false, &Privacy::default()), Some(Title::Private));
        assert_eq!(menu_title(&library, None, false, &hiding(true)), Some(Title::Name("/open.png".into())));
        assert_eq!(menu_title(&library, None, true, &Privacy::default()), Some(Title::Name("/hidden.png".into())));
        library.placement.default.item = Some(open);
        assert_eq!(menu_title(&library, None, false, &Privacy::default()), Some(Title::Name("/open.png".into())));
        library.placement.spaces.insert("S".into(), Assignment { item: Some(hidden), ..Assignment::default() });
        assert_eq!(menu_title(&library, Some("S"), false, &Privacy::default()), Some(Title::Private));
        assert_eq!(menu_title(&library, Some("T"), false, &Privacy::default()), Some(Title::Name("/open.png".into())));
        library.placement.default.item = None;
        assert_eq!(menu_title(&library, None, false, &Privacy::default()), None);
    }

    #[test]
    fn rotation_holds_a_private_wallpaper_only_while_it_stays_on_a_locked_desktop() {
        let (mut library, open, hidden, _) = private_library();
        library.placement.default.item = Some(hidden);
        assert!(holds_private(&library, false, &Privacy::default()));
        assert!(!holds_private(&library, true, &Privacy::default()));
        assert!(!holds_private(&library, false, &hiding(true)));
        library.placement.default.item = Some(open);
        assert!(!holds_private(&library, false, &Privacy::default()));
    }

    #[test]
    fn hide_desktop_patches_and_defaults_for_older_settings() {
        let settings: crate::model::Settings =
            serde_json::from_str(r#"{"privacy":{"lock_on_idle":true}}"#).expect("older settings");
        assert!(!settings.privacy.hide_desktop);
        let mut settings = settings;
        crate::model::apply_patch(&mut settings, &serde_json::json!({ "privacy": { "hide_desktop": true } }))
            .expect("patch");
        assert!(settings.privacy.hide_desktop);
        assert!(settings.privacy.lock_on_idle);
    }

    #[test]
    fn folder_items_lists_members() {
        let (library, _, hidden, _) = private_library();
        assert_eq!(library.folder_items(library.folders[0].id), vec![hidden]);
    }

    #[test]
    fn visibility_follows_the_containing_folder() {
        let (library, open, hidden, _) = private_library();
        let find = |id: ItemId| library.items.iter().find(|item| item.id == id).expect("item");
        assert_eq!(library.visibility(find(open)), Visibility::Public);
        assert_eq!(library.visibility(find(hidden)), Visibility::Private);
    }
}

#[cfg(test)]
#[path = "privacy_disabled_lock_stress.rs"]
mod privacy_disabled_lock_stress;
