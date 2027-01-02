use std::collections::{BTreeMap, HashMap, HashSet};
#[cfg(test)]
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::{fs, io};

use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use tempfile::NamedTempFile;

use crate::engine::artifacts;
use crate::engine::desktop::{self, Target};
use crate::engine::node::Node;
use crate::engine::scoped_live::LiveScope;
use crate::engine::source::Source;
use crate::engine::{Engine, scene, still};
use crate::model::{Item, ItemId, ItemKind, Library};
use crate::paths::{DirKind, Paths, Visibility};

#[cfg(test)]
const STILL_EXTENSION: &str = "png";
// A neutral dark 64x64 PNG. Used only when privacy requires an immediate safe image and no foreign original is known.
pub(super) const PRIVACY_HOLD_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 64, 0, 0, 0, 64, 8, 2, 0, 0, 0, 37, 11, 230,
    137, 0, 0, 0, 95, 73, 68, 65, 84, 120, 156, 237, 207, 49, 13, 0, 48, 12, 192, 176, 194, 24, 127, 164, 5, 177, 195,
    170, 20, 35, 72, 230, 29, 55, 58, 224, 87, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3,
    90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90, 3, 90,
    3, 90, 3, 90, 3, 90, 3, 218, 2, 141, 10, 128, 61, 178, 71, 159, 116, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

pub enum Still {
    Ready(String),
    Pending,
    Unavailable,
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
    source: Source,
}

pub struct Stills {
    paths: Paths,
    artifacts: Option<artifacts::Store>,
    public_dir: PathBuf,
    private_dir: PathBuf,
    pending: HashMap<String, Pending>,
    desired_scenes: HashSet<PathBuf>,
    scene_files: Option<PathBuf>,
}

impl Stills {
    pub fn new(paths: &Paths) -> Self {
        return Self {
            paths: paths.clone(),
            artifacts: None,
            public_dir: paths.dir_for(DirKind::Stills, Visibility::Public),
            private_dir: paths.dir_for(DirKind::Stills, Visibility::Private),
            pending: HashMap::new(),
            desired_scenes: HashSet::new(),
            scene_files: None,
        };
    }

    pub(super) fn set_artifacts(&mut self, artifacts: Option<artifacts::Store>) {
        self.artifacts = artifacts;
    }

    pub(super) fn clear_known_legacy(&self, ids: &[ItemId], observed: &HashSet<String>) -> io::Result<()> {
        self.artifacts
            .as_ref()
            .ok_or_else(|| io::Error::other("Artwork lease ledger is unavailable."))?
            .clear_known_legacy(ids, observed)
    }

    pub(super) fn prepare_privacy(&self, ids: &[ItemId], shown: Option<&HashSet<String>>) -> io::Result<()> {
        self.artifacts
            .as_ref()
            .ok_or_else(|| io::Error::other("Artwork lease ledger is unavailable."))?
            .prepare_privacy(ids, shown)
    }

    fn dismiss(
        &self,
        ids: &[ItemId],
        pictures: &[(&Item, Visibility)],
        shown: Option<&HashSet<String>>,
    ) -> io::Result<()> {
        let artifacts =
            self.artifacts.as_ref().ok_or_else(|| io::Error::other("Artwork lease ledger is unavailable."))?;
        artifacts.dismiss(ids, pictures)?;
        if let Some(shown) = shown {
            artifacts.clear_known_legacy(ids, shown)?;
            artifacts.sweep_old(shown)?;
        }
        Ok(())
    }

    fn record(
        &self,
        item: &Item,
        visibility: Visibility,
        path: &Path,
        stage: Option<&Path>,
        direct: bool,
    ) -> io::Result<()> {
        match &self.artifacts {
            Some(artifacts) => artifacts.record(item, visibility, path, stage, direct),
            // Pure native unit fixtures exercise encoding/publication in their
            // own temporary directories, without actual OS desktop writes.
            None if cfg!(test) => Ok(()),
            None => Err(io::Error::other("Artwork lease ledger is unavailable.")),
        }
    }

    fn directory(&self, visibility: Visibility) -> Option<PathBuf> {
        let dir = self.paths.owned_cache_dir(DirKind::Stills, visibility).ok()?;
        let expected = match visibility {
            Visibility::Public => &self.public_dir,
            Visibility::Private => &self.private_dir,
        };
        (expected.canonicalize().ok().as_ref() == Some(&dir)).then_some(dir)
    }

