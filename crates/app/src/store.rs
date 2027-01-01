use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Serialize, de::DeserializeOwned};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub message: String,
    pub backup: Option<PathBuf>,
}

impl std::fmt::Display for Warning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)?;
        if let Some(backup) = &self.backup {
            write!(f, " (backed up to {})", backup.display())?;
        }
        return Ok(());
    }
}

pub fn load<T: Default + DeserializeOwned>(path: &Path) -> (T, Option<Warning>) {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return (T::default(), None),
        // The next save would write over a file that may be fine, so it is put aside first.
        Err(error) => {
            let backup = damaged_backup(path).ok();
            let message = format!("cannot read {}: {error}", path.display());
            return (T::default(), Some(Warning { message, backup }));
        }
    };
    match serde_json::from_slice::<T>(&bytes) {
        Ok(value) => (value, None),
        Err(error) => {
            let backup = damaged_backup(path).ok();
            let warning = Warning { message: format!("corrupt {}: {error}", path.display()), backup };
            return (T::default(), Some(warning));
        }
    }
}

pub fn save<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut file = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut file, value).map_err(io::Error::other)?;
    file.as_file_mut().write_all(b"\n")?;
    file.as_file().sync_all()?;
    persist(file, path)
}

#[cfg(not(windows))]
fn persist(file: NamedTempFile, path: &Path) -> io::Result<()> {
    file.persist(path).map(|_| ()).map_err(|error| error.error)
}

#[cfg(windows)]
fn persist(mut file: NamedTempFile, path: &Path) -> io::Result<()> {
    // Windows can briefly refuse an atomic replacement while another reader closes its handle.
    // Retry the same complete, synchronized temp file; never remove or truncate the old snapshot.
    let mut attempt = 0;
    loop {
        match file.persist(path) {
            Ok(_) => return Ok(()),
            Err(error) if attempt < 8 && matches!(error.error.raw_os_error(), Some(5 | 32 | 33)) => {
                file = error.file;
                std::thread::sleep(std::time::Duration::from_millis(2 << attempt.min(4)));
                attempt += 1;
            }
            Err(error) => return Err(error.error),
        }
    }
}

pub(crate) fn damaged_backup(path: &Path) -> io::Result<PathBuf> {
    return damaged_backup_at(path, jiff::Timestamp::now().as_second());
}

fn damaged_backup_at(path: &Path, stamp: i64) -> io::Result<PathBuf> {
    let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("library");
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    // Reserve a unique directory on the same volume before the rename. A same-second
    // recovery must never overwrite an older backup (including an unreadable directory).
    let reserved = tempfile::Builder::new().prefix(&format!("{stem}-damaged-{stamp}-")).tempdir_in(parent)?.keep();
    let backup = reserved.join(format!("{stem}-damaged-{stamp}.json"));
    if let Err(error) = fs::rename(path, &backup) {
        let _ = fs::remove_dir(&reserved);
        return Err(error);
    }
    return Ok(backup);
}

