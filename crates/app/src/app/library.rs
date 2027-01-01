use std::fs;
use std::io;
use std::path::PathBuf;

use proto::{ErrorCode, FillMode, Request, Response};
use uuid::Uuid;

use crate::engine::still;
use crate::i18n;
use crate::media::{optimize, thumb};
use crate::model::{FolderId, IMAGE_PREFIX, Icon, Item, ItemId, ItemKind, LockAssignment};
use crate::paths::{DirKind, Paths, Visibility};
use crate::platform::hotkeys::Owner;

use super::route::{ok, parse_folder, parse_item};
use super::{App, LOCKED, NO_SUCH_FOLDER, NO_SUCH_ITEM};

const ICON_PX: usize = 128;
const INVALID_ICON: &str = i18n::key("icon must be symbol:<name> or image:<file>.png");
const INVALID_COLOR: &str = i18n::key("color must be a tag name or a #RRGGBB hex value");
const NO_SUCH_ICON: &str = i18n::key("no such icon image");

fn discard_media(paths: &Paths, item: &Item) {
    if item.kind == ItemKind::Web {
        crate::engine::page::remove_data_store(item.id);
    }
    if item.kind == ItemKind::Scene {
        crate::engine::scene::remove_storage(std::path::Path::new(&item.path));
    }
    let file = std::path::Path::new(&item.path);
    let managed = [Visibility::Public, Visibility::Private]
        .into_iter()
        .any(|visibility| {
            file.parent() == Some(paths.dir_for(DirKind::Wallpapers, visibility).as_path())
        });
    if managed {
        remove_quietly(file);
    }
    for visibility in [Visibility::Public, Visibility::Private] {
        remove_quietly(&thumb::file(
            &paths.dir_for(DirKind::Thumbs, visibility),
            item.id,
        ));
    }
}

fn remove_quietly(path: &std::path::Path) {
    let removed = if path.is_dir() && !path.is_symlink() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match removed {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot delete removed wallpaper file");
        }
    }
}

