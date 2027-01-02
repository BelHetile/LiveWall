//! Independent bounded mixed-direction privacy batch adversaries. Use only
//! synthetic temporary owned roots and actual descriptor-relative journal
//! helpers; never construct App/Desktop, open a user file or operate macOS
//! wallpaper/Lock Screen state.
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::json;
use uuid::Uuid;

use super::{Directories, Journal, Plan, move_exact, recover};
use crate::control::ControlLock;
use crate::model::{Item, Library};
use crate::paths::{Paths, Visibility};

const DEFAULT_SEED: u32 = 0x5ca7_61b9;
const CASES: usize = 16;

struct Rng(u32);

impl Rng {
    fn choose(&mut self, len: usize) -> usize {
        assert!(len > 0);
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        usize::try_from(self.0).unwrap() % len
    }

    fn shuffle<T>(&mut self, values: &mut [T]) {
        for end in (1..values.len()).rev() {
            values.swap(end, self.choose(end + 1));
        }
    }
}

fn seed() -> u32 {
    let seed = match std::env::var("LIVEWALL_QA_SEED") {
        Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SEED,
        Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
    };
    assert_ne!(seed, 0, "LIVEWALL_QA_SEED must be nonzero");
    println!("privacy relocation property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

#[derive(Debug, PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    modified: (i64, i64),
    links: u64,
    mode: u32,
    bytes: Option<Vec<u8>>,
}

fn file_stamp(path: &Path) -> FileStamp {
    let meta = fs::symlink_metadata(path).unwrap();
    assert!(meta.is_file() || meta.is_dir(), "unexpected synthetic fixture alias: {path:?}");
    FileStamp {
        device: meta.dev(),
        inode: meta.ino(),
        modified: (meta.mtime(), meta.mtime_nsec()),
        links: meta.nlink(),
        mode: meta.mode(),
        bytes: meta.is_file().then(|| fs::read(path).unwrap()),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Evidence {
    root: FileStamp,
    child: Option<FileStamp>,
}

fn evidence(path: &Path) -> Option<Evidence> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("fixture read failed: {error}"),
        Ok(meta) => Some(Evidence {
            root: file_stamp(path),
            child: meta.is_dir().then(|| file_stamp(&path.join("index.html"))),
        }),
    }
}

struct Row {
    id: Uuid,
    old_private: bool,
    new_private: bool,
    public: PathBuf,
    private: PathBuf,
    proof: Evidence,
}
impl Row {
    fn changed(&self) -> bool {
        self.old_private != self.new_private
    }

    fn final_path(&self, committed: bool) -> &Path {
        let private = if committed { self.new_private } else { self.old_private };
        if private { &self.private } else { &self.public }
    }

    fn staged_path(&self, stage: &Path) -> PathBuf {
        stage.join(self.public.file_name().unwrap())
    }

    fn assert_final(&self, committed: bool, stage: &Path, library: &Library, step: usize) {
        let expected = self.final_path(committed);
        let item = library.items.iter().find(|item| item.id == self.id).unwrap();
        assert_eq!(Path::new(&item.path), expected, "path authority at case {step}");
        assert_eq!(library.is_private(item), if committed { self.new_private } else { self.old_private });
        assert_eq!(evidence(expected).as_ref(), Some(&self.proof), "inode/content at case {step}");
        for absent in [&self.public, &self.private, &self.staged_path(stage)] {
            if absent != expected {
                assert!(evidence(absent).is_none(), "unexpected second path {absent:?} at case {step}");
            }
        }
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    control: ControlLock,
    paths: Paths,
    owner: Uuid,
    before: Library,
    candidate: Library,
    rows: Vec<Row>,
    sentinels: [(PathBuf, Evidence); 2],
}

impl Fixture {
    fn new(rng: &mut Rng, seed: u32, step: usize) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("control"));
        let control = ControlLock::acquire(paths.control_dir()).unwrap();
        let startup = control.bootstrap(&paths).unwrap();
        let paths = startup.paths;
        let owner = startup.owner;
        let mut before = startup.library;
        let public_folder = before.create_folder("Public".into());
        let private_folder = before.create_folder("Private".into());
        assert!(before.set_folder_flags(private_folder, Some(true), Some(true)));
        let public = paths.owned_media_dir(Visibility::Public).unwrap();
        let private = paths.owned_media_dir(Visibility::Private).unwrap();
        let count = rng.choose(5) + 4;
        let mut rows = Vec::new();
        for index in 0..count {
            let serial = u128::try_from(step * 16 + index + 1).unwrap();
            let id = Uuid::from_u128((u128::from(seed) << 64) | serial);
            let old_private = if index < 2 { index == 1 } else { rng.choose(2) == 1 };
            // Every batch crosses both directions and keeps at least one
            // unchanged row; the remaining rows are independently varied.
            let new_private = if index < 2 {
                !old_private
            } else if index == count - 1 {
                old_private
            } else {
                rng.choose(2) == 1
            };
            let web = index == 2 && step.is_multiple_of(2);
            let revision =
                (!web && rng.choose(2) == 1).then(|| Uuid::from_u128((u128::from(seed) << 32) | (serial + 4096)));
            let leaf = if web {
                id.to_string()
            } else if let Some(revision) = revision {
                format!("{id}--{revision}.png")
            } else {
                format!("{id}.png")
            };
            let public = public.join(&leaf);
            let private = private.join(&leaf);
            let old = if old_private { &private } else { &public };
            let bytes = format!("fixture seed={seed} case={step} row={index}");
            if web {
                fs::create_dir(old).unwrap();
                fs::set_permissions(old, fs::Permissions::from_mode(0o700)).unwrap();
                fs::write(old.join("index.html"), bytes).unwrap();
            } else {
                fs::write(old, bytes).unwrap();
            }
            let item: Item = serde_json::from_value(json!({
                "id":id, "kind":if web {"web"} else {"image"}, "path":old,
                "title":format!("Fixture {index}"), "added_at":"1970-01-01T00:00:00Z",
                "folder":if old_private {private_folder} else {public_folder},
                "media_revision":revision
            }))
            .unwrap();
            before.items.push(item);
            let proof = evidence(old).unwrap();
            rows.push(Row { id, old_private, new_private, public, private, proof });
        }
        let mut candidate = before.clone();
        for item in &mut candidate.items {
            let row = rows.iter().find(|row| row.id == item.id).unwrap();
            item.folder = Some(if row.new_private { private_folder } else { public_folder });
        }
        // Independent expected identity is UUID, not row ordering in either
        // persisted document or input candidate.
        rng.shuffle(&mut candidate.items);
        control.commit(&paths.library_file(), &before).unwrap();
        let sentinel = |root: &Path| {
            let file = root.join("unrelated-fixture.txt");
            fs::write(&file, b"sentinel distinct from every wallpaper UUID").unwrap();
            let proof = evidence(&file).unwrap();
            (file, proof)
        };
        let sentinels = [sentinel(&public), sentinel(&private)];
        Self { _temp: temp, control, paths, owner, before, candidate, rows, sentinels }
    }

    fn manifest_bytes(&self) -> Vec<u8> {
        fs::read(self.paths.library_file()).unwrap()
    }

    fn assert_sentinels(&self) {
        for (path, proof) in &self.sentinels {
            assert_eq!(evidence(path).as_ref(), Some(proof));
        }
    }

    fn snapshot(&self, stage: &Path) -> Vec<Option<Evidence>> {
        self.rows
            .iter()
            .flat_map(|row| [row.public.clone(), row.private.clone(), row.staged_path(stage)])
            .map(|path| evidence(&path))
            .collect()
    }

    fn assert_final(&self, committed: bool, stage: &Path, next: &Library, step: usize) {
        let expected = if committed { next } else { &self.before };
        for row in &self.rows {
            row.assert_final(committed, stage, expected, step);
        }
        assert_eq!(self.control.transaction_manifest().unwrap(), *expected);
        self.assert_sentinels();
    }
}