/// The newest copy `damaged_backup` made of this file.
pub(crate) fn last_damaged(path: &Path) -> Option<PathBuf> {
    let prefix = format!("{}-damaged-", path.file_stem()?.to_str()?);
    let newest = |dir: &Path| {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries.filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix)).map(|entry| entry.path()).max()
    };
    let copy = newest(path.parent()?)?;
    Some(newest(&copy).unwrap_or(copy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Library, Settings};

    #[test]
    fn missing_file_yields_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("library.json");
        let (library, warning) = load::<Library>(&path);
        assert_eq!(library, Library::default());
        assert!(warning.is_none());
    }

    #[test]
    fn legacy_library_and_named_playlist_cursor_survive_a_round_trip() {
        use crate::model::{Assignment, PlaylistEdit};
        use uuid::Uuid;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        let id = Uuid::from_u128(17);
        let legacy = serde_json::json!({
            "v": 1, "items": [{
                "id": id, "kind": "image", "path": "wall.png", "title": "Wall",
                "added_at": "1970-01-01T00:00:00Z"
            }],
            "placement": {"default": {"item": id}}
        });
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let (mut library, warning) = load::<Library>(&path);
        assert!(warning.is_none());
        assert!(!library.normalize_playlists());
        assert!(library.playlists.is_empty());
        assert_eq!(library.placement.default.item, Some(id));
        assert!(library.placement.default.playlist.is_none());
        let list = library
            .create_playlist(PlaylistEdit {
                name: Some("Weekend".into()),
                items: Some(vec![id]),
                auto_rotate: Some(false),
                shuffle: Some(true),
                interval_minutes: Some(7),
                ..PlaylistEdit::default()
            })
            .unwrap();
        library.placement.default = Assignment { item: Some(id), playlist: Some(list), ..Assignment::default() };
        library
            .edit_playlist(list, Some(0), PlaylistEdit { name: Some("Weekends".into()), ..PlaylistEdit::default() })
            .unwrap();
        save(&path, &library).unwrap();
        let (mut loaded, warning) = load::<Library>(&path);
        assert!(warning.is_none());
        assert!(!loaded.normalize_playlists());
        assert_eq!(loaded, library);
        assert_eq!(loaded.playlist(list).unwrap().revision, 1);
        assert_eq!(loaded.placement.default.playlist, Some(list));
    }

    #[test]
    fn settings_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let settings = Settings { volume: 0.25, shuffle: true, ..Settings::default() };
        save(&path, &settings).expect("save");
        let (loaded, warning) = load::<Settings>(&path);
        assert_eq!(loaded, settings);
        assert!(warning.is_none());
    }

    #[test]
    fn empty_object_loads_with_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        fs::write(&path, b"{}").expect("write");
        let (settings, warning) = load::<Settings>(&path);
        assert_eq!(settings, Settings::default());
        assert!(warning.is_none());
    }

    #[test]
    fn an_unreadable_file_is_not_written_over() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("library.json");
        fs::create_dir(&path).expect("something that cannot be read as a file");
        fs::write(path.join("kept"), b"data").expect("write");
        let (library, warning) = load::<Library>(&path);
        let backup = warning.and_then(|warning| warning.backup).expect("backup path");
        save(&path, &library).expect("save");
        assert!(backup.join("kept").exists() && path.is_file());
    }

    #[test]
    fn recoveries_at_the_same_timestamp_keep_every_original() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let stamp = 123;
        fs::write(&path, b"first damaged version").expect("write fixture");
        let first = damaged_backup_at(&path, stamp).expect("first recovery");
        fs::write(&path, b"second damaged version").expect("write fixture");
        let second = damaged_backup_at(&path, stamp).expect("second recovery");
        assert_ne!(first, second);
        assert_eq!(fs::read(first).unwrap(), b"first damaged version");
        assert_eq!(fs::read(second).unwrap(), b"second damaged version");
        assert!(!path.exists());
        save(&path, &Settings::default()).expect("restore");
        assert_eq!(load::<Settings>(&path), (Settings::default(), None));
    }

    #[test]
    fn the_newest_copy_of_a_damaged_file_is_found_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("library.json");
        assert_eq!(last_damaged(&path), None);
        fs::write(dir.path().join("settings-damaged-9"), b"another file").expect("write fixture");
        assert_eq!(last_damaged(&path), None);
        for stamp in [123, 124] {
            fs::write(&path, stamp.to_string()).expect("write fixture");
            damaged_backup_at(&path, stamp).expect("recovery");
        }
        assert_eq!(fs::read(last_damaged(&path).expect("copy")).unwrap(), b"124");
    }

    #[test]
    fn failed_serialization_never_replaces_the_last_valid_snapshot() {
        use serde::ser::{Error as _, SerializeMap};

        struct Partial;
        impl Serialize for Partial {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("partial", &123)?;
                return Err(S::Error::custom("simulated serialization failure"));
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let settings = Settings { muted: true, ..Settings::default() };
        save(&path, &settings).expect("save original");
        let before = fs::read(&path).expect("original bytes");
        assert!(save(&path, &Partial).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(load::<Settings>(&path), (settings, None));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "failed temporary file was left behind");
    }

    #[cfg(windows)]
    #[test]
    fn atomic_save_waits_out_a_reader_that_temporarily_denies_delete_sharing() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snapshot.json");
        save(&path, &1_u8).unwrap();
        let reader = fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        std::thread::scope(|scope| {
            let release = scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(35));
                drop(reader);
            });
            save(&path, &2_u8).unwrap();
            release.join().unwrap();
        });
        assert_eq!(fs::read_to_string(path).unwrap().trim(), "2");
    }

    #[test]
    fn concurrent_readers_only_see_complete_snapshots() {
        use std::sync::Barrier;

        #[derive(Debug, Default, PartialEq, serde::Deserialize, Serialize)]
        struct Snapshot {
            generation: u8,
            payload: Vec<u8>,
        }
        let snapshot = |generation| Snapshot { generation, payload: vec![generation; 4096] };
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("snapshot.json");
        save(&path, &snapshot(0)).expect("initial");
        let start = Barrier::new(3);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                for generation in 1..=16 {
                    save(&path, &snapshot(generation)).expect("atomic write");
                    std::thread::yield_now();
                }
            });
            for _ in 0..2 {
                scope.spawn(|| {
                    start.wait();
                    for _ in 0..128 {
                        // Read directly: a malformed transient snapshot must fail the test,
                        // not be hidden by store::load's damaged-file recovery.
                        let bytes = fs::read(&path).expect("snapshot always exists");
                        let actual: Snapshot = serde_json::from_slice(&bytes).expect("whole JSON snapshot");
                        assert!(actual.generation <= 16);
                        assert_eq!(actual, snapshot(actual.generation));
                        std::thread::yield_now();
                    }
                });
            }
        });
        assert_eq!(load::<Snapshot>(&path), (snapshot(16), None));
    }

    #[test]
    fn corrupt_file_is_backed_up() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("library.json");
        fs::write(&path, b"{ this is not json").expect("write");
        let (library, warning) = load::<Library>(&path);
        assert_eq!(library, Library::default());
        let warning = warning.expect("warning");
        let backup = warning.backup.expect("backup path");
        assert!(backup.exists());
        assert!(!path.exists());
        let name = backup.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        assert!(name.starts_with("library-damaged-"), "{name}");
        assert!(std::path::Path::new(name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json")), "{name}");
    }
}
