use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::{fs, io};

use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use tempfile::NamedTempFile;

use crate::engine::desktop::{self, Target};
use crate::engine::node::Node;
use crate::engine::page::PageNode;
use crate::engine::{Engine, scene, still};
use crate::model::{Availability, Item, ItemId, ItemKind, Library};
use crate::paths::{DirKind, Paths, Visibility};

const STILL_EXTENSION: &str = "png";
const COVER_TIME: f64 = -1.0;
// A neutral dark 64x64 PNG. Used only when privacy requires an immediate safe image and no foreign original is known.
const PRIVACY_HOLD_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 64, 0, 0, 0, 64, 8, 2, 0, 0, 0, 37, 11, 230,
    137, 0, 0, 0, 95, 73, 68, 65, 84, 120, 156, 237, 207, 49, 13, 0, 48, 12, 192, 176, 194, 24, 127, 164, 5, 177, 195,
    170, 20, 35, 72, 230, 29, 55, 58, 224, 87, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3,
    90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90,
    3, 90, 3, 90, 3, 90, 3, 218, 2, 141, 10, 128, 61, 178, 71, 159, 116, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

pub enum Still {
    Ready(String),
    Pending,
}

// Pages are not drawn again for a still: the one on the desktop shows how it looks.
pub enum Portrait {
    Drawn(CFRetained<CGImage>),
    Awaited,
    Cover,
}

struct Pending {
    item: ItemId,
    time: f64,
}

pub struct Stills {
    public_dir: PathBuf,
    private_dir: PathBuf,
    pending: HashMap<String, Pending>,
    desired_scenes: HashSet<PathBuf>,
    scene_files: Option<PathBuf>,
}

impl Stills {
    pub fn new(paths: &Paths) -> Self {
        return Self {
            public_dir: paths.dir_for(DirKind::Stills, Visibility::Public),
            private_dir: paths.dir_for(DirKind::Stills, Visibility::Private),
            pending: HashMap::new(),
            desired_scenes: HashSet::new(),
            scene_files: None,
        };
    }

    fn privacy_hold(&self) -> Option<String> {
        let path = self.public_dir.join("privacy-hold.png");
        if fs::read(&path).ok().as_deref() != Some(PRIVACY_HOLD_PNG) {
            let mut temporary = NamedTempFile::new_in(&self.public_dir).ok()?;
            temporary.write_all(PRIVACY_HOLD_PNG).ok()?;
            temporary.persist(&path).ok()?;
        }
        Some(path.to_string_lossy().into_owned())
    }

    pub fn set_scene_files(&mut self, folder: Option<PathBuf>) {
        self.scene_files = folder;
    }

    fn place(&self, item: &Item, time: f64, visibility: Visibility) -> (PathBuf, String) {
        let mtime =
            item.source_fingerprint().map_or_else(|| still::mtime_secs(&item.path), |value| value.modified.seconds);
        let key = still::item_key(item, mtime, time);
        let dir = match visibility {
            Visibility::Public => &self.public_dir,
            Visibility::Private => &self.private_dir,
        };
        let dest = still::cache_file(dir, &key);
        let path = dest.to_string_lossy().into_owned();
        return (dest, path);
    }

    fn request(&mut self, item: ItemId, time: f64, dest: PathBuf, path: String) -> Option<still::Destination> {
        use std::collections::hash_map::Entry;
        if let Entry::Vacant(slot) = self.pending.entry(path) {
            slot.insert(Pending { item, time });
            return Some(still::Destination::new(dest, self.private_dir.clone()));
        }
        return None;
    }

