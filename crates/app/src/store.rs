use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use serde::{Serialize, de::DeserializeOwned};

use crate::atomic;

static STUCK: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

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
        Err(error) => {
            let backup = set_aside(path);
            return (
                T::default(),
                Some(Warning {
                    message: format!("cannot read {}: {error}", path.display()),
                    backup,
                }),
            );
        }
    };
    match serde_json::from_slice::<T>(&bytes) {
        Ok(value) => (value, None),
        Err(error) => {
            let backup = set_aside(path);
            let warning = Warning {
                message: format!("corrupt {}: {error}", path.display()),
                backup,
            };
            return (T::default(), Some(warning));
        }
    }
}

pub fn save<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if stuck().contains(path) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the unreadable file could not be backed up, so it is kept",
        ));
    }
    let mut bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    return atomic::write(path, &bytes);
}

fn stuck() -> MutexGuard<'static, HashSet<PathBuf>> {
    return STUCK.lock().unwrap_or_else(PoisonError::into_inner);
}

fn set_aside(path: &Path) -> Option<PathBuf> {
    match damaged_backup(path) {
        Ok(backup) => return Some(backup),
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot back up the unreadable file");
            stuck().insert(path.to_path_buf());
            return None;
        }
    }
}

fn damaged_backup(path: &Path) -> io::Result<PathBuf> {
    let stamp = jiff::Timestamp::now().as_second();
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("library");
    let backup = path.with_file_name(format!("{stem}-damaged-{stamp}.json"));
    fs::rename(path, &backup)?;
    return Ok(backup);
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
    fn settings_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("settings.json");
        let settings = Settings {
            volume: 0.25,
            pause_when_focused: true,
            ..Settings::default()
        };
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
        let name = backup
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        assert!(name.starts_with("library-damaged-"), "{name}");
        assert!(
            std::path::Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json")),
            "{name}"
        );
    }
}