fn collision_at(f: &Fixture, other: &Path, step: usize) -> Evidence {
    assert!(!other.exists());
    fs::write(other, format!("foreign occupied fixture at case {step}")).unwrap();
    f.assert_sentinels();
    evidence(other).unwrap()
}

fn plan(fixture: &Fixture, step: usize) -> (Plan, Library) {
    let mut next = fixture.candidate.clone();
    if step.is_multiple_of(4) {
        let blocker = fixture.rows[1].final_path(true);
        let occupied = collision_at(fixture, blocker, step);
        let durable = fixture.manifest_bytes();
        assert!(Plan::prepare(&fixture.paths, &fixture.before, &mut next, fixture.owner).is_err());
        assert_eq!(next, fixture.candidate, "a refused plan may not rewrite any candidate path");
        assert_eq!(fixture.manifest_bytes(), durable);
        assert_eq!(evidence(blocker).as_ref(), Some(&occupied));
        fs::remove_file(blocker).unwrap(); // only our synthetic blocker
    }
    let plan = Plan::prepare(&fixture.paths, &fixture.before, &mut next, fixture.owner).unwrap().unwrap();
    let expected: BTreeSet<_> = fixture.rows.iter().filter(|row| row.changed()).map(|row| row.id).collect();
    assert_eq!(plan.ids().into_iter().collect::<BTreeSet<_>>(), expected);
    for row in &fixture.rows {
        let candidate = next.items.iter().find(|item| item.id == row.id).unwrap();
        assert_eq!(Path::new(&candidate.path), row.final_path(true));
    }
    (plan, next)
}