    fn privacy_hold(&self) -> Option<String> {
        let directory = self.directory(Visibility::Public)?;
        let path = directory.join("privacy-hold.png");
        match fs::symlink_metadata(&path) {
            Ok(_) if !valid_cache_leaf(&path) => return None,
            Err(error) if error.kind() != io::ErrorKind::NotFound => return None,
            _ => {}
        }
        let correct = fs::symlink_metadata(&path).is_ok_and(|meta| meta.len() == PRIVACY_HOLD_PNG.len() as u64)
            && fs::read(&path).ok().as_deref() == Some(PRIVACY_HOLD_PNG);
        if !correct {
            // Never replace a neutral hold that may itself be referenced by an
            // active OS lease. If its bytes are wrong, fail closed.
            if !fs::symlink_metadata(&path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
                return None;
            }
            let mut temporary = NamedTempFile::new_in(&directory).ok()?;
            temporary.write_all(PRIVACY_HOLD_PNG).ok()?;
            if self.directory(Visibility::Public)? != directory {
                return None;
            }
            temporary.persist_noclobber(&path).ok()?;
        }
        Some(path.to_string_lossy().into_owned())
    }

    pub fn set_scene_files(&mut self, folder: Option<PathBuf>) {
        self.scene_files = folder;
    }

    pub(super) fn source(&self, item: &Item, visibility: Visibility) -> Option<Source> {
        Source::capture(&self.paths, item, visibility)
    }

    fn place(&self, item: &Item, source: &Source, time: f64, visibility: Visibility) -> Option<(PathBuf, String)> {
        let key = still::stamped_item_key(item, source, time);
        let dir = self.directory(visibility)?;
        let dest = still::cache_file(&dir, &key);
        let path = dest.to_string_lossy().into_owned();
        Some((dest, path))
    }

    fn request(
        &mut self,
        item: ItemId,
        source: &Source,
        time: f64,
        dest: PathBuf,
        path: String,
    ) -> Option<still::Destination> {
        use std::collections::hash_map::Entry;
        let staging = self.directory(Visibility::Private)?;
        if let Entry::Vacant(slot) = self.pending.entry(path) {
            slot.insert(Pending { item, time, source: source.clone() });
            return Some(still::Destination::new(dest, staging, self.paths.clone(), source.clone()));
        }
        return None;
    }

