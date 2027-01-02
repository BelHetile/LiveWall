//! Opt-in native IPC regressions for atomic privacy relocation. Every media
//! asset/control root is a disposable local fixture; no wallpaper is applied,
//! no actual authentication is requested and no user data is opened.
#![cfg(feature = "test-support")]

mod support;

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use livewall::proto::{ErrorCode, Request, ResponseBody};
use serde_json::{Value, json};
use support::Sandbox;

fn command(value: Value) -> Request {
    serde_json::from_value(value).expect("well-formed fixture request")
}

fn refusal(app: &Sandbox, request: Request) -> ErrorCode {
    let ResponseBody::Err(body) = app.request(request).body else { panic!("unexpected success") };
    body.code
}

fn idle(app: &Sandbox) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if app.ok(command(json!({"cmd":"storage-get"})))["media-jobs-idle"] == true {
            return;
        }
        assert!(Instant::now() < deadline, "synthetic jobs did not settle");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn inactive(app: &Sandbox) {
    let status = app.ok(Request::Status);
    assert_eq!(status["current"], Value::Null);
    assert_eq!(status["playing"], 0);
}

fn manifest(app: &Sandbox) -> PathBuf {
    app.data_dir().join("library.json")
}

fn document(app: &Sandbox) -> Value {
    serde_json::from_slice(&fs::read(manifest(app)).unwrap()).unwrap()
}

fn row<'a>(library: &'a Value, id: &str) -> &'a Value {
    library["items"].as_array().unwrap().iter().find(|row| row["id"] == id).expect("fixture item")
}

fn folder<'a>(library: &'a Value, id: &str) -> Option<&'a Value> {
    library["folders"].as_array().unwrap().iter().find(|row| row["id"] == id)
}

fn path(row: &Value) -> PathBuf {
    PathBuf::from(row["path"].as_str().unwrap())
}

fn journal(app: &Sandbox) -> PathBuf {
    app.data_dir().join("privacy-relocation.json")
}

fn fault(app: &Sandbox, point: &str) -> PathBuf {
    assert!(matches!(point, "library-before" | "library-after"));
    idle(app);
    let marker = app.data_dir().join("test-save-fault");
    assert!(!marker.exists());
    fs::write(&marker, point).unwrap();
    marker
}

#[derive(Debug, PartialEq, Eq)]
struct FileStamp {
    identity: (u64, u64),
    modified: (i64, i64),
    mode: u32,
    bytes: Vec<u8>,
}

fn stamp(path: &Path) -> FileStamp {
    let meta = fs::symlink_metadata(path).unwrap();
    assert!(meta.is_file() && meta.nlink() == 1, "not a single-link regular fixture: {}", path.display());
    FileStamp {
        identity: (meta.dev(), meta.ino()),
        modified: (meta.mtime(), meta.mtime_nsec()),
        mode: meta.mode(),
        bytes: fs::read(path).unwrap(),
    }
}

/// The fixture uses default media storage, so its same-volume relocation
/// stage is a direct named child of the synthetic private root. Do not follow
/// aliases or infer authority from a filename in another directory.
fn stage_dirs(app: &Sandbox) -> Vec<PathBuf> {
    fs::read_dir(app.data_dir().join("private"))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".privacy-relocation-"))
        .map(|entry| {
            assert!(entry.file_type().unwrap().is_dir());
            entry.path()
        })
        .collect()
}

struct Member {
    id: String,
    title: String,
    source: PathBuf,
    original: FileStamp,
    public: PathBuf,
    private: PathBuf,
    managed: FileStamp,
    revision: Value,
}

impl Member {
    fn imported(app: &Sandbox, folder: &str, name: &str, revised: bool) -> Self {
        let source = app.write_png_named(name);
        let original = stamp(&source);
        let report = app.ok(Request::LibraryAdd {
            paths: vec![source.to_string_lossy().into_owned()],
            folder: Some(folder.to_owned()),
        });
        assert_eq!(report["added"], 1, "fixture import: {report}");
        let id = report["results"][0]["id"].as_str().unwrap().to_owned();
        if revised {
            idle(app);
            app.ok(Request::Rotate { id: id.clone(), turns: 1 });
        }
        idle(app);
        let saved = document(app);
        let item = row(&saved, &id);
        let public = path(item);
        let revision = item["media_revision"].clone();
        assert_eq!(revision.is_string(), revised);
        let private =
            app.data_dir().join("private/Wallpapers").canonicalize().unwrap().join(public.file_name().unwrap());
        let managed = stamp(&public);
        let title = item["title"].as_str().unwrap().to_owned();
        Self { id, title, source, original, public, private, managed, revision }
    }

    fn location(&self, private: bool) -> (&Path, &Path) {
        if private { (&self.private, &self.public) } else { (&self.public, &self.private) }
    }

