use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use scene::GpuContext;

use crate::engine::Engine;
use crate::engine::desktop::{self, Target};
use crate::engine::node::Node;
use crate::engine::still::{self, SceneStill};
use crate::model::{Item, ItemId, ItemKind, Library};
use crate::paths::{DirKind, Paths, Visibility};
use crate::platform::spaces;

const STILL_EXTENSION: &str = "png";

pub enum Still {
    Ready(String),
    Pending(String),
}

pub struct Stills {
    public_dir: PathBuf,
    private_dir: PathBuf,
    pending: HashSet<String>,
    scene_jobs: HashSet<String>,
    scene_assets: Option<PathBuf>,
    scene_viewport: (u32, u32),
}

impl Stills {
    pub fn new(paths: &Paths) -> Self {
        return Self {
            public_dir: paths.dir_for(DirKind::Stills, Visibility::Public),
            private_dir: paths.dir_for(DirKind::Stills, Visibility::Private),
            pending: HashSet::new(),
            scene_jobs: HashSet::new(),
            scene_assets: None,
            scene_viewport: (1920, 1080),
        };
    }

    pub fn configure_scene(&mut self, assets: Option<PathBuf>, viewport: (u32, u32)) {
        self.scene_assets = assets;
        self.scene_viewport = viewport;
    }

    pub fn has_scene_jobs(&self) -> bool {
        return !self.scene_jobs.is_empty();
    }

    pub fn ensure(
        &mut self,
        item: &Item,
        time: f64,
        visibility: Visibility,
        scene_gpu: Option<Arc<GpuContext>>,
    ) -> Still {
        if item.kind == ItemKind::Image && still::accepts(&item.path) {
            return Still::Ready(item.path.clone());
        }
        let key = still::cache_key(&item.path, still::mtime_secs(&item.path), time);
        let dir = match visibility {
            Visibility::Public => &self.public_dir,
            Visibility::Private => &self.private_dir,
        };
        let dest = still::cache_file(dir, &key);
        let path = dest.to_string_lossy().into_owned();
        if dest.exists() {
            return Still::Ready(path);
        }
        if self.pending.insert(path.clone()) {
            let scene_still = (item.kind == ItemKind::Scene).then(|| {
                self.scene_jobs.insert(path.clone());
                return SceneStill {
                    shared: self.scene_assets.clone(),
                    viewport: self.scene_viewport,
                    gpu: scene_gpu,
                };
            });
            still::generate(item, time, dest, scene_still);
        }
        return Still::Pending(path);
    }

    pub fn ensure_snapshot(
        &mut self,
        item: &Item,
        version: u64,
        time: f64,
        visibility: Visibility,
        image: &CFRetained<CGImage>,
    ) -> Still {
        let key = still::cache_key(
            &format!("live:{}:{version}", item.path),
            still::mtime_secs(&item.path),
            time,
        );
        let dir = match visibility {
            Visibility::Public => &self.public_dir,
            Visibility::Private => &self.private_dir,
        };
        let dest = still::cache_file(dir, &key);
        let path = dest.to_string_lossy().into_owned();
        if dest.exists() {
            return Still::Ready(path);
        }
        let written = crate::media::encode_image(image, "public.png", "still")
            .and_then(|bytes| crate::atomic::write(&dest, &bytes));
        return match written {
            Ok(()) => Still::Ready(path),
            Err(error) => {
                tracing::warn!(%error, item = %item.id, "cannot write wallpaper still");
                self.ensure(item, time, visibility, None)
            }
        };
    }

    pub fn settle(&mut self, path: &str) {
        self.pending.remove(path);
        self.scene_jobs.remove(path);
    }

    pub fn sweep<'a>(&'a self, in_use: impl Iterator<Item = &'a str>) {
        let keep: HashSet<OsString> = in_use
            .chain(self.pending.iter().map(String::as_str))
            .filter_map(|path| Path::new(path).file_name().map(OsString::from))
            .collect();
        for dir in [&self.public_dir, &self.private_dir] {
            sweep_dir(dir, &keep);
        }
    }
}