    pub fn ensure_page(&mut self, item: &Item, visibility: Visibility, longest: u32, portrait: Portrait) -> Still {
        // The preview of the author is small, so it stands in only until there is a real picture, under a name of its own.
        let drawn = self.place(item, 0.0, visibility);
        let covered = matches!(portrait, Portrait::Cover) && !drawn.0.exists();
        let (dest, path) = if covered { self.place(item, COVER_TIME, visibility) } else { drawn };
        if dest.exists() {
            return Still::Ready(path);
        }
        let time = if covered { COVER_TIME } else { 0.0 };
        if !matches!(portrait, Portrait::Awaited)
            && let Some(dest) = self.request(item.id, time, dest, path)
        {
            match portrait {
                Portrait::Drawn(picture) => still::save(item.id, picture, dest),
                _ => still::generate_cover(item.id, PathBuf::from(&item.path), longest, dest),
            }
        }
        return Still::Pending;
    }

    fn begin_scene_pass(&mut self) {
        self.desired_scenes.clear();
    }

    fn finish_scene_pass(&mut self) {
        for path in still::retain_scene_requests(&self.desired_scenes) {
            self.settle(&path.to_string_lossy());
        }
    }

    pub(super) fn cancel_scene_queue(&mut self) {
        self.begin_scene_pass();
        self.finish_scene_pass();
    }

    pub(super) fn idle(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn ensure(
        &mut self,
        item: &Item,
        time: f64,
        visibility: Visibility,
        longest: u32,
        slot: still::SceneSlot,
    ) -> Still {
        if !reference_current(item) {
            return Still::Pending;
        }
        if let Some(path) = direct_image_path(item) {
            return Still::Ready(path);
        }
        let (dest, path) = self.place(item, time, visibility);
        if dest.exists() {
            return Still::Ready(path);
        }
        if item.kind == ItemKind::Scene {
            if self.scene_files.is_some() {
                self.desired_scenes.insert(dest.clone());
                if let Some(dest) = self.request(item.id, time, dest, path) {
                    for discarded in still::generate_scene(
                        item.id,
                        slot,
                        scene::setup(item, self.scene_files.as_deref()),
                        time,
                        longest,
                        dest,
                    ) {
                        self.settle(&discarded.to_string_lossy());
                    }
                }
            }
            return Still::Pending;
        }
        if let Some(dest) = self.request(item.id, time, dest, path) {
            still::generate(item, time, longest, dest);
        }
        return Still::Pending;
    }

    pub fn settle(&mut self, path: &str) {
        self.pending.remove(path);
    }

    /// Only the exact current item/cache key/visibility may publish a still.
    /// A removed, rehomed, or edited item cannot leak an obsolete still into
    /// public storage, even if its decode was already underway.
    fn complete(&mut self, item: ItemId, path: &Path, staged: NamedTempFile, library: &Library) -> io::Result<bool> {
        let key = path.to_string_lossy();
        if self.pending.get(key.as_ref()).is_none_or(|pending| pending.item != item) {
            return Ok(false);
        }
        let Some(pending) = self.pending.remove(key.as_ref()) else { return Ok(false) };
        let Some(entry) = library.items.iter().find(|entry| entry.id == item) else { return Ok(false) };
        if !reference_current(entry) {
            return Ok(false);
        }
        let (expected, _) = self.place(entry, pending.time, library.visibility(entry));
        if expected != path {
            return Ok(false);
        }
        staged.persist(&expected).map_err(|error| error.error)?;
        return Ok(true);
    }

    pub fn sweep<'a>(&'a self, in_use: impl Iterator<Item = &'a str>) {
        let mut keep: HashSet<OsString> = in_use
            .chain(self.pending.keys().map(String::as_str))
            .filter_map(|path| Path::new(path).file_name().map(OsString::from))
            .collect();
        keep.insert(OsString::from("privacy-hold.png"));
        for dir in [&self.public_dir, &self.private_dir] {
            sweep_dir(dir, &keep);
        }
    }
}

pub(super) fn reference_current(item: &Item) -> bool {
    item.availability != Availability::Unavailable
        && item.source_fingerprint().is_none_or(|fingerprint| {
            item.availability == Availability::Available
                && item.kind.supports_reference()
                && crate::import::reference_matches(Path::new(&item.path), fingerprint)
        })
}

