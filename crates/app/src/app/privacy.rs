use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use proto::{ErrorCode, Request, Response};
use serde::Serialize;

use super::{App, BEING_CONVERTED, LOCKED, NO_SUCH_FOLDER, ok};
use crate::engine::still;
use crate::media::thumb;
use crate::model::{Folder, FolderId, Item, ItemId, Library, LockAssignment, PlaylistId, Privacy};
use crate::paths::{DirKind, Paths, Visibility};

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
            || self.resolve(Some(space), false).is_some_and(|id| self.playable_item(Some(id)).is_none())
            // An explicit but unavailable Lock image with no valid desktop
            // fallback must not retain an obsolete system still.
            || (self.placement.lock.is_some_and(|lock| self.playable_item(Some(lock.item)).is_none())
                && self.playable_item(self.resolve(Some(space), false)).is_none());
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

pub fn menu_title(library: &Library, space: Option<&str>, unlocked: bool, privacy: &Privacy) -> Option<Title> {
    let reveal = reveals_desktop(unlocked, privacy);
    let id = library.resolve(space, reveal)?;
    if !unlocked && library.is_private_id(id) {
        return Some(Title::Private);
    }
    return library.items.iter().find(|item| item.id == id).map(|item| Title::Name(item.title.clone()));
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
        | Request::Apply { item: Some(id), .. }
        | Request::ApplyBoth { item: id, .. } => item(id),
        Request::FolderRename { id, .. } | Request::FolderDelete { id } | Request::FolderIcon { id, .. } => folder(id),
        _ => false,
    };
}

fn exclusive_rename(from: &Path, to: &Path) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes()).map_err(io::Error::other)?;
    let to = CString::new(to.as_os_str().as_bytes()).map_err(io::Error::other)?;
    // SAFETY: both paths are NUL-terminated, and RENAME_EXCL never clobbers a destination.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn relocation_paths(paths: &Paths, item: &Item, to: Visibility) -> io::Result<(PathBuf, PathBuf)> {
    let from = paths.managed_item_path(item, to.opposite())?;
    // A privacy move must not enter with an inaccessible/aliased cache
    // directory, where old public previews could not be retired safely.
    for visibility in [Visibility::Public, Visibility::Private] {
        paths.owned_cache_dir(DirKind::Thumbs, visibility)?;
        paths.owned_cache_dir(DirKind::Stills, visibility)?;
    }
    let root = paths.dir_for(DirKind::Wallpapers, to);
    let metadata = fs::symlink_metadata(&root)?;
    if !metadata.is_dir() || metadata.mode() & 0o777 != 0o700 || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other("Invalid managed destination directory."));
    }
    let target =
        root.canonicalize()?.join(from.file_name().ok_or_else(|| io::Error::other("Wallpaper has no filename."))?);
    match fs::symlink_metadata(&target) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((from, target)),
        Ok(_) => Err(io::Error::new(io::ErrorKind::AlreadyExists, "Managed destination already exists.")),
        Err(error) => Err(error),
    }
}

fn relocate(paths: &Paths, item: &mut Item, to: Visibility, lock: Option<LockAssignment>) -> io::Result<()> {
    let (from, target) = relocation_paths(paths, item, to)?;
    let lock_time = lock.filter(|lock| lock.item == item.id).map(|lock| lock.time);
    let keys = still::relocation_cache_keys(paths, item, to.opposite(), lock_time)?;
    exclusive_rename(&from, &target)?;
    move_thumb(paths, item.id, to);
    drop_stills(paths, &keys, to.opposite());
    item.path = target.to_string_lossy().into_owned();
    Ok(())
}

fn relocate_many(
    paths: &Paths,
    items: &mut [Item],
    ids: &[ItemId],
    to: Visibility,
    lock: Option<LockAssignment>,
) -> io::Result<()> {
    // Fail the whole batch before touching media if any row is not a verified
    // managed UUID, or if any destination is already occupied.
    for id in ids {
        if let Some(item) = items.iter().find(|item| item.id == *id) {
            relocation_paths(paths, item, to)?;
        }
    }
    let mut moved: Vec<ItemId> = Vec::new();
    for id in ids {
        let Some(item) = items.iter_mut().find(|item| item.id == *id) else {
            continue;
        };
        if let Err(error) = relocate(paths, item, to, lock) {
            for done in moved {
                if let Some(item) = items.iter_mut().find(|item| item.id == done) {
                    let _ = relocate(paths, item, to.opposite(), lock);
                }
            }
            return Err(error);
        }
        moved.push(*id);
    }
    return Ok(());
}

fn move_thumb(paths: &Paths, id: ItemId, to: Visibility) {
    let (Ok(from), Ok(dest)) =
        (paths.owned_cache_dir(DirKind::Thumbs, to.opposite()), paths.owned_cache_dir(DirKind::Thumbs, to))
    else {
        return;
    };
    let source = thumb::file(&from, id);
    if fs::symlink_metadata(&source).is_err() {
        return;
    }
    if fs::rename(&source, thumb::file(&dest, id)).is_err() {
        let _ = fs::remove_file(&source);
    }
}