fn sweep_dir(dir: &Path, keep: &HashSet<OsString>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if keep.contains(&entry.file_name())
            || path
                .extension()
                .is_none_or(|extension| extension != STILL_EXTENSION)
        {
            continue;
        }
        if let Err(error) = fs::remove_file(&path) {
            tracing::warn!(%error, path = %path.display(), "cannot remove unused still");
        }
    }
}

impl Engine {
    pub fn refresh_desktop(&mut self, library: &Library, force: bool) {
        if crate::dev::isolated() {
            return;
        }
        let (targets, stills) = self.desktop_stills(library);
        self.desktop.update(self.mtm, &targets, &stills, force);
        self.sweep_stills();
    }

    pub fn on_unlock(&mut self, library: &Library) {
        if crate::dev::isolated() {
            return;
        }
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
            if targets
                .iter()
                .any(|target| target.space == surface.spec.key.space)
            {
                continue;
            }
            targets.push(Target {
                space: surface.spec.key.space.clone(),
                display_id: self.display.id,
            });
        }
        return targets;
    }

    pub fn on_still_ready(&mut self, item: ItemId, path: &str, library: &Library) {
        self.stills.settle(path);
        self.finish_unload_wait(item, path, library);
        self.release_gpu_if_idle();
        self.refresh_desktop(library, false);
    }

    pub fn on_still_failed(&mut self, path: &str) {
        self.stills.settle(path);
        self.release_gpu_if_idle();
    }

    fn sweep_stills(&self) {
        self.stills
            .sweep(self.desktop.stills_in_use().chain(self.unload.stills()));
    }

    fn desktop_stills(&mut self, library: &Library) -> (Vec<Target>, BTreeMap<String, String>) {
        let targets = self.desktop_targets();
        let (stills, blanked) = self.resolve_stills(library, &targets);
        self.desktop.revert(self.mtm, &blanked);
        return (targets, stills);
    }

    fn resolve_stills(
        &mut self,
        library: &Library,
        targets: &[Target],
    ) -> (BTreeMap<String, String>, Vec<String>) {
        let spaces = spaces::names(&self.topology);
        let mut stills = BTreeMap::new();
        let mut blanked = Vec::new();
        for target in targets {
            let Some((item_id, time)) = still_choice(library, &spaces, &target.space, self.reveal)
            else {
                if library.blanked(&target.space) {
                    blanked.push(target.space.clone());
                }
                continue;
            };
            let Some(item) = library.item(item_id) else {
                continue;
            };
            let snapshot = self.nodes.get(&item_id).and_then(|node| match node {
                Node::Page(page) => page
                    .snapshot()
                    .map(|(image, version)| (image.clone(), version)),
                Node::Scene(scene) => scene
                    .snapshot()
                    .map(|(image, version)| (image.clone(), version)),
                _ => None,
            });
            if item.kind == ItemKind::Scene && snapshot.is_none() {
                if let Some(unloaded) = self.unload.unloaded.get(&item_id) {
                    stills.insert(target.space.clone(), unloaded.still.clone());
                    continue;
                }
                if self
                    .nodes
                    .get(&item_id)
                    .is_some_and(|node| node.scene().is_some())
                {
                    continue;
                }
            }
            let still = match snapshot {
                Some((image, version)) => self.stills.ensure_snapshot(
                    item,
                    version,
                    f64::from(time),
                    library.visibility(item),
                    &image,
                ),
                None => self.ensure_still(item, f64::from(time), library.visibility(item)),
            };
            if let Still::Ready(path) = still {
                stills.insert(target.space.clone(), path);
            }
        }
        return (stills, blanked);
    }
}