fn direct_image_path(item: &Item) -> Option<String> {
    // Managed images may continue using their existing native path. A linked
    // external image can disappear or be replaced without our knowledge:
    // always use an owned, fingerprint-addressed still for the OS.
    (!item.is_external() && item.kind == ItemKind::Image && still::accepts(&item.path)).then(|| item.path.clone())
}

fn sweep_dir(dir: &Path, keep: &HashSet<OsString>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if keep.contains(&entry.file_name()) || path.extension().is_none_or(|extension| extension != STILL_EXTENSION) {
            continue;
        }
        if let Err(error) = fs::remove_file(&path) {
            tracing::warn!(%error, path = %path.display(), "cannot remove unused still");
        }
    }
}

impl Engine {
    pub fn refresh_desktop(&mut self, library: &Library, force: bool) {
        let (targets, stills) = self.desktop_stills(library);
        self.desktop.update(self.mtm, &targets, &stills, force);
        self.sweep_stills();
    }

    pub fn on_unlock(&mut self, library: &Library) {
        let (targets, stills) = self.desktop_stills(library);
        self.desktop.on_unlock(self.mtm, &targets, &stills);
        self.sweep_stills();
    }

    pub fn on_lock(&mut self) {
        self.desktop.on_lock();
    }

    pub fn on_desktop_verify(&mut self) {
        self.desktop.verify_tick(self.mtm);
        if self.desktop.settled() {
            self.sweep_stills();
        }
    }

    pub fn desktop_report(&self) -> desktop::DesktopReport {
        return self.desktop.report(self.mtm, &self.desktop_targets());
    }

    pub fn restore_desktop(&mut self) {
        self.desktop.restore(self.mtm);
    }

    pub fn desktop_targets(&self) -> Vec<Target> {
        let mut targets: Vec<Target> = Vec::new();
        for surface in self.surfaces.values() {
            if targets.iter().any(|target| target.space == surface.spec.key.space) {
                continue;
            }
            targets.push(Target { space: surface.spec.key.space.clone(), display_id: self.display.id });
        }
        return targets;
    }

    pub fn on_still_ready(&mut self, item: ItemId, path: &Path, staged: NamedTempFile, library: &Library) {
        if let Err(error) = self.stills.complete(item, path, staged, library) {
            tracing::warn!(%item, %error, "cannot publish still");
            self.sweep_stills();
            return;
        }
        self.refresh_desktop(library, false);
    }

    pub fn on_still_failed(&mut self, path: &str) {
        self.stills.settle(path);
    }

    fn sweep_stills(&self) {
        self.stills.sweep(self.desktop.stills_in_use());
    }

    fn desktop_stills(&mut self, library: &Library) -> (Vec<Target>, BTreeMap<String, String>) {
        let targets = self.desktop_targets();
        let (stills, mut blanked) = self.resolve_stills(library, &targets);
        // Cancel/restore a previous private takeover even if the chosen public fallback is
        // still rendering. Screen-mode wallpaper updates stop once the screen locks.
        if !self.reveal
            && let Some(root) = self.stills.private_dir.parent()
        {
            let mut protected: Vec<String> = targets
                .iter()
                .filter(|target| protected_space(library, &target.space, self.reveal))
                .map(|target| target.space.clone())
                .collect();
            // The assignment may already have changed while an older private takeover was in flight.
            protected.extend(self.desktop.private_spaces(root).cloned());
            protected.sort_unstable();
            protected.dedup();
            if !protected.is_empty() {
                let neutral = self.stills.privacy_hold();
                self.desktop.protect(
                    self.mtm,
                    desktop::Protection {
                        targets: &targets,
                        spaces: &protected,
                        safe: &stills,
                        private_root: root,
                        neutral: neutral.as_deref(),
                    },
                );
                // The privacy path decided whether to restore a foreign original or use the neutral hold.
                blanked.retain(|space| !protected.contains(space));
            }
        }
        self.desktop.revert(self.mtm, &blanked);
        return (targets, stills);
    }