    pub fn ensure_page(
        &mut self,
        item: &Item,
        source: &Source,
        visibility: Visibility,
        longest: u32,
        portrait: Portrait,
    ) -> Still {
        if !source.current() {
            return Still::Unavailable;
        }
        // The preview of the author is small, so it stands in only until there is a real picture, under a name of its own.
        let Some(drawn) = self.place(item, source, 0.0, visibility) else { return Still::Unavailable };
        let covered = matches!(portrait, Portrait::Cover) && !valid_cache_leaf(&drawn.0);
        let (dest, path) = if covered {
            let Some(cover) = self.place(item, source, still::PAGE_COVER_TIME, visibility) else {
                return Still::Unavailable;
            };
            cover
        } else {
            drawn
        };
        if valid_cache_leaf(&dest) {
            return if self.record(item, visibility, &dest, None, false).is_ok() {
                Still::Ready(path)
            } else {
                Still::Unavailable
            };
        }
        if !matches!(fs::symlink_metadata(&dest),Err(error) if error.kind()==io::ErrorKind::NotFound)
            || self.directory(Visibility::Private).is_none()
        {
            return Still::Unavailable;
        }
        let time = if covered { still::PAGE_COVER_TIME } else { 0.0 };
        if !matches!(portrait, Portrait::Awaited)
            && let Some(dest) = self.request(item.id, source, time, dest, path)
        {
            match portrait {
                Portrait::Drawn(picture) => still::save(item.id, picture, dest),
                _ => still::generate_cover(item.id, longest, dest),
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
        source: &Source,
        time: f64,
        visibility: Visibility,
        longest: u32,
        slot: still::SceneSlot,
    ) -> Still {
        if !source.current() {
            return Still::Unavailable;
        }
        if let Some(path) = direct_image_path(item, source) {
            return if self.record(item, visibility, Path::new(&path), None, true).is_ok() {
                Still::Ready(path)
            } else {
                Still::Unavailable
            };
        }
        let Some((dest, path)) = self.place(item, source, time, visibility) else { return Still::Unavailable };
        if valid_cache_leaf(&dest) {
            return if self.record(item, visibility, &dest, None, false).is_ok() {
                Still::Ready(path)
            } else {
                Still::Unavailable
            };
        }
        if !matches!(fs::symlink_metadata(&dest),Err(error) if error.kind()==io::ErrorKind::NotFound)
            || self.directory(Visibility::Private).is_none()
        {
            return Still::Unavailable;
        }
        if item.kind == ItemKind::Scene {
            if self.scene_files.is_some() {
                self.desired_scenes.insert(dest.clone());
                if let Some(dest) = self.request(item.id, source, time, dest, path) {
                    let mut setup = scene::setup(item, self.scene_files.as_deref());
                    setup.path.clone_from(&source.path);
                    for discarded in still::generate_scene(item.id, slot, setup, time, longest, dest) {
                        self.settle(&discarded.to_string_lossy());
                    }
                }
            }
            return Still::Pending;
        }
        if let Some(dest) = self.request(item.id, source, time, dest, path) {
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
        let visibility = library.visibility(entry);
        let Some(source) = self.source(entry, visibility) else { return Ok(false) };
        if source != pending.source {
            return Ok(false);
        }
        let Some((expected, _)) = self.place(entry, &source, pending.time, visibility) else { return Ok(false) };
        let Some(staging) = self.directory(Visibility::Private) else { return Ok(false) };
        if expected != path || staged.path().parent() != Some(staging.as_path()) {
            return Ok(false);
        }
        if valid_cache_leaf(&expected) {
            self.record(entry, visibility, &expected, None, false)?;
            return Ok(true);
        }
        // The exact staged inode is durably attributed before publication.
        self.record(entry, visibility, &expected, Some(staged.path()), false)?;
        match staged.persist_noclobber(&expected) {
            Ok(file) => {
                file.sync_all()?;
                artifacts::sync_directory(
                    expected.parent().ok_or_else(|| io::Error::other("Still cache directory missing."))?,
                )?;
                artifacts::sync_directory(&staging)?;
                Ok(true)
            }
            Err(_) if valid_cache_leaf(&expected) => {
                self.record(entry, visibility, &expected, None, false)?;
                Ok(true)
            }
            Err(error) => Err(error.error),
        }
    }

    pub fn sweep<'a>(&'a self, in_use: impl Iterator<Item = &'a str>) {
        let keep: HashSet<String> = in_use.chain(self.pending.keys().map(String::as_str)).map(str::to_owned).collect();
        if let Some(artifacts) = &self.artifacts
            && let Err(error) = artifacts.sweep(&keep)
        {
            tracing::warn!(%error,"retaining unresolved artwork; lease sweep failed");
        }
        // No ledger means no destructive fallback sweep. Legacy opaque files
        // must never be treated as unleased just because a transient map is empty.
    }
}

fn valid_cache_leaf(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.nlink() == 1 && meta.uid() == unsafe { libc::geteuid() })
}

/// Managed images retain their native path only after the actual owned
/// canonical source was validated. References never hand macOS an external
/// original; they always have a separate owned still.
pub(crate) fn handed_over(item: &Item) -> bool {
    !item.is_external() && item.kind == ItemKind::Image && still::accepts(&item.path)
}

fn direct_image_path(item: &Item, source: &Source) -> Option<String> {
    (!source.external && handed_over(item)).then(|| source.path_str().map(str::to_owned)).flatten()
}

#[cfg(test)]
fn sweep_dir(dir: &Path, keep: &HashSet<OsString>) {
    if !fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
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
        if self.staging_unsupported() || self.desktop.native_suspended() {
            return;
        }
        let (targets, stills) = self.desktop_stills(library);
        self.desktop.update(self.mtm, &targets, &stills, force);
        self.sweep_stills();
    }