impl Engine {
    pub(super) fn ensure_still(&mut self, item: &Item, time: f64, visibility: Visibility) -> Still {
        if item.kind == ItemKind::Scene
            && matches!(
                self.scene_states.get(&item.id),
                Some(crate::engine::scene::SceneUiState::Failed { .. })
            )
        {
            let picture = item.picture();
            if Path::new(&picture).is_file() {
                return Still::Ready(picture);
            }
        }
        self.stills
            .configure_scene(self.scene_assets.clone(), self.display_px());
        let gpu = (item.kind == ItemKind::Scene)
            .then(|| self.ensure_gpu())
            .flatten();
        let still = self.stills.ensure(item, time, visibility, gpu);
        self.release_gpu_if_idle();
        return still;
    }
}

pub fn still_choice(
    library: &Library,
    spaces: &[String],
    space: &str,
    reveal: bool,
) -> Option<(ItemId, f32)> {
    let shown = |id: &ItemId| reveal || !library.is_private_id(*id);
    if let Some(lock) = library.placement.lock
        && let Some(item) = library.playable_item(Some(lock.item).filter(shown))
    {
        return Some((item, lock.time));
    }
    library.playable_item(library.resolve(Some(space), reveal))?;
    let lock = library.followed(spaces, reveal)?;
    return Some((lock.item, lock.time));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Assignment, ItemKind, LockAssignment};

    fn still(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"png").expect("write still");
        return path;
    }

    fn entry(path: &str, still_time: f32) -> crate::model::Item {
        return crate::model::Item {
            id: uuid::Uuid::new_v4(),
            kind: ItemKind::Video,
            path: path.to_string(),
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
            hotkey: None,
            favorite: false,
            used_at: None,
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
            workshop: None,
            properties: BTreeMap::new(),
            bytes: None,
        };
    }

    fn desktops() -> Vec<String> {
        return vec!["S".into(), "T".into()];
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
    fn the_desktop_picture_follows_what_the_desktop_shows() {
        let (library, open, hidden) = private_desktop();
        assert_eq!(
            still_choice(&library, &desktops(), "S", true),
            Some((hidden, 4.0))
        );
        assert_eq!(
            still_choice(&library, &desktops(), "S", false),
            Some((open, 1.0)),
            "hidden from the desktop: public stand-in"
        );
    }

    #[test]
    fn a_private_lock_screen_follows_the_same_rule() {
        let (mut library, open, hidden) = private_desktop();
        library.placement.lock = Some(LockAssignment {
            item: hidden,
            time: 7.0,
        });
        assert_eq!(
            still_choice(&library, &desktops(), "S", true),
            Some((hidden, 7.0))
        );
        assert_eq!(
            still_choice(&library, &desktops(), "S", false),
            Some((open, 1.0))
        );
        library.placement.lock = Some(LockAssignment {
            item: open,
            time: 2.0,
        });
        assert_eq!(
            still_choice(&library, &desktops(), "S", false),
            Some((open, 2.0))
        );
    }

    #[test]
    fn a_private_desktop_with_no_stand_in_is_left_off_the_still() {
        let mut library = Library::default();
        let vault = library.create_folder("Vault".into());
        library.set_folder_flags(vault, Some(true), None);
        let mut hidden = entry("/hidden.mp4", 4.0);
        hidden.folder = Some(vault);
        let id = hidden.id;
        library.items.push(hidden);
        library.placement.default.item = Some(id);
        assert_eq!(still_choice(&library, &desktops(), "S", false), None);
        assert_eq!(
            still_choice(&library, &desktops(), "S", true),
            Some((id, 4.0))
        );
    }

    #[test]
    fn every_desktop_gets_the_same_lock_screen() {
        let (mut library, open, hidden) = private_desktop();
        let own = |item| Assignment {
            item: Some(item),
            geometry_override: None,
        };
        let picture = |library: &Library| {
            return ["S", "T"].map(|space| still_choice(library, &desktops(), space, true));
        };
        library.placement.spaces.insert("S".into(), own(open));
        assert_eq!(picture(&library), [Some((hidden, 4.0)); 2]);
        library.placement.default.item = None;
        assert_eq!(picture(&library), [Some((open, 1.0)), None]);
        library.placement.spaces.insert("T".into(), own(hidden));
        assert_eq!(picture(&library), [Some((open, 1.0)); 2]);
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
