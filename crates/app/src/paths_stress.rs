//! Seeded temporary ownership fixtures: no real user path, mounted user volume,
//! or application process. Exercise production path and cleanup guards.
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde_json::json;
use uuid::Uuid;

use super::{DirKind, Paths, Visibility};
use crate::model::{Item, Library};
use crate::storage;

const DEFAULT_SEED: u32 = 0x8516_fa13;
const STEPS: usize = 32;

struct Rng(u32);

impl Rng {
    fn choose(&mut self, len: usize) -> usize {
        assert!(len > 0);
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        usize::try_from(self.0).unwrap() % len
    }
}

fn seed() -> u32 {
    let seed = match std::env::var("LIVEWALL_QA_SEED") {
        Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SEED,
        Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
    };
    assert_ne!(seed, 0, "LIVEWALL_QA_SEED must be nonzero");
    println!("media ownership property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

fn owned_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn paths(temp: &Path, relocated: bool) -> Paths {
    let paths = Paths::at(temp.join("control"));
    paths.ensure().unwrap();
    if !relocated {
        return paths;
    }
    let parent = temp.join("relocated");
    owned_dir(&parent);
    // Construct a real Ready owner generation via the existing isolated
    // storage helper, not a forged marker or a real system volume.
    let library = Library::default();
    let plan = storage::plan(&paths, &library, &parent, Uuid::from_u128(42)).unwrap();
    let staged = storage::stage(plan, &AtomicBool::new(false), |_, _| {}).unwrap();
    let next = staged.apply_to(&library).unwrap();
    let relocated = paths.with_media_root(next.media_root.as_ref());
    relocated.ensure().unwrap();
    relocated
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    bytes: Vec<u8>,
    identity: (u64, u64),
    modified: (i64, i64),
    links: u64,
    mode: u32,
}

fn stamp(path: &Path) -> Stamp {
    let metadata = fs::symlink_metadata(path).unwrap();
    assert!(metadata.is_file());
    Stamp {
        bytes: fs::read(path).unwrap(),
        identity: (metadata.dev(), metadata.ino()),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        links: metadata.nlink(),
        mode: metadata.mode(),
    }
}

struct Row {
    item: Item,
    own: PathBuf,
    original: Stamp,
}

fn create_row(paths: &Paths, seed: u32, step: usize, relocated: bool, revision: bool) -> Row {
    let serial = u128::try_from(step + 1).unwrap() + if relocated { 1024 } else { 0 };
    let id = Uuid::from_u128(u128::from(seed) << 64 | serial);
    let revision = revision.then(|| Uuid::from_u128(u128::from(seed) << 32 | (serial + 8192)));
    let name = match revision {
        Some(revision) => format!("{id}--{revision}.png"),
        None => format!("{id}.png"),
    };
    let own = paths.owned_media_dir(Visibility::Private).unwrap().join(name);
    fs::write(&own, format!("managed fixture {seed} {step}")).unwrap();
    let item: Item = serde_json::from_value(json!({
        "id":id,"kind":"image","path":own,"title":"fixture","added_at":"2026-01-01T00:00:00Z",
        "media_revision":revision
    }))
    .unwrap();
    assert_eq!(paths.managed_item_path(&item, Visibility::Private).unwrap(), own);
    let original = stamp(&own);
    Row { item, own, original }
}

struct Foreign {
    private: PathBuf,
    wallpaper: PathBuf,
    cleanup_trap: PathBuf,
    source: Stamp,
    trap: Stamp,
}

fn foreign(temp: &Path, row: &Row, step: usize) -> Foreign {
    let private = temp.join(format!("not-owned-{step}"));
    let leaf = private.join("Wallpapers");
    owned_dir(&private);
    owned_dir(&leaf);
    owned_dir(&private.join("Incoming"));
    let wallpaper = leaf.join(row.own.file_name().unwrap());
    // Correct UUID/revision name, real directory and regular single-link
    // file are still not authorization if the private parent is redirected.
    fs::write(&wallpaper, b"unrelated original").unwrap();
    let cleanup_trap = leaf.join(format!("{}.optimize.mp4", Uuid::from_u128(10_000 + u128::try_from(step).unwrap())));
    fs::write(&cleanup_trap, b"unrelated valid-looking unfinished file").unwrap();
    let source = stamp(&wallpaper);
    let trap = stamp(&cleanup_trap);
    Foreign { private, wallpaper, cleanup_trap, source, trap }
}

impl Foreign {
    fn assert_unchanged(&self) {
        assert_eq!(stamp(&self.wallpaper), self.source);
        assert_eq!(stamp(&self.cleanup_trap), self.trap);
        assert_eq!(fs::metadata(&self.private).unwrap().mode() & 0o777, 0o700);
    }
}

fn directory_alias(paths: &Paths, row: &Row, foreign: &Foreign, parent: bool) {
    let alias = if parent { paths.media_private_dir() } else { row.own.parent().unwrap().to_path_buf() };
    let held = alias.with_file_name("held-owned-guard-fixture");
    let redirected = if parent { foreign.private.as_path() } else { foreign.wallpaper.parent().unwrap() };
    fs::rename(&alias, &held).unwrap();
    std::os::unix::fs::symlink(redirected, &alias).unwrap();
    assert!(paths.owned_media_dir(Visibility::Private).is_err());
    assert!(paths.managed_item_path(&row.item, Visibility::Private).is_err());
    if parent {
        assert!(paths.owned_media_scratch().is_err());
        // Relocated media and control-root cache directories are independent.
        assert_eq!(paths.owned_cache_dir(DirKind::Thumbs, Visibility::Private).is_ok(), paths.media_root().is_some());
    }
    paths.discard_unfinished();
    foreign.assert_unchanged();
    let old = if parent { held.join("Wallpapers") } else { held.clone() };
    assert_eq!(stamp(&old.join(row.own.file_name().unwrap())), row.original);
    fs::remove_file(&alias).unwrap();
    fs::rename(held, alias).unwrap();
}

fn file_alias(paths: &Paths, row: &Row, foreign: &Foreign, hardlink: bool) {
    let old = row.own.with_file_name("original-fixture-held.png");
    fs::rename(&row.own, &old).unwrap();
    if hardlink {
        fs::hard_link(&foreign.wallpaper, &row.own).unwrap();
    } else {
        std::os::unix::fs::symlink(&foreign.wallpaper, &row.own).unwrap();
    }
    assert!(paths.managed_item_path(&row.item, Visibility::Private).is_err());
    assert_eq!(stamp(&old), row.original);
    fs::remove_file(&row.own).unwrap();
    fs::rename(old, &row.own).unwrap();
}

fn wrong_revision(paths: &Paths, row: &Row, variant: usize) {
    let mut invalid = row.item.clone();
    invalid.media_revision = match variant {
        0 => Some(Uuid::nil()),
        1 => Some(Uuid::from_u128(987_654)),
        _ if row.item.media_revision.is_some() => None,
        _ => Some(Uuid::from_u128(987_653)),
    };
    assert_ne!(invalid.media_revision, row.item.media_revision);
    assert!(paths.managed_item_path(&invalid, Visibility::Private).is_err());
    assert!(paths.managed_item_path(&row.item, Visibility::Public).is_err());
}

fn wrong_mode(paths: &Paths, row: &Row) {
    let private = paths.media_private_dir();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(paths.owned_media_dir(Visibility::Private).is_err());
    assert!(paths.managed_item_path(&row.item, Visibility::Private).is_err());
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
}

fn wrong_generation(paths: &Paths, row: &Row) {
    if let Some(media) = paths.media_root() {
        let mut wrong = media.clone();
        wrong.generation = Uuid::from_u128(999_999);
        let invalid = paths.with_media_root(Some(&wrong));
        assert!(invalid.owned_media_dir(Visibility::Private).is_err());
        assert!(invalid.managed_item_path(&row.item, Visibility::Private).is_err());
        invalid.discard_unfinished();
    } else {
        wrong_revision(paths, row, 0);
    }
}

#[test]
fn seeded_private_media_revision_and_ancestor_aliases_never_authorize_foreign_cleanup() {
    let seed = seed();
    let mut rng = Rng(seed);
    for relocated in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path(), relocated);
        for step in 0..STEPS {
            let row = create_row(&paths, seed, step, relocated, rng.choose(2) == 0);
            let foreign = foreign(temp.path(), &row, step);
            // Cycle every adversarial class, with independently seeded
            // revision and case order. Restore only our own fixture paths.
            match (step + usize::try_from(seed % 8).unwrap()) % 8 {
                0 => directory_alias(&paths, &row, &foreign, true),
                1 => directory_alias(&paths, &row, &foreign, false),
                2 => file_alias(&paths, &row, &foreign, false),
                3 => file_alias(&paths, &row, &foreign, true),
                4 => wrong_revision(&paths, &row, rng.choose(3)),
                5 => wrong_mode(&paths, &row),
                6 => wrong_generation(&paths, &row),
                _ => {
                    let mut forged = row.item.clone();
                    forged.path = foreign.wallpaper.to_string_lossy().into_owned();
                    assert!(paths.managed_item_path(&forged, Visibility::Private).is_err());
                }
            }
            assert_eq!(
                paths.managed_item_path(&row.item, Visibility::Private).unwrap(),
                row.own,
                "original verification seed={seed} step={step} relocated={relocated}"
            );
            assert_eq!(stamp(&row.own), row.original, "original changed seed={seed} step={step}");
            foreign.assert_unchanged();
            fs::remove_file(&row.own).unwrap();
        }
    }
}