/// Model a crash after a proper owner journal but only a prefix/permutation
/// of descriptors was staged, versus after durable authority and a partially
/// completed final publication. No process-kill/power-loss simulation.
fn interrupted(
    f: &Fixture,
    plan: &Plan,
    next: &Library,
    rng: &mut Rng,
    committed: bool,
    cut: Option<usize>,
) -> (PathBuf, Vec<Uuid>) {
    let dirs = Directories::open(&f.paths).unwrap();
    let mut order: Vec<_> = plan.moves.iter().collect();
    rng.shuffle(&mut order);
    let count = cut.unwrap_or_else(|| rng.choose(order.len() - 1) + 1);
    let (stage, pending): (_, Vec<_>) = if committed {
        let prepared = plan.begin(&f.control, &f.paths, &f.before, next, f.owner).unwrap();
        prepared.verify(&f.control, &f.paths, &f.before, next, f.owner).unwrap();
        let stage = dirs.open_stage(plan.operation, prepared.journal.stage).unwrap().unwrap();
        // Both directions must be fully absent from *both* final directories
        // before the manifest replacement can authorize publication.
        for entry in &order {
            let row = f.rows.iter().find(|row| row.id == entry.id).unwrap();
            assert!(evidence(&row.public).is_none() && evidence(&row.private).is_none());
        }
        f.control
            .commit_checked(&f.paths.library_file(), next, || {
                prepared.verify(&f.control, &f.paths, &f.before, next, f.owner)
            })
            .unwrap();
        for entry in &order[..count] {
            move_exact(&stage, dirs.side(!entry.from_private), entry).unwrap();
        }
        (stage, order[count..].iter().map(|entry| entry.id).collect())
    } else {
        let stage = dirs.create_stage(plan.operation).unwrap();
        let journal = Journal { plan: plan.clone(), stage: stage.id };
        f.control.record_privacy_journal(&journal).unwrap();
        for entry in &order[..count] {
            move_exact(dirs.side(entry.from_private), &stage, entry).unwrap();
        }
        (stage, order[..count].iter().map(|entry| entry.id).collect())
    };
    dirs.sync(Some(&stage)).unwrap();
    (stage.path, pending)
}

fn assert_refusal_without_moving(f: &Fixture, stage: &Path, library: &Library) {
    let before = f.snapshot(stage);
    let durable = f.manifest_bytes();
    let journal = f.control.privacy_journal::<Journal>().unwrap();
    assert!(recover(&f.control, &f.paths, library, f.owner).is_err());
    assert_eq!(f.snapshot(stage), before, "recovery must preflight the complete batch");
    assert_eq!(f.manifest_bytes(), durable);
    assert_eq!(f.control.privacy_journal::<Journal>().unwrap(), journal);
    f.assert_sentinels();
}