    fn portrait(&mut self, item: ItemId) -> Portrait {
        let page = self.nodes.get_mut(&item).and_then(Node::page_mut).filter(|page| page.problem().is_none());
        return match page.map(PageNode::portrait) {
            Some(Some(picture)) => Portrait::Drawn(picture),
            Some(None) => Portrait::Awaited,
            None => Portrait::Cover,
        };
    }

    fn resolve_stills(&mut self, library: &Library, targets: &[Target]) -> (BTreeMap<String, String>, Vec<String>) {
        self.stills.begin_scene_pass();
        let locked = lock_still_choice(library, self.reveal).is_some();
        let mut stills = BTreeMap::new();
        let mut blanked = Vec::new();
        for target in targets {
            let Some((item_id, time)) = still_choice(library, &target.space, self.reveal) else {
                if library.blanked(&target.space) {
                    blanked.push(target.space.clone());
                }
                continue;
            };
            let Some(item) = library.items.iter().find(|entry| entry.id == item_id) else { continue };
            let (longest, visibility) = (self.display.max_px(), library.visibility(item));
            let still = if item.kind == ItemKind::Web {
                let portrait = self.portrait(item_id);
                self.stills.ensure_page(item, visibility, longest, portrait)
            } else {
                let slot = if locked { still::SceneSlot::Lock } else { still::SceneSlot::Desktop(item_id) };
                self.stills.ensure(item, f64::from(time), visibility, longest, slot)
            };
            if let Still::Ready(path) = still {
                stills.insert(target.space.clone(), path);
            }
        }
        self.stills.finish_scene_pass();
        return (stills, blanked);
    }
}

fn protected_space(library: &Library, space: &str, reveal: bool) -> bool {
    !reveal && still_choice(library, space, true).is_some_and(|(item, _)| library.is_private_id(item))
}

fn lock_still_choice(library: &Library, reveal: bool) -> Option<(ItemId, f32)> {
    let shown = |id: &ItemId| reveal || !library.is_private_id(*id);
    let lock = library.placement.lock?;
    let item = library.playable_item(Some(lock.item).filter(shown))?;
    return Some((item, lock.time));
}