fn relocate(
    paths: &Paths,
    item: &mut Item,
    to: Visibility,
    lock: Option<LockAssignment>,
) -> io::Result<()> {
    let from = PathBuf::from(&item.path);
    let Some(name) = from.file_name() else {
        return Err(io::Error::other("item has no file name"));
    };
    let target = paths.dir_for(DirKind::Wallpapers, to).join(name);
    let mtime = still::mtime_secs(&item.path);
    if from != target {
        match fs::rename(&from, &target) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    move_thumb(paths, item.id, to);
    let times = lock
        .filter(|lock| lock.item == item.id)
        .map(|lock| lock.time);
    drop_stills(paths, item, mtime, times, to.opposite());
    item.path = target.to_string_lossy().into_owned();
    return Ok(());
}

fn relocate_many(
    paths: &Paths,
    items: &mut [Item],
    ids: &[ItemId],
    to: Visibility,
    lock: Option<LockAssignment>,
) -> io::Result<()> {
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
    let source = thumb::file(&paths.dir_for(DirKind::Thumbs, to.opposite()), id);
    if !source.exists() {
        return;
    }
    if fs::rename(
        &source,
        thumb::file(&paths.dir_for(DirKind::Thumbs, to), id),
    )
    .is_err()
    {
        let _ = fs::remove_file(&source);
    }
}

fn drop_stills(paths: &Paths, item: &Item, mtime: i64, lock_time: Option<f32>, from: Visibility) {
    let dir = paths.dir_for(DirKind::Stills, from);
    for time in std::iter::once(item.still_time).chain(lock_time) {
        let key = still::cache_key(&item.path, mtime, f64::from(time));
        let _ = fs::remove_file(still::cache_file(&dir, &key));
    }
}

impl App {
    pub fn create_folder(
        &mut self,
        name: String,
        item: Option<ItemId>,
        private: Option<bool>,
    ) -> Uuid {
        let id = self.library.create_folder(name);
        if let Some(hidden) = private {
            self.library.set_folder_flags(id, Some(true), Some(hidden));
        }
        self.persist_library();
        if let Some(item) = item
            && (private.is_none() || self.unlocked)
        {
            let _ = self.move_to_folder(&[item], Some(id));
        }
        if private.is_some() {
            self.refresh_visibility();
        }
        return id;
    }

    pub(super) fn style_folder(
        &mut self,
        id: FolderId,
        icon: Option<&str>,
        color: Option<&str>,
    ) -> Response {
        let Some(folder) = self.library.folder(id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER);
        };
        if folder.locked && !self.unlocked {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        let icon = match icon {
            None => folder.icon.clone(),
            Some("") => None,
            Some(value) => match Icon::parse(value) {
                None => return Response::err(ErrorCode::Invalid, INVALID_ICON),
                Some(Icon::Image(file)) if !self.paths.icons_dir().join(file).is_file() => {
                    return Response::err(ErrorCode::NotFound, NO_SUCH_ICON);
                }
                Some(_) => Some(value.to_string()),
            },
        };
        let color = match color {
            None => folder.color.clone(),
            Some("") => None,
            Some(value) => match crate::model::parse_color(value) {
                None => return Response::err(ErrorCode::Invalid, INVALID_COLOR),
                some => some,
            },
        };
        let body = serde_json::json!({ "id": id.to_string(), "icon": icon, "color": color });
        self.library.style_folder(id, icon, color);
        self.persist_library();
        return ok(&body);
    }

    pub fn import_icon(&self, path: &std::path::Path) -> Result<String, String> {
        let file = format!("{}.png", Uuid::new_v4());
        crate::media::orient::write_png(path, &self.paths.icons_dir().join(&file), ICON_PX)?;
        crate::ui::changed();
        return Ok(format!("{IMAGE_PREFIX}{file}"));
    }

    pub fn custom_icons(&self) -> Vec<String> {
        let mut files: Vec<(std::time::SystemTime, String)> =
            std::fs::read_dir(self.paths.icons_dir())
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let value = format!("{IMAGE_PREFIX}{}", entry.file_name().to_string_lossy());
                    Icon::parse(&value)?;
                    let modified = entry.metadata().and_then(|meta| meta.modified()).ok()?;
                    return Some((modified, value));
                })
                .collect();
        files.sort();
        return files.into_iter().map(|(_, value)| value).collect();
    }

    pub fn remove_icon(&mut self, icon: &str) -> Response {
        let Some(Icon::Image(file)) = Icon::parse(icon) else {
            return Response::err(ErrorCode::Invalid, INVALID_ICON);
        };
        let path = self.paths.icons_dir().join(file);
        if !path.is_file() {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ICON);
        }
        if !self.unlocked
            && self
                .library
                .folders
                .iter()
                .any(|folder| folder.locked && folder.icon.as_deref() == Some(icon))
        {
            return Response::err(ErrorCode::Locked, LOCKED);
        }
        remove_quietly(&path);
        let cleared = self.library.drop_icon(icon);
        if cleared > 0 {
            self.persist_library();
        } else {
            crate::ui::changed();
        }
        return ok(&serde_json::json!({ "removed": icon, "cleared": cleared }));
    }

    pub fn reset_item(&mut self, id: ItemId) -> Response {
        let (volume, speed) = (self.settings.volume, self.settings.speed);
        let Some(entry) = self.library.item_mut(id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        };
        entry.volume = volume;
        entry.speed = speed;
        entry.muted = true;
        entry.mode = FillMode::Fill;
        entry.modes.clear();
        self.save_and_reapply();
        return ok(&serde_json::json!({ "item": id.to_string() }));
    }

    pub(super) fn set_item(
        &mut self,
        item: &str,
        volume: Option<f32>,
        speed: Option<f32>,
        muted: Option<bool>,
        still_time: Option<f32>,
    ) -> Result<Response, Response> {
        let id = self.edit_item(item, volume, speed, muted, still_time)?;
        self.save_and_reapply();
        return Ok(ok(&serde_json::json!({ "item": id.to_string() })));
    }

    fn edit_item(
        &mut self,
        item: &str,
        volume: Option<f32>,
        speed: Option<f32>,
        muted: Option<bool>,
        still_time: Option<f32>,
    ) -> Result<ItemId, Response> {
        let id = parse_item(item)?;
        let Some(entry) = self.library.item_mut(id) else {
            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
        };
        if let Some(volume) = volume {
            entry.volume = volume.clamp(0.0, 1.0);
        }
        if let Some(speed) = speed {
            entry.speed = speed.clamp(0.25, 4.0);
        }
        if let Some(muted) = muted {
            entry.muted = muted;
        }
        if let Some(still_time) = still_time {
            entry.still_time = still_time.max(0.0);
        }
        return Ok(id);
    }

    pub fn preview(&mut self, request: &Request) {
        let edited = match request {
            Request::SetItem {
                item,
                volume,
                speed,
                muted,
                still_time,
            } => self
                .edit_item(item, *volume, *speed, *muted, *still_time)
                .map(|_| {
                    let playback = self.playback();
                    self.engine.refresh_playback(&self.library, &playback);
                }),
            Request::SetGeometry {
                item,
                mode,
                geometry,
            } => self
                .edit_geometry(item, *mode, *geometry)
                .map(|_| self.engine.apply_frames(&self.library)),
            Request::SetProperties { item, changes } => {
                self.change_properties(item, changes, true).map(|_| ())
            }
            _ => return,
        };
        if edited.is_ok() {
            self.publish_status();
        }
    }

    pub(super) fn remove_items(&mut self, ids: &[String]) -> usize {
        let parsed: Vec<Uuid> = ids
            .iter()
            .filter_map(|value| value.parse::<Uuid>().ok())
            .collect();
        for item in &parsed {
            self.hotkeys.unregister_owner(Owner::Item(*item));
            self.hotkey_owner_failures.remove(&Owner::Item(*item));
        }
        let before = self.library.items.len();
        for item in self
            .library
            .items
            .iter()
            .filter(|item| parsed.contains(&item.id))
        {
            self.optimize.cancel(item.id);
            discard_media(&self.paths, item);
            if let Some(id) = item.workshop
                && let Err(error) = workshop::download::forget(&self.paths.workshop_dir(), id)
            {
                tracing::warn!(%error, id, "cannot remove Workshop details");
            }
        }
        self.library.items.retain(|item| !parsed.contains(&item.id));
        self.library.placement.default.item =
            clear_if_removed(self.library.placement.default.item, &parsed);
        for assignment in self.library.placement.spaces.values_mut() {
            assignment.item = clear_if_removed(assignment.item, &parsed);
        }
        self.library.placement.lock = self
            .library
            .placement
            .lock
            .filter(|lock| !parsed.contains(&lock.item));
        self.library
            .placement
            .shortcut_back
            .retain(|_, id| !parsed.contains(id));
        self.library.placement.shortcut_lock_back = self
            .library
            .placement
            .shortcut_lock_back
            .filter(|lock| !parsed.contains(&lock.item));
        self.library.forget_safe(&parsed);
        self.drop_playlist_items(&parsed);
        return before - self.library.items.len();
    }

    fn optimizing(&self, item: ItemId) -> bool {
        return matches!(
            self.optimize.status(item),
            Some(optimize::JobState::Queued | optimize::JobState::Running { .. })
        );
    }

    fn relocate(&mut self, items: &[ItemId], to: Visibility) -> Result<(), Response> {
        if items.iter().any(|item| self.optimizing(*item)) {
            return Err(Response::err(
                ErrorCode::Busy,
                i18n::key("optimize is in progress for this item"),
            ));
        }
        let lock = self.library.placement.lock;
        if let Err(error) = relocate_many(&self.paths, &mut self.library.items, items, to, lock) {
            self.reapply();
            return Err(Response::err(
                ErrorCode::Internal,
                format!("cannot move media: {error}"),
            ));
        }
        for item in items {
            self.engine.rehome(*item, &self.library);
        }
        return Ok(());
    }

    pub(super) fn move_to_folder(&mut self, ids: &[ItemId], folder: Option<FolderId>) -> Response {
        let to = Visibility::from(self.library.is_locked_folder(folder));
        let changing: Vec<ItemId> = self
            .library
            .items
            .iter()
            .filter(|item| ids.contains(&item.id) && self.library.visibility(item) != to)
            .map(|item| item.id)
            .collect();
        if let Err(response) = self.relocate(&changing, to) {
            return response;
        }
        let moved = self.library.move_items(ids, folder);
        self.persist_library();
        self.refresh_visibility();
        return ok(&serde_json::json!({ "moved": moved }));
    }

    pub(super) fn delete_folder(&mut self, id: FolderId) -> Response {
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

    pub fn set_folder_lock(
        &mut self,
        id: FolderId,
        locked: Option<bool>,
        hidden: Option<bool>,
    ) -> Response {
        let Some(folder) = self.library.folder(id) else {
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
        self.sync_playlists();
        return ok(
            &serde_json::json!({ "id": id.to_string(), "locked": locked, "hidden": hidden }),
        );
    }

    pub fn set_favorite(&mut self, id: ItemId, favorite: bool) -> Response {
        let Some(entry) = self.library.item_mut(id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        };
        entry.favorite = favorite;
        self.persist_library();
        return ok(&serde_json::json!({ "item": id.to_string(), "favorite": favorite }));
    }

    pub(super) fn rename_item(&mut self, id: &str, title: &str) -> Result<Response, Response> {
        let id = parse_item(id)?;
        if !self.library.rename_item(id, title.to_string()) {
            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
        }
        self.persist_library();
        return Ok(ok(&serde_json::json!({ "renamed": true })));
    }

    pub(super) fn rename_folder(&mut self, id: &str, name: &str) -> Result<Response, Response> {
        let id = parse_folder(id)?;
        if !self.library.rename_folder(id, name.to_string()) {
            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER));
        }
        self.persist_library();
        return Ok(ok(
            &serde_json::json!({ "id": id.to_string(), "name": name }),
        ));
    }

    pub(super) fn move_items(
        &mut self,
        ids: &[String],
        folder: Option<&str>,
    ) -> Result<Response, Response> {
        let folder = match folder {
            Some(value) => {
                let id = parse_folder(value)?;
                if !self.library.has_folder(id) {
                    return Err(Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER));
                }
                Some(id)
            }
            None => None,
        };
        let ids: Vec<Uuid> = ids
            .iter()
            .filter_map(|value| value.parse::<Uuid>().ok())
            .collect();
        return Ok(self.move_to_folder(&ids, folder));
    }

    pub(super) fn remove_library_items(&mut self, ids: &[String]) -> Response {
        let removed = self.remove_items(ids);
        self.save_and_reapply();
        return ok(&serde_json::json!({ "removed": removed }));
    }
}