    fn assert_final(&self, library: &Value, target: Option<&str>, private: bool) {
        let (expected, absent) = self.location(private);
        let item = row(library, &self.id);
        assert_eq!(path(item), expected);
        assert_eq!(item["folder"], target.map_or(Value::Null, |id| json!(id)));
        assert_eq!(item["media_revision"], self.revision);
        assert_eq!(stamp(expected), self.managed, "owned bytes or inode changed");
        assert!(!absent.exists(), "losing path remained exposed: {}", absent.display());
        assert_eq!(stamp(&self.source), self.original, "external original changed");
    }
}

struct Batch {
    app: Sandbox,
    folder: String,
    members: [Member; 2],
    list: String,
    sentinels: [(PathBuf, FileStamp); 2],
}

impl Batch {
    fn new(name: &str) -> Self {
        let app = Sandbox::new(name);
        app.prepare_no_playback_profile();
        app.launch_save_faults();
        let folder =
            app.ok(Request::FolderCreate { name: "Privacy fixture".into() })["id"].as_str().unwrap().to_owned();
        let members = [
            Member::imported(&app, &folder, "legacy-source.png", false),
            Member::imported(&app, &folder, "revision-source.png", true),
        ];
        let list = app.ok(command(json!({
            "cmd":"playlist-create", "name":"Stable ordered members",
            "items":[members[1].id, members[0].id]
        })))["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let sentinel = |relative: &str| {
            let path = app.data_dir().join(relative);
            fs::write(&path, format!("unrelated sentinel {relative}")).unwrap();
            let proof = stamp(&path);
            (path, proof)
        };
        let sentinels = [sentinel("Wallpapers/unrelated.txt"), sentinel("private/Wallpapers/unrelated.txt")];
        inactive(&app);
        idle(&app);
        Self { app, folder, members, list, sentinels }
    }

    fn lock(&self) -> Request {
        Request::FolderLock { id: self.folder.clone(), locked: Some(true), hidden: Some(true) }
    }

    fn delete(&self) -> Request {
        Request::FolderDelete { id: self.folder.clone() }
    }

    fn assert_sentinels(&self) {
        for (path, proof) in &self.sentinels {
            assert_eq!(stamp(path), *proof, "unrelated media sentinel changed");
        }
    }

    fn assert_members(&self, target: Option<&str>, private: bool) {
        let library = document(&self.app);
        for member in &self.members {
            member.assert_final(&library, target, private);
        }
        let playlist = library["playlists"].as_array().unwrap().iter().find(|row| row["id"] == self.list).unwrap();
        assert_eq!(playlist["items"], json!([self.members[1].id, self.members[0].id]));
        self.assert_sentinels();
    }

    fn assert_clean(&self) {
        let state = self.app.ok(command(json!({"cmd":"persistence-get"})));
        assert_eq!(state["recovery-required"], false);
        assert_eq!(state["library-dirty"], false);
        assert!(!journal(&self.app).exists());
        assert!(stage_dirs(&self.app).is_empty());
        inactive(&self.app);
    }