fn drop_stills(paths: &Paths, keys: &[String], from: Visibility) {
    let Ok(dir) = paths.owned_cache_dir(DirKind::Stills, from) else { return };
    for key in keys {
        let _ = fs::remove_file(still::cache_file(&dir, key));
    }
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
    }

    fn relocate(&mut self, items: &[ItemId], to: Visibility) -> Result<(), Response> {
        if items.is_empty() {
            return Ok(());
        }
        if let Some(error) = self.media_mutation_guard() {
            return Err(error);
        }
        if self.library.items.iter().any(|item| items.contains(&item.id) && item.is_external()) {
            return Err(Response::err(ErrorCode::Invalid, "Make a managed copy before using a private folder."));
        }
        if self
            .library
            .items
            .iter()
            .any(|item| items.contains(&item.id) && self.paths.managed_item_path(item, to.opposite()).is_err())
        {
            return Err(Response::err(ErrorCode::Invalid, "Wallpaper is not at its verified managed path."));
        }
        if items.iter().any(|item| self.optimizing_item(*item) || self.is_rotating(*item)) {
            return Err(Response::err(ErrorCode::Busy, BEING_CONVERTED));
        }
        let lock = self.library.placement.lock;
        if let Err(error) = relocate_many(&self.paths, &mut self.library.items, items, to, lock) {
            tracing::warn!(%error,"cannot relocate managed media");
            self.reapply();
            return Err(Response::err(ErrorCode::Internal, "Cannot move managed wallpaper files."));
        }
        for item in items {
            self.engine.rehome(*item, &self.library);
        }
        return Ok(());
    }

    pub fn move_to_folder(&mut self, ids: &[ItemId], folder: Option<FolderId>) -> Response {
        let moved = match self.put_in_folder(ids, folder) {
            Ok(moved) => moved,
            Err(response) => return response,
        };
        self.persist_library();
        self.refresh_visibility();
        return ok(&serde_json::json!({ "moved": moved }));
    }

    pub fn put_in_folder(&mut self, ids: &[ItemId], folder: Option<FolderId>) -> Result<usize, Response> {
        if let Some(error) = self.storage_guard() {
            return Err(error);
        }
        let to = Visibility::from(self.library.is_locked_folder(folder));
        let changing: Vec<ItemId> = self
            .library
            .items
            .iter()
            .filter(|item| ids.contains(&item.id) && self.library.visibility(item) != to)
            .map(|item| item.id)
            .collect();
        self.relocate(&changing, to)?;
        return Ok(self.library.move_items(ids, folder));
    }

    pub fn delete_folder(&mut self, id: FolderId) -> Response {
        if let Some(error) = self.storage_guard() {
            return error;
        }
        if !self.library.has_folder(id) {
            return Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER);
        }
        if self.library.is_locked_folder(Some(id))
            && let Err(response) = self.relocate(&self.library.folder_items(id), Visibility::Public)
        {
            return response;
        }
        let Some(moved) = self.library.delete_folder(id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER);
        };
        self.persist_library();
        self.refresh_visibility();
        return ok(&serde_json::json!({ "deleted": true, "moved": moved }));
    }

    pub fn set_folder_lock(&mut self, id: FolderId, locked: Option<bool>, hidden: Option<bool>) -> Response {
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
        if let Some(to_private) = locked.filter(|locked| *locked != was_locked) {
            let members = self.library.folder_items(id);
            if let Err(response) = self.relocate(&members, Visibility::from(to_private)) {
                return response;
            }
        }
        self.library.set_folder_flags(id, locked, hidden);
        self.persist_library();
        if locked == Some(true) && !was_locked {
            self.lock();
        }
        self.refresh_visibility();
        return ok(&serde_json::json!({ "id": id.to_string(), "locked": locked, "hidden": hidden }));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proto::{ApplyTarget, FillMode};
    use uuid::Uuid;

    use super::*;
    use crate::model::{Assignment, ItemKind};

    fn item(path: &str) -> Item {
        return Item {
            id: Uuid::new_v4(),
            kind: ItemKind::Image,
            path: path.to_string(),
            storage: crate::model::MediaStorage::Managed,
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

    fn setup() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::at(dir.path().join("data"));
        paths.ensure().expect("ensure");
        return (dir, paths);
    }

    fn stored(paths: &Paths, name: &str) -> Item {
        let mut entry = item("");
        let path = paths.wallpapers_dir().join(format!("{}.png", entry.id));
        fs::write(&path, name.as_bytes()).expect("media");
        entry.path = path.to_string_lossy().into_owned();
        entry
    }

    #[test]
    fn relocate_moves_media_and_thumb_there_and_back() {
        let (_guard, paths) = setup();
        let mut entry = stored(&paths, "a.png");
        let thumb_public = thumb::file(&paths.thumbs_dir(), entry.id);
        fs::write(&thumb_public, b"thumb").expect("thumb");

        let public = PathBuf::from(&entry.path);
        let private = paths.dir_for(DirKind::Wallpapers, Visibility::Private).join(public.file_name().unwrap());
        relocate(&paths, &mut entry, Visibility::Private, None).expect("lock");
        assert_eq!(Path::new(&entry.path), private.canonicalize().unwrap());
        assert_eq!(fs::read(&private).expect("moved"), b"a.png");
        assert!(!public.exists());
        assert!(!thumb_public.exists());
        assert_eq!(
            fs::read(thumb::file(&paths.dir_for(DirKind::Thumbs, Visibility::Private), entry.id)).expect("thumb"),
            b"thumb"
        );

        relocate(&paths, &mut entry, Visibility::Public, None).expect("unlock");
        assert_eq!(Path::new(&entry.path), public.canonicalize().unwrap());
        assert!(public.exists());
        assert!(!private.exists());
        assert!(thumb_public.exists());
        assert!(!thumb::file(&paths.dir_for(DirKind::Thumbs, Visibility::Private), entry.id).exists());
    }

    #[test]
    fn relocate_drops_known_stills_from_the_old_cache() {
        let (_guard, paths) = setup();
        let mut entry = stored(&paths, "b.png");
        let mtime = still::mtime_secs(&entry.path);
        let lock = LockAssignment { item: entry.id, time: 7.0 };
        let mut affected = Vec::new();
        let mut unrelated = Vec::new();
        for (index, time) in [entry.still_time, lock.time, 9.0].into_iter().enumerate() {
            let legacy = still::cache_key(&entry.path, mtime, f64::from(time));
            let current =
                still::item_cache_key(&paths, &entry, Visibility::Public, f64::from(time)).expect("owned key");
            assert_ne!(legacy, current);
            for key in [legacy, current] {
                let file = still::cache_file(&paths.stills_dir(), &key);
                fs::write(&file, b"png").expect("still");
                if index == 2 {
                    unrelated.push(file);
                } else {
                    affected.push(file);
                }
            }
        }
        relocate(&paths, &mut entry, Visibility::Private, Some(lock)).expect("lock");
        assert!(affected.iter().all(|file| !file.exists()));
        assert!(unrelated.iter().all(|file| file.exists()));
    }

    #[test]
    fn relocate_refuses_missing_or_nonowned_media_without_changing_metadata() {
        let (_guard, paths) = setup();
        let mut entry = item(&paths.wallpapers_dir().join("gone.png").to_string_lossy());
        let original = entry.path.clone();
        assert!(relocate(&paths, &mut entry, Visibility::Private, None).is_err());
        assert_eq!(entry.path, original);
    }

    #[test]
    fn relocate_many_rolls_back_when_one_move_fails() {
        let (_guard, paths) = setup();
        let first = stored(&paths, "c.png");
        let second = stored(&paths, "d.png");
        let blocker =
            paths.dir_for(DirKind::Wallpapers, Visibility::Private).join(Path::new(&second.path).file_name().unwrap());
        fs::create_dir(&blocker).expect("blocker");
        let (first_path, second_path) = (first.path.clone(), second.path.clone());
        let ids = [first.id, second.id];
        let mut items = vec![first, second];

        assert!(relocate_many(&paths, &mut items, &ids, Visibility::Private, None).is_err());
        assert_eq!(items[0].path, first_path);
        assert_eq!(items[1].path, second_path);
        assert!(PathBuf::from(&first_path).exists());
        assert!(PathBuf::from(&second_path).exists());
        assert!(
            !paths
                .dir_for(DirKind::Wallpapers, Visibility::Private)
                .join(Path::new(&first_path).file_name().unwrap())
                .exists()
        );
    }

    #[test]
    fn relocate_many_moves_every_listed_item() {
        let (_guard, paths) = setup();
        let first = stored(&paths, "e.png");
        let second = stored(&paths, "f.png");
        let untouched = stored(&paths, "g.png");
        let ids = [first.id, second.id];
        let untouched_path = PathBuf::from(&untouched.path);
        let mut items = vec![first, second, untouched];
        relocate_many(&paths, &mut items, &ids, Visibility::Private, None).expect("lock");
        let private = paths.dir_for(DirKind::Wallpapers, Visibility::Private).canonicalize().unwrap();
        for entry in &items[..2] {
            assert!(Path::new(&entry.path).starts_with(&private));
            assert!(Path::new(&entry.path).exists());
        }
        assert!(untouched_path.exists());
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
    fn unavailable_explicit_lock_without_desktop_requests_safe_revert() {
        let mut unavailable = item("/missing.png");
        unavailable.availability = crate::model::Availability::Unavailable;
        let open = item("/open.png");
        let (hidden, available) = (unavailable.id, open.id);
        let mut library = Library { items: vec![unavailable, open], ..Library::default() };
        library.placement.lock = Some(LockAssignment { item: hidden, time: 0.0 });
        assert!(library.blanked("S"), "lock-only source disappeared");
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