fn adversary(f: &Fixture, stage: &Path, expected: &Library, pending: &[Uuid], committed: bool, step: usize) {
    match step % 4 {
        0 | 1 => {
            // At least one real member is still staged. Choose a last or
            // first target in the randomized set; a collision anywhere must
            // refuse the entire recovery preflight instead of partly moving.
            let id = pending[if step.is_multiple_of(2) { pending.len() - 1 } else { 0 }];
            let row = f.rows.iter().find(|row| row.id == id).unwrap();
            let blocker = row.final_path(committed);
            let occupied = collision_at(f, blocker, step);
            assert_refusal_without_moving(f, stage, expected);
            assert_eq!(evidence(blocker).as_ref(), Some(&occupied));
            fs::remove_file(blocker).unwrap();
        }
        2 => {
            // Correct-looking stage directory at a different inode is not
            // authority. Preserve the actual parked stage and fake sentinel.
            let parked = stage.with_file_name("parked-operation-stage");
            fs::rename(stage, &parked).unwrap();
            fs::create_dir(stage).unwrap();
            fs::set_permissions(stage, fs::Permissions::from_mode(0o700)).unwrap();
            let fake = stage.join("unrelated-stage-file");
            fs::write(&fake, b"synthetic foreign replacement").unwrap();
            let proof = evidence(&fake).unwrap();
            let parked_before = f.snapshot(&parked);
            assert_refusal_without_moving(f, stage, expected);
            assert_eq!(f.snapshot(&parked), parked_before);
            assert_eq!(evidence(&fake).as_ref(), Some(&proof));
            fs::remove_file(fake).unwrap();
            fs::remove_dir(stage).unwrap();
            fs::rename(parked, stage).unwrap();
        }
        _ => {
            // A *third durable manifest* without one of the moved wallpapers
            // must not be guessed from which files happen to exist. Restore
            // only our fixture authority after proving the refusal.
            let mut third = expected.clone();
            third.items.retain(|item| item.id != pending[0]);
            f.control.commit(&f.paths.library_file(), &third).unwrap();
            assert_refusal_without_moving(f, stage, &third);
            f.control.commit(&f.paths.library_file(), expected).unwrap();
        }
    }
}

#[test]
fn restart_recovers_every_publication_prefix_on_both_sides_of_the_manifest_commit() {
    let seed = seed();
    for committed in [false, true] {
        let mut cut = 0;
        loop {
            let mut rng = Rng(seed);
            let f = Fixture::new(&mut rng, seed, 1);
            let (plan, next) = plan(&f, 1);
            let moves = plan.moves.len();
            let (stage, _) = interrupted(&f, &plan, &next, &mut rng, committed, Some(cut));
            let authoritative = if committed { &next } else { &f.before };
            assert_eq!(f.control.bootstrap(&f.paths).unwrap().library, *authoritative);
            f.assert_final(committed, &stage, &next, cut);
            assert!(!stage.exists());
            assert!(f.control.privacy_journal::<Journal>().unwrap().is_none());
            if cut == moves {
                break;
            }
            cut += 1;
        }
    }
}

#[test]
fn seeded_mixed_direction_relocation_adversaries_preserve_exact_authority_and_inodes() {
    let seed = seed();
    let mut rng = Rng(seed);
    for step in 0..CASES {
        println!("mixed privacy transaction case={step} seed={seed}");
        let fixture = Fixture::new(&mut rng, seed, step);
        let (plan, next) = plan(&fixture, step);
        let committed = (step / 4).is_multiple_of(2);
        let (stage, pending) = interrupted(&fixture, &plan, &next, &mut rng, committed, None);
        let authority = if committed { &next } else { &fixture.before };
        adversary(&fixture, &stage, authority, &pending, committed, step);
        let startup = fixture.control.bootstrap(&fixture.paths).unwrap();
        assert_eq!(startup.library, *authority, "bootstrap must recover the exact authority");
        fixture.assert_final(committed, &stage, &next, step);
        assert!(fixture.control.privacy_journal::<Journal>().unwrap().is_none());
        assert!(!stage.exists());
        let final_state = fixture.snapshot(&stage);
        let bytes = fixture.manifest_bytes();
        // Reopening/repeating recovery must not delete an unrelated file or
        // mutate the already resolved media/manifest after journal retirement.
        recover(&fixture.control, &fixture.paths, authority, fixture.owner).unwrap();
        assert_eq!(fixture.snapshot(&stage), final_state);
        assert_eq!(fixture.manifest_bytes(), bytes);
        fixture.assert_sentinels();
    }
}