pub fn still_choice(library: &Library, space: &str, reveal: bool) -> Option<(ItemId, f32)> {
    if let Some(lock) = lock_still_choice(library, reveal) {
        return Some(lock);
    }
    let item = library.playable_item(library.resolve(Some(space), reveal))?;
    let time = library.items.iter().find(|entry| entry.id == item)?.still_time;
    return Some((item, time));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LockAssignment;

    fn still(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"png").expect("write still");
        return path;
    }

    fn entry(path: &str, still_time: f32) -> Item {
        return Item {
            id: uuid::Uuid::new_v4(),
            kind: ItemKind::Video,
            path: path.to_string(),
            storage: crate::model::MediaStorage::Managed,
            availability: Availability::Unknown,
            title: path.to_string(),
            added_at: jiff::Timestamp::UNIX_EPOCH,
            folder: None,
            mode: proto::FillMode::Fill,
            modes: BTreeMap::new(),
            volume: 1.0,
            speed: 1.0,
            muted: true,
            still_time,
            optimized: false,
            width: 0,
            height: 0,
            duration: 10.0,
            fps: 30.0,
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

    fn private_desktop() -> (Library, ItemId, ItemId) {
        let mut library = Library::default();
        let vault = library.create_folder("Vault".into());
        library.set_folder_flags(vault, Some(true), None);
        let open = entry("/open.mp4", 1.0);
        let mut hidden = entry("/hidden.mp4", 4.0);
        hidden.folder = Some(vault);
        let ids = (open.id, hidden.id);
        library.items.extend([open, hidden]);
        library.placement.default.item = Some(ids.1);
        library.placement.safe_default = Some(ids.0);
        return (library, ids.0, ids.1);
    }

    #[test]
    fn the_desktop_picture_shows_a_private_wallpaper_the_desktop_shows() {
        let (library, open, hidden) = private_desktop();
        assert_eq!(still_choice(&library, "S", true), Some((hidden, 4.0)));
        assert_eq!(still_choice(&library, "S", false), Some((open, 1.0)), "hidden from the desktop: public stand-in");
    }

    #[test]
    fn a_private_lock_screen_follows_the_same_rule() {
        let (mut library, open, hidden) = private_desktop();
        library.placement.lock = Some(LockAssignment { item: hidden, time: 7.0 });
        assert_eq!(still_choice(&library, "S", true), Some((hidden, 7.0)));
        assert_eq!(still_choice(&library, "S", false), Some((open, 1.0)));
        library.placement.lock = Some(LockAssignment { item: open, time: 2.0 });
        assert_eq!(still_choice(&library, "S", false), Some((open, 2.0)));
        library.items.iter_mut().for_each(|item| item.playable = item.id != open);
        assert_eq!(still_choice(&library, "S", true), Some((hidden, 4.0)), "an unplayable lock screen is skipped");
    }

    #[test]
    fn neutral_privacy_hold_is_a_real_non_sensitive_image() {
        let dir = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(dir.path().to_path_buf());
        fs::create_dir_all(paths.dir_for(DirKind::Stills, Visibility::Public)).expect("public stills");
        let path = Stills::new(&paths).privacy_hold().expect("neutral wallpaper");
        let bytes = fs::read(path).expect("image");
        let image = crate::media::orient::image_from_bytes(&bytes, 64).expect("valid PNG");
        assert_eq!(CGImage::width(Some(&image)), 64);
        assert_eq!(CGImage::height(Some(&image)), 64);
    }

    #[test]
    fn protected_space_tracks_the_private_unmasked_lock_or_wallpaper_only_when_hidden() {
        let mut library = Library::default();
        let hidden = entry("/private/hidden.mp4", 1.0);
        let hidden_id = hidden.id;
        let public = entry("/public/safe.mp4", 2.0);
        let public_id = public.id;
        let folder = library.create_folder("Vault".into());
        library.set_folder_flags(folder, Some(true), None);
        library.items.push(Item { folder: Some(folder), ..hidden });
        library.items.push(public);
        library.placement.default.item = Some(public_id);
        assert!(!protected_space(&library, "S", false));
        library.placement.lock = Some(LockAssignment { item: hidden_id, time: 1.0 });
        assert!(protected_space(&library, "S", false), "private lock screen selected even with a public desktop");
        assert!(!protected_space(&library, "S", true), "explicitly visible/private mode still honored");
        assert_eq!(still_choice(&library, "S", false), Some((public_id, 2.0)));
        library.placement.lock = None;
        library.placement.default.item = Some(hidden_id);
        assert!(protected_space(&library, "S", false));
        assert!(!protected_space(&library, "S", true));
    }

    #[test]
    fn staged_still_cannot_publish_after_visibility_changes() {
        let dir = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(dir.path().to_path_buf());
        fs::create_dir_all(paths.dir_for(DirKind::Stills, Visibility::Public)).expect("public stills");
        fs::create_dir_all(paths.dir_for(DirKind::Stills, Visibility::Private)).expect("private stills");
        let mut stills = Stills::new(&paths);
        let mut library = Library::default();
        let mut wallpaper = entry("/original.mp4", 1.0);
        let id = wallpaper.id;
        let time = 1.0;
        let (old, key) = stills.place(&wallpaper, time, Visibility::Public);
        assert!(stills.request(id, time, old.clone(), key).is_some());
        let staged = NamedTempFile::new_in(&stills.private_dir).expect("staged output");
        let staged_path = staged.path().to_path_buf();
        fs::write(&staged_path, b"picture").expect("fixture");
        let folder = library.create_folder("Vault".into());
        library.set_folder_flags(folder, Some(true), None);
        wallpaper.folder = Some(folder);
        wallpaper.path = "/private/original.mp4".into();
        library.items.push(wallpaper);
        assert!(!stills.complete(id, &old, staged, &library).expect("rejected"));
        assert!(!old.exists() && !staged_path.exists());

        let (current, key) = stills.place(&library.items[0], time, Visibility::Private);
        assert!(stills.request(id, time, current.clone(), key).is_some());
        let staged = NamedTempFile::new_in(&stills.private_dir).expect("staged output");
        fs::write(staged.path(), b"current picture").expect("fixture");
        assert!(stills.complete(id, &current, staged, &library).expect("published"));
        assert_eq!(fs::read(current).expect("private still"), b"current picture");
    }

    #[test]
    fn reference_stills_are_owned_and_reject_late_replaced_source_output() {
        use crate::model::MediaStorage;
        let temp = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(temp.path().join("control"));
        paths.ensure().expect("directories");
        let original = temp.path().join("source.jpg");
        fs::write(&original, b"old").expect("external original");
        let captured = crate::import::capture_reference(&paths, &original).expect("reference");
        let mut item = entry(&captured.path, 0.0);
        item.kind = ItemKind::Image;
        assert_eq!(direct_image_path(&item), Some(captured.path.clone()));
        item.storage = MediaStorage::ExternalReference { fingerprint: captured.fingerprint };
        item.availability = Availability::Available;
        assert!(direct_image_path(&item).is_none());
        let id = item.id;
        let mut library = Library { items: vec![item], ..Library::default() };
        let mut stills = Stills::new(&paths);
        let (old, key) = stills.place(&library.items[0], 0.0, Visibility::Public);
        assert!(old.starts_with(&stills.public_dir) && old != original);
        assert!(stills.request(id, 0.0, old.clone(), key).is_some());
        assert!(!stills.idle());
        let staged = NamedTempFile::new_in(&stills.private_dir).expect("staged");
        fs::write(staged.path(), b"old snapshot").expect("picture");
        let parked = temp.path().join("parked.jpg");
        fs::rename(&original, &parked).expect("preserve original");
        fs::write(&original, b"new").expect("replacement");
        assert!(!stills.complete(id, &old, staged, &library).expect("reject late stale output"));
        assert!(!old.exists() && stills.idle());
        let captured = crate::import::capture_reference(&paths, &original).expect("explicit relink");
        library.items[0].storage = MediaStorage::ExternalReference { fingerprint: captured.fingerprint };
        let (new, key) = stills.place(&library.items[0], 0.0, Visibility::Public);
        assert_ne!(old, new);
        assert!(stills.request(id, 0.0, new.clone(), key).is_some());
        let staged = NamedTempFile::new_in(&stills.private_dir).expect("staged");
        fs::write(staged.path(), b"new snapshot").expect("picture");
        assert!(stills.complete(id, &new, staged, &library).expect("publish current"));
        assert_eq!(fs::read(new).unwrap(), b"new snapshot");
        assert_eq!(fs::read(parked).unwrap(), b"old");
        assert_eq!(fs::read(original).unwrap(), b"new");
    }

    #[test]
    fn sweep_removes_only_unused_stills() {
        let dir = tempfile::tempdir().expect("tempdir");
        let unused = still(dir.path(), "unused.png");
        let shown = still(dir.path(), "shown.png");
        let foreign = still(dir.path(), "notes.txt");
        let keep = HashSet::from([OsString::from("shown.png")]);
        sweep_dir(dir.path(), &keep);
        assert!(!unused.exists());
        assert!(shown.exists());
        assert!(foreign.exists());
    }

    #[test]
    fn sweep_ignores_a_missing_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        sweep_dir(&dir.path().join("absent"), &HashSet::new());
    }
}