    pub fn on_unlock(&mut self, library: &Library) {
        if self.staging_unsupported() {
            return;
        }
        if self.desktop.native_suspended() {
            self.desktop.on_unlock(self.mtm, &[], &BTreeMap::new());
            return;
        }
        let (targets, stills) = self.desktop_stills(library);
        self.desktop.on_unlock(self.mtm, &targets, &stills);
        self.sweep_stills();
    }

    pub fn on_lock(&mut self) {
        if self.staging_unsupported() {
            return;
        }
        self.desktop.on_lock();
    }

    pub fn on_desktop_verify(&mut self) {
        if self.staging_unsupported() {
            return;
        }
        self.desktop.verify_tick(self.mtm);
        if self.desktop.settled() {
            self.sweep_stills();
        }
    }

    pub fn desktop_report(&self, unlocked: bool) -> desktop::DesktopReport {
        return self.desktop.report(self.mtm, &self.desktop_targets(), unlocked);
    }

    pub(crate) fn desktop_identity_warning(&self) -> Option<&'static str> {
        self.desktop.identity_warning(&self.desktop_targets())
    }

    pub(crate) fn leaves_desktop_alone(&self) -> bool {
        self.desktop.leaves_alone()
    }

    pub(crate) fn replace_nameless(&mut self, library: &Library) {
        self.desktop.replace_nameless();
        self.refresh_desktop(library, false);
    }

    pub fn restore_desktop(&mut self) {
        if self.staging_unsupported() {
            return;
        }
        self.desktop.restore(self.mtm, || self.multi_live.look(self.mtm));
    }

    pub fn desktop_targets(&self) -> Vec<Target> {
        if self.staging_unsupported() {
            return Vec::new();
        }
        self.desktop.native_targets()
    }

    pub fn on_still_ready(&mut self, item: ItemId, path: &Path, staged: NamedTempFile, library: &Library) {
        if self.staging_unsupported() {
            return;
        }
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

    /// Settles what the desktops tell and returns the files they show, if that is known for all of them. Nobody sees a
    /// display that is not connected, so it keeps none of these wallpapers from leaving.
    fn settle_pictures_of(&self, ids: &[ItemId]) -> Option<HashSet<String>> {
        if self.staging_unsupported() {
            return None;
        }
        self.desktop.observe_leases(self.mtm);
        let displays = self.multi_live.look(self.mtm)?;
        self.desktop.release_removed(&displays);
        self.desktop.release_away(&displays, ids);
        self.desktop.pictures(&displays)
    }

    /// Refuse a privacy change while macOS may still show one of these wallpapers. A refused operation never changes the
    /// desktop, or leaves an indefinite hidden hold.
    pub(crate) fn prepare_privacy_move(&self, ids: &[ItemId]) -> io::Result<()> {
        let shown = self.settle_pictures_of(ids);
        if let Some(shown) = &shown {
            self.stills.clear_known_legacy(ids, shown)?;
        }
        self.stills.prepare_privacy(ids, shown.as_ref())
    }

    /// The wallpapers have left the library, `pictures` are those of them macOS may have been given as they are. What a
    /// desktop still shows goes once it has another picture.
    pub(crate) fn dismiss(&self, ids: &[ItemId], pictures: &[(&Item, Visibility)]) -> io::Result<()> {
        let shown = self.settle_pictures_of(ids);
        self.stills.dismiss(ids, pictures, shown.as_ref())?;
        self.sweep_stills();
        Ok(())
    }

    fn sweep_stills(&self) {
        self.release_replaced();
        self.stills.sweep(self.desktop.stills_in_use());
    }

    /// Lets go of the replaced files of older releases once no desktop shows them.
    fn release_replaced(&self) {
        let waiting = self.stills.artifacts.as_ref().map(artifacts::Store::waiting).unwrap_or_default();
        if waiting.is_empty() {
            return;
        }
        let shown = self.multi_live.look(self.mtm).and_then(|displays| self.desktop.pictures(&displays));
        if let Some(shown) = shown
            && let Err(error) = self.stills.clear_known_legacy(&waiting, &shown)
        {
            tracing::warn!(%error, "cannot release a replaced wallpaper file");
        }
    }

    fn desktop_stills(&mut self, library: &Library) -> (Vec<Target>, BTreeMap<String, String>) {
        let targets = self.desktop_targets();
        let (stills, mut blanked) = self.resolve_stills(library, &targets);
        // Cancel/restore a previous private takeover even if the chosen public fallback is
        // still rendering. Screen-mode wallpaper updates stop once the screen locks.
        {
            // Native system stills are always public-only, independently of
            // the app's intentional live private overlay reveal preference.
            let mut protected: Vec<String> = targets
                .iter()
                .filter(|target| self.desktop.scope(target).is_some_and(|scope| protected(library, &scope)))
                .map(|target| self.desktop.surface_key(target))
                .collect();
            // The assignment may already have changed while an older private takeover was in flight,
            // including a native image under a separately relocated private media root.
            protected.extend(self.desktop.private_surfaces());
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
                        neutral: neutral.as_deref(),
                    },
                );
                // The privacy path decided whether to restore a foreign original or use the neutral hold.
                blanked.retain(|space| {
                    !targets
                        .iter()
                        .any(|target| &target.space == space && protected.contains(&self.desktop.surface_key(target)))
                });
            }
        }
        let bare: Vec<_> = targets.iter().filter(|target| blanked.contains(&target.space)).cloned().collect();
        self.desktop.revert(self.mtm, &bare);
        return (targets, stills);
    }

    fn portrait(&mut self, item: ItemId) -> Portrait {
        let page = self.nodes.get_mut(&item).and_then(Node::page_mut).filter(|page| page.problem().is_none());
        match page {
            Some(page) => match page.portrait() {
                Some(picture) => Portrait::Drawn(picture),
                None if page.portrait_unavailable() => Portrait::Cover,
                None => Portrait::Awaited,
            },
            None => Portrait::Cover,
        }
    }

    fn still_of(&mut self, library: &Library, slot: still::SceneSlot, id: ItemId, time: f32) -> Still {
        let Some(item) = library.items.iter().find(|entry| entry.id == id) else { return Still::Unavailable };
        let (longest, visibility) = (self.display.max_px(), library.visibility(item));
        let Some(source) = self.stills.source(item, visibility) else { return Still::Unavailable };
        if item.kind == ItemKind::Web {
            let portrait = self.portrait(item.id);
            return self.stills.ensure_page(item, &source, visibility, longest, portrait);
        }
        self.stills.ensure(item, &source, f64::from(time), visibility, longest, slot)
    }

    fn resolve_stills(&mut self, library: &Library, targets: &[Target]) -> (BTreeMap<String, String>, Vec<String>) {
        self.stills.begin_scene_pass();
        self.desktop.begin_pass();
        let mut stills = BTreeMap::new();
        let mut blanked = Vec::new();
        for target in targets {
            if !self.desktop.can_request(target) {
                continue;
            }
            let choices = self.desktop.scope(target).map(|scope| still_choices(library, &scope)).unwrap_or_default();
            // Nothing is drawn for a desktop that would not take it.
            if choices.iter().any(Option::is_some) && self.desktop.keeps_picture(self.mtm, target) {
                continue;
            }
            let mut still = Still::Unavailable;
            for (slot, id, time) in choices.into_iter().flatten() {
                still = self.still_of(library, slot, id, time);
                if !matches!(still, Still::Unavailable) {
                    break;
                }
            }
            match still {
                Still::Ready(path) => {
                    stills.insert(target.space.clone(), path);
                }
                // Without a picture that may be shown the desktop gets its own one back.
                Still::Unavailable => blanked.push(target.space.clone()),
                Still::Pending => {}
            }
        }
        self.stills.finish_scene_pass();
        (stills, blanked)
    }
}