fn clear_if_removed(item: Option<ItemId>, removed: &[Uuid]) -> Option<ItemId> {
    return item.filter(|id| !removed.contains(id));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proto::FillMode;
    use uuid::Uuid;

    use super::*;
    use crate::model::{ItemKind, LockAssignment};

    fn item(path: &str) -> Item {
        return Item {
            id: Uuid::new_v4(),
            kind: ItemKind::Image,
            path: path.to_string(),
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
            hotkey: None,
            favorite: false,
            used_at: None,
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
            workshop: None,
            properties: BTreeMap::new(),
            bytes: None,
        };
    }

    fn setup() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = Paths::at(dir.path().join("data"));
        paths.ensure().expect("ensure");
        return (dir, paths);
    }

    fn stored(paths: &Paths, name: &str) -> Item {
        let path = paths.wallpapers_dir().join(name);
        fs::write(&path, name.as_bytes()).expect("media");
        return item(&path.to_string_lossy());
    }

    #[test]
    fn relocate_moves_media_and_thumb_there_and_back() {
        let (_guard, paths) = setup();
        let mut entry = stored(&paths, "a.png");
        let thumb_public = thumb::file(&paths.thumbs_dir(), entry.id);
        fs::write(&thumb_public, b"thumb").expect("thumb");

        relocate(&paths, &mut entry, Visibility::Private, None).expect("lock");
        let private = paths
            .dir_for(DirKind::Wallpapers, Visibility::Private)
            .join("a.png");
        assert_eq!(entry.path, private.to_string_lossy());
        assert_eq!(fs::read(&private).expect("moved"), b"a.png");
        assert!(!paths.wallpapers_dir().join("a.png").exists());
        assert!(!thumb_public.exists());
        assert_eq!(
            fs::read(thumb::file(
                &paths.dir_for(DirKind::Thumbs, Visibility::Private),
                entry.id
            ))
            .expect("thumb"),
            b"thumb"
        );

        relocate(&paths, &mut entry, Visibility::Public, None).expect("unlock");
        assert_eq!(
            entry.path,
            paths.wallpapers_dir().join("a.png").to_string_lossy()
        );
        assert!(paths.wallpapers_dir().join("a.png").exists());
        assert!(!private.exists());
        assert!(thumb_public.exists());
        assert!(
            !thumb::file(
                &paths.dir_for(DirKind::Thumbs, Visibility::Private),
                entry.id
            )
            .exists()
        );
    }

    #[test]
    fn folder_items_move_and_disappear_whole() {
        let (_guard, paths) = setup();
        let mut item = item("");
        item.kind = ItemKind::Web;
        let folder = paths.wallpapers_dir().join(format!("{}.web", item.id));
        fs::create_dir_all(folder.join("js")).expect("folder");
        fs::write(folder.join("js/main.js"), b"1").expect("file");
        item.path = folder.to_string_lossy().into_owned();
        relocate(&paths, &mut item, Visibility::Private, None).expect("private");
        assert!(!folder.exists());
        assert!(std::path::Path::new(&item.path).join("js/main.js").exists());
        assert!(item.path.contains("/private/"));
        discard_media(&paths, &item);
        assert!(!std::path::Path::new(&item.path).exists());
    }

    #[test]
    fn relocate_drops_known_stills_from_the_old_cache() {
        let (_guard, paths) = setup();
        let mut entry = stored(&paths, "b.png");
        let mtime = still::mtime_secs(&entry.path);
        let lock = LockAssignment {
            item: entry.id,
            time: 7.0,
        };
        let mut files = Vec::new();
        for time in [entry.still_time, lock.time, 9.0] {
            let key = still::cache_key(&entry.path, mtime, f64::from(time));
            let file = still::cache_file(&paths.stills_dir(), &key);
            fs::write(&file, b"png").expect("still");
            files.push(file);
        }
        relocate(&paths, &mut entry, Visibility::Private, Some(lock)).expect("lock");
        assert!(!files[0].exists());
        assert!(!files[1].exists());
        assert!(files[2].exists());
    }

    #[test]
    fn relocate_tolerates_a_missing_media_file() {
        let (_guard, paths) = setup();
        let mut entry = item(&paths.wallpapers_dir().join("gone.png").to_string_lossy());
        relocate(&paths, &mut entry, Visibility::Private, None).expect("lock");
        assert_eq!(
            entry.path,
            paths
                .dir_for(DirKind::Wallpapers, Visibility::Private)
                .join("gone.png")
                .to_string_lossy()
        );
    }

    #[test]
    fn relocate_many_rolls_back_when_one_move_fails() {
        let (_guard, paths) = setup();
        let first = stored(&paths, "c.png");
        let second = stored(&paths, "d.png");
        fs::create_dir(
            paths
                .dir_for(DirKind::Wallpapers, Visibility::Private)
                .join("d.png"),
        )
        .expect("blocker");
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
                .join("c.png")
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
        let mut items = vec![first, second, untouched];
        relocate_many(&paths, &mut items, &ids, Visibility::Private, None).expect("lock");
        assert!(
            paths
                .dir_for(DirKind::Wallpapers, Visibility::Private)
                .join("e.png")
                .exists()
        );
        assert!(
            paths
                .dir_for(DirKind::Wallpapers, Visibility::Private)
                .join("f.png")
                .exists()
        );
        assert!(paths.wallpapers_dir().join("g.png").exists());
    }
}