    fn assert_sealed(&self) {
        let list = self.app.ok(Request::LibraryList);
        assert!(
            list["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| { self.members.iter().all(|member| row["id"] != member.id) })
        );
        let lists = self.app.ok(Request::PlaylistList);
        assert!(lists["playlists"].as_array().unwrap().iter().all(|row| row["id"] != self.list));
        assert!(folder(&list, &self.folder).is_none());
        let projection = serde_json::to_string(&(list, lists)).unwrap();
        assert!(!projection.contains(&self.folder) && !projection.contains(&self.list));
        assert!(!projection.contains("Privacy fixture") && !projection.contains("Stable ordered members"));
        for member in &self.members {
            assert!(!projection.contains(&member.title));
            assert!(!projection.contains(member.private.to_str().unwrap()));
            assert!(!projection.contains(member.source.to_str().unwrap()));
        }
    }

    fn assert_quarantine(&self, destination_private: bool, target: Option<&str>) {
        let control = self.app.ok(command(json!({"cmd":"persistence-get"})));
        assert_eq!(control["recovery-required"], true);
        let library = document(&self.app);
        let stages = stage_dirs(&self.app);
        assert_eq!(stages.len(), 1, "one private transaction stage must retain both members");
        let stage = &stages[0];
        for member in &self.members {
            assert!(!member.public.exists() && !member.private.exists(), "no final path before recovery");
            let media_path = stage.join(member.public.file_name().unwrap());
            assert_eq!(stamp(&media_path), member.managed, "exact staged media identity missing");
            assert_eq!(stamp(&member.source), member.original);
            let item = row(&library, &member.id);
            assert_eq!(path(item), member.location(destination_private).0);
            assert_eq!(item["folder"], target.map_or(Value::Null, |id| json!(id)));
            assert_eq!(item["media_revision"], member.revision);
        }
        assert!(journal(&self.app).is_file());
        self.assert_sentinels();
        for request in [
            Request::LibraryList,
            Request::PlaylistList,
            Request::Status,
            Request::Current,
            Request::Windows,
            Request::Desktop,
            Request::Menu,
            Request::Downloads,
            Request::Properties { item: self.members[0].id.clone() },
            Request::OptimizeStatus { id: self.members[1].id.clone() },
            Request::Probe { path: self.members[1].private.to_string_lossy().into_owned() },
            command(json!({"cmd":"persistence-retry"})),
            Request::FolderCreate { name: "blocked".into() },
        ] {
            let ResponseBody::Err(body) = self.app.request(request).body else {
                panic!("privacy recovery leaked a successful read or mutation")
            };
            assert!(matches!(body.code, ErrorCode::Busy | ErrorCode::Internal | ErrorCode::Locked));
            assert!(!body.message.contains(&self.folder) && !body.message.contains(&self.list));
            assert!(self.members.iter().all(|member| !body.message.contains(&member.id)
                && !body.message.contains(&member.title)
                && !body.message.contains(member.private.to_str().unwrap())
                && !body.message.contains(member.source.to_str().unwrap())));
        }
    }
}

#[test]
#[ignore = "native disposable no-playback privacy batch collision plus pre/post manifest fault; linked only by default"]
fn folder_lock_collision_and_ambiguous_commit_preserve_both_members_and_seal_recovery() {
    let batch = Batch::new("privacy-lock-transaction");
    let app = &batch.app;
    let before = fs::read(manifest(app)).unwrap();

    // Collision on the second member must not partly relocate the first
    // member, invalidate playlist membership, or overwrite the occupied file.
    let occupied = &batch.members[1].private;
    fs::write(occupied, b"unrelated destination owner fixture").unwrap();
    let occupied_before = stamp(occupied);
    let failure = refusal(app, batch.lock());
    assert!(matches!(failure, ErrorCode::Invalid | ErrorCode::Internal));
    assert_eq!(stamp(occupied), occupied_before);
    assert_eq!(fs::read(manifest(app)).unwrap(), before);
    fs::remove_file(occupied).unwrap();
    batch.assert_members(Some(&batch.folder), false);
    batch.assert_clean();

    let marker = fault(app, "library-before");
    assert_eq!(refusal(app, batch.lock()), ErrorCode::Internal);
    assert!(!marker.exists());
    assert_eq!(fs::read(manifest(app)).unwrap(), before);
    assert_eq!(folder(&document(app), &batch.folder).unwrap()["locked"], false);
    batch.assert_members(Some(&batch.folder), false);
    batch.assert_clean();

    let marker = fault(app, "library-after");
    assert_eq!(refusal(app, batch.lock()), ErrorCode::Internal);
    assert!(!marker.exists());
    assert_eq!(folder(&document(app), &batch.folder).unwrap()["locked"], true);
    batch.assert_quarantine(true, Some(&batch.folder));
    let committed = fs::read(manifest(app)).unwrap();
    app.quit();

    app.launch_save_faults();
    assert_eq!(fs::read(manifest(app)).unwrap(), committed);
    batch.assert_members(Some(&batch.folder), true);
    batch.assert_sealed();
    batch.assert_clean();
    app.quit();

    app.launch_unlocked_save_faults();
    let projection = app.ok(Request::LibraryList);
    for member in &batch.members {
        assert_eq!(path(row(&projection, &member.id)), member.private);
    }
    batch.assert_members(Some(&batch.folder), true);
    batch.assert_clean();
    app.quit();
}

#[test]
#[ignore = "native disposable no-playback private folder delete pre/post manifest fault; linked only by default"]
fn private_folder_delete_never_publishes_any_member_before_durable_authority() {
    let batch = Batch::new("privacy-delete-transaction");
    let app = &batch.app;
    app.ok(batch.lock());
    batch.assert_members(Some(&batch.folder), true);
    batch.assert_clean();
    batch.assert_sealed();
    app.quit();

    app.launch_unlocked_save_faults();
    let before = fs::read(manifest(app)).unwrap();
    let marker = fault(app, "library-before");
    assert_eq!(refusal(app, batch.delete()), ErrorCode::Internal);
    assert!(!marker.exists());
    assert_eq!(fs::read(manifest(app)).unwrap(), before);
    assert_eq!(folder(&document(app), &batch.folder).unwrap()["locked"], true);
    batch.assert_members(Some(&batch.folder), true);
    batch.assert_clean();

    let marker = fault(app, "library-after");
    assert_eq!(refusal(app, batch.delete()), ErrorCode::Internal);
    assert!(!marker.exists());
    assert!(folder(&document(app), &batch.folder).is_none());
    batch.assert_quarantine(false, None);
    let committed = fs::read(manifest(app)).unwrap();
    app.quit();

    // Without synthetic unlock, restart must finish only the authoritative
    // public publication, preserve the member IDs, and remove journal/stage.
    app.launch_save_faults();
    assert_eq!(fs::read(manifest(app)).unwrap(), committed);
    assert!(folder(&document(app), &batch.folder).is_none());
    batch.assert_members(None, false);
    let visible = app.ok(Request::LibraryList);
    for member in &batch.members {
        assert_eq!(path(row(&visible, &member.id)), member.public);
    }
    batch.assert_clean();
    app.quit();
}