/// Whether a private wallpaper is chosen for the desktop. The picture of macOS never shows one, also when the live
/// wallpaper is allowed to.
fn protected(library: &Library, scope: &LiveScope) -> bool {
    scope.binding(library).assignment.item.is_some_and(|id| library.is_private_id(id))
}

type Choice = (still::SceneSlot, ItemId, f32);

/// The pictures macOS may show on a desktop, the best first. macOS has no picture of its own for the Lock Screen and
/// takes that of a desktop, so the one chosen for the Lock Screen goes to every desktop with a wallpaper.
fn still_choices(library: &Library, scope: &LiveScope) -> [Option<Choice>; 2] {
    let own = scope.select(library, false, false).item().and_then(|id| {
        let item = library.items.iter().find(|entry| entry.id == id)?;
        (!library.is_private(item)).then_some((still::SceneSlot::Desktop(id), id, item.still_time))
    });
    let covered = own.is_some() || protected(library, scope);
    let lock = library
        .lock_screen()
        .filter(|lock| covered && library.playable_item(Some(lock.item)).is_some())
        .map(|lock| (still::SceneSlot::Lock, lock.item, lock.time));
    [lock, own]
}

#[cfg(test)]
fn still_choice(library: &Library, scope: &LiveScope) -> Option<(ItemId, f32)> {
    still_choices(library, scope).into_iter().flatten().next().map(|(_, id, time)| (id, time))
}

/// A desktop of one display for the tests.
#[cfg(test)]
fn scope(space: &str) -> LiveScope {
    let display = crate::model::scoped_assignment::DisplayKey::parse("12345678-abcd-4abc-8abc-0000000000ff").unwrap();
    LiveScope::desktop(&display, space, true).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::scoped_assignment::ScopedTarget;
    use crate::model::{Assignment, Availability, LockAssignment};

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
            media_revision: None,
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
    fn the_system_picture_never_shows_a_private_wallpaper() {
        let (library, open, _) = private_desktop();
        assert!(protected(&library, &scope("")));
        assert_eq!(still_choice(&library, &scope("")), Some((open, 1.0)));
    }

    #[test]
    fn the_system_picture_follows_a_wallpaper_chosen_for_the_display() {
        let (mut library, open, hidden) = private_desktop();
        library.items.push(entry("/other.mp4", 3.0));
        let other = library.items[2].id;
        let display = ScopedTarget::Display(scope("").display_key().clone());
        for (chosen, expected) in [(other, Some((other, 3.0))), (hidden, Some((open, 1.0)))] {
            let chosen = Assignment { item: Some(chosen), ..Assignment::default() };
            library.placement.display_targets.set_assignment(&display, chosen).unwrap();
            assert_eq!(still_choice(&library, &scope("")), expected);
        }
        library.placement.spaces.insert(String::new(), Assignment { item: Some(other), ..Assignment::default() });
        assert_eq!(still_choice(&library, &scope("")), Some((other, 3.0)), "the desktop has one of its own");
        assert!(!protected(&library, &scope("")));
    }

    #[test]
    fn the_choice_for_the_lock_screen_goes_to_every_desktop_with_a_wallpaper() {
        let (mut library, open, hidden) = private_desktop();
        library.items.push(entry("/other.mp4", 3.0));
        let (other, second) = (library.items[2].id, "12345678-abcd-4abc-8abc-000000000002");
        library.placement.spaces.insert(second.into(), Assignment { item: Some(other), ..Assignment::default() });
        for (lock, default, own) in [
            (None, Some((open, 1.0)), Some((other, 3.0))),
            (Some((open, 2.0)), Some((open, 2.0)), Some((open, 2.0))),
            (Some((other, 5.0)), Some((other, 5.0)), Some((other, 5.0))),
            (Some((hidden, 7.0)), Some((open, 1.0)), Some((other, 3.0))),
        ] {
            library.placement.lock = lock.map(|(item, time)| LockAssignment { item, time });
            assert_eq!(still_choice(&library, &scope("")), default);
            assert_eq!(still_choice(&library, &scope(second)), own);
        }
        library.placement.default.item = None;
        library.placement.safe_default = None;
        library.placement.lock = Some(LockAssignment { item: open, time: 2.0 });
        assert_eq!(still_choice(&library, &scope("")), None, "a desktop without a wallpaper keeps the picture it has");
        assert_eq!(still_choice(&library, &scope(second)), Some((open, 2.0)));
    }

    #[test]
    fn without_its_wallpaper_the_lock_screen_shows_that_of_the_desktop() {
        let (mut library, open, _) = private_desktop();
        library.items.push(entry("/other.mp4", 3.0));
        library.placement.lock = Some(LockAssignment { item: library.items[2].id, time: 5.0 });
        assert_eq!(still_choices(&library, &scope("")).iter().flatten().count(), 2, "both are at hand");
        library.items[2].availability = Availability::Unavailable;
        assert_eq!(still_choice(&library, &scope("")), Some((open, 1.0)));
        library.items.pop();
        assert_eq!(still_choice(&library, &scope("")), Some((open, 1.0)));
    }

    #[test]
    fn neutral_privacy_hold_is_a_real_non_sensitive_image() {
        let dir = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(dir.path().join("control"));
        paths.ensure().expect("owned directories");
        let path = Stills::new(&paths).privacy_hold().expect("neutral wallpaper");
        let bytes = fs::read(path).expect("image");
        let image = crate::media::orient::image_from_bytes(&bytes, 64).expect("valid PNG");
        assert_eq!(CGImage::width(Some(&image)), 64);
        assert_eq!(CGImage::height(Some(&image)), 64);
    }

    #[test]
    fn protected_space_tracks_only_private_unmasked_desktop_assignment() {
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
        assert!(!protected(&library, &scope("")));
        library.placement.lock = Some(LockAssignment { item: hidden_id, time: 1.0 });
        assert!(!protected(&library, &scope("")), "a private choice for the Lock Screen is no desktop takeover");
        library.items[0].availability = Availability::Unavailable;
        assert!(!protected(&library, &scope("")), "nor is a missing one");
        library.items[0].availability = Availability::Available;
        assert_eq!(still_choice(&library, &scope("")), Some((public_id, 2.0)));
        library.placement.lock = None;
        library.placement.default.item = Some(hidden_id);
        assert!(protected(&library, &scope("")));
    }

    #[test]
    fn staged_still_cannot_publish_after_visibility_changes() {
        let dir = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(dir.path().join("control"));
        paths.ensure().expect("directories");
        let mut stills = Stills::new(&paths);
        let mut library = Library::default();
        let mut wallpaper = entry("", 1.0);
        let id = wallpaper.id;
        let media = paths.wallpapers_dir().join(format!("{id}.mp4"));
        fs::write(&media, b"media").expect("owned media");
        wallpaper.path = media.to_string_lossy().into_owned();
        let time = 1.0;
        let source = stills.source(&wallpaper, Visibility::Public).expect("owned source");
        let (old, key) = stills.place(&wallpaper, &source, time, Visibility::Public).expect("owned cache");
        assert!(stills.request(id, &source, time, old.clone(), key).is_some());
        let staged = NamedTempFile::new_in(stills.directory(Visibility::Private).expect("owned staging directory"))
            .expect("staged output");
        let staged_path = staged.path().to_path_buf();
        fs::write(&staged_path, b"picture").expect("fixture");
        let folder = library.create_folder("Vault".into());
        library.set_folder_flags(folder, Some(true), None);
        wallpaper.folder = Some(folder);
        let private = paths.dir_for(DirKind::Wallpapers, Visibility::Private).join(format!("{id}.mp4"));
        fs::rename(&media, &private).expect("privacy move");
        wallpaper.path = private.to_string_lossy().into_owned();
        library.items.push(wallpaper);
        assert!(!stills.complete(id, &old, staged, &library).expect("rejected"));
        assert!(!old.exists() && !staged_path.exists());

        let source = stills.source(&library.items[0], Visibility::Private).expect("private source");
        let (current, key) = stills.place(&library.items[0], &source, time, Visibility::Private).expect("owned cache");
        assert!(stills.request(id, &source, time, current.clone(), key).is_some());
        let staged = NamedTempFile::new_in(stills.directory(Visibility::Private).expect("owned staging directory"))
            .expect("staged output");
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
        item.storage = MediaStorage::ExternalReference { fingerprint: captured.fingerprint };
        item.availability = Availability::Available;
        let id = item.id;
        let mut library = Library { items: vec![item], ..Library::default() };
        let mut stills = Stills::new(&paths);
        let source = stills.source(&library.items[0], Visibility::Public).expect("reference source");
        assert!(direct_image_path(&library.items[0], &source).is_none());
        let (old, key) = stills.place(&library.items[0], &source, 0.0, Visibility::Public).expect("owned cache");
        assert!(old.starts_with(stills.directory(Visibility::Public).expect("cache")) && old != original);
        assert!(stills.request(id, &source, 0.0, old.clone(), key).is_some());
        assert!(!stills.idle());
        let staged = NamedTempFile::new_in(stills.directory(Visibility::Private).expect("owned staging directory"))
            .expect("staged");
        fs::write(staged.path(), b"old snapshot").expect("picture");
        let parked = temp.path().join("parked.jpg");
        fs::rename(&original, &parked).expect("preserve original");
        fs::write(&original, b"new").expect("replacement");
        assert!(!stills.complete(id, &old, staged, &library).expect("reject late stale output"));
        assert!(!old.exists() && stills.idle());
        let captured = crate::import::capture_reference(&paths, &original).expect("explicit relink");
        library.items[0].storage = MediaStorage::ExternalReference { fingerprint: captured.fingerprint };
        let source = stills.source(&library.items[0], Visibility::Public).expect("new source");
        let (new, key) = stills.place(&library.items[0], &source, 0.0, Visibility::Public).expect("owned cache");
        assert_ne!(old, new);
        assert!(stills.request(id, &source, 0.0, new.clone(), key).is_some());
        let staged = NamedTempFile::new_in(stills.directory(Visibility::Private).expect("owned staging directory"))
            .expect("staged");
        fs::write(staged.path(), b"new snapshot").expect("picture");
        assert!(stills.complete(id, &new, staged, &library).expect("publish current"));
        assert_eq!(fs::read(new).unwrap(), b"new snapshot");
        assert_eq!(fs::read(parked).unwrap(), b"old");
        assert_eq!(fs::read(original).unwrap(), b"new");
    }

    #[test]
    fn managed_still_key_and_late_publication_reject_same_path_replacement() {
        let temp = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(temp.path().join("control"));
        paths.ensure().expect("directories");
        let mut item = entry("", 0.0);
        let id = item.id;
        let original = paths.wallpapers_dir().join(format!("{id}.mp4"));
        fs::write(&original, b"old").expect("owned");
        item.path = original.to_string_lossy().into_owned();
        let mut stills = Stills::new(&paths);
        let library = Library { items: vec![item], ..Library::default() };
        let source = stills.source(&library.items[0], Visibility::Public).expect("source");
        let (old, key) = stills.place(&library.items[0], &source, 0.0, Visibility::Public).expect("owned cache");
        assert!(stills.request(id, &source, 0.0, old.clone(), key).is_some());
        let staged = NamedTempFile::new_in(stills.directory(Visibility::Private).expect("owned staging directory"))
            .expect("staged");
        fs::write(staged.path(), b"old picture").unwrap();
        let parked = temp.path().join("preserved.mp4");
        fs::rename(&original, &parked).unwrap();
        fs::write(&original, b"new").unwrap();
        let replacement = stills.source(&library.items[0], Visibility::Public).expect("valid new UUID path");
        let (new, _) = stills.place(&library.items[0], &replacement, 0.0, Visibility::Public).expect("owned cache");
        assert_ne!(old, new, "new inode invalidates full fingerprint key even for same length");
        assert!(!stills.complete(id, &old, staged, &library).unwrap());
        assert!(!old.exists() && !new.exists());
        assert_eq!(fs::read(parked).unwrap(), b"old");
        assert_eq!(fs::read(original).unwrap(), b"new");
    }

    #[test]
    fn swapped_still_cache_directory_is_never_swept_or_used_as_staging() {
        let temp = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(temp.path().join("control"));
        paths.ensure().expect("directories");
        let stills = Stills::new(&paths);
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).expect("user directory");
        let sentinel = outside.join("keep.png");
        fs::write(&sentinel, b"user original").unwrap();
        let parked = temp.path().join("parked-stills");
        let public = paths.stills_dir();
        fs::rename(&public, &parked).unwrap();
        let owned = parked.join("old-cache.png");
        fs::write(&owned, b"cache").unwrap();
        std::os::unix::fs::symlink(&outside, &public).unwrap();
        assert!(stills.directory(Visibility::Public).is_none());
        stills.sweep(std::iter::empty());
        assert_eq!(fs::read(&sentinel).unwrap(), b"user original");
        assert_eq!(fs::read(&owned).unwrap(), b"cache");
        assert!(stills.privacy_hold().is_none());
        assert!(!outside.join("privacy-hold.png").exists());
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

#[cfg(test)]
#[path = "stills_lock_stress.rs"]
mod stills_lock_stress;
