//! A validated source for an actual renderer/cache open, not a per-frame stat.
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::model::{FileTime, Item, ItemKind, SourceFingerprint, SourceIdentity};
use crate::paths::{Paths, Visibility};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    pub path: PathBuf,
    pub fingerprint: SourceFingerprint,
    pub external: bool,
    kind: ItemKind,
}

fn managed_fingerprint(path: &Path, kind: ItemKind) -> Option<SourceFingerprint> {
    let metadata = fs::symlink_metadata(path).ok()?;
    let valid = if kind == ItemKind::Web { metadata.is_dir() } else { metadata.is_file() && metadata.nlink() == 1 };
    // SAFETY: getter has no parameters or side effects.
    if !valid || metadata.uid() != unsafe { libc::geteuid() } || path.canonicalize().ok()?.as_path() != path {
        return None;
    }
    let birth = metadata.created().ok().and_then(|time| {
        let duration = time.duration_since(UNIX_EPOCH).ok()?;
        Some(FileTime { seconds: i64::try_from(duration.as_secs()).ok()?, nanoseconds: duration.subsec_nanos() })
    });
    let modified = FileTime { seconds: metadata.mtime(), nanoseconds: u32::try_from(metadata.mtime_nsec()).ok()? };
    Some(SourceFingerprint {
        identity: SourceIdentity { volume: None, device: metadata.dev(), inode: metadata.ino(), birth },
        size: metadata.len(),
        modified,
    })
}

impl Source {
    pub fn capture(paths: &Paths, item: &Item, visibility: Visibility) -> Option<Self> {
        if !item.is_playable() {
            return None;
        }
        let source = if let Some(expected) = item.source_fingerprint() {
            // External references are never private, even if a forged
            // manifest attempted to attach one to a hidden folder.
            if visibility == Visibility::Private {
                return None;
            }
            Self { path: PathBuf::from(&item.path), fingerprint: *expected, external: true, kind: item.kind }
        } else {
            return Self::owned(paths, item, visibility);
        };
        source.current().then_some(source)
    }

    /// Exact owned identity independent of intrinsic playability, for safe
    /// removal of known cache files when a managed item changes visibility.
    pub(super) fn owned(paths: &Paths, item: &Item, visibility: Visibility) -> Option<Self> {
        let path = paths.managed_item_path(item, visibility).ok()?;
        let fingerprint = managed_fingerprint(&path, item.kind)?;
        let source = Self { path, fingerprint, external: false, kind: item.kind };
        source.current().then_some(source)
    }

    /// Check the exact accepted source before/after a worker reads it. This
    /// rejects an ordinary replacement/alias without pretending to sandbox
    /// an adversarial process running as the same user.
    pub fn current(&self) -> bool {
        if self.external {
            crate::import::reference_matches(&self.path, &self.fingerprint)
        } else {
            managed_fingerprint(&self.path, self.kind).as_ref() == Some(&self.fingerprint)
        }
    }

    /// Web projects can legitimately gain or lose copied author-property
    /// assets while paused. A fresh `WebKit` open needs the same owned real
    /// directory identity, not an unchanged directory modification time.
    /// Packed scenes and regular files still require the exact accepted stamp.
    pub(super) fn current_for_open(&self) -> bool {
        if self.kind == ItemKind::Web && !self.external {
            return managed_fingerprint(&self.path, self.kind)
                .is_some_and(|stamp| stamp.identity == self.fingerprint.identity);
        }
        self.current()
    }

    pub fn path_str(&self) -> Option<&str> {
        self.path.to_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn managed_renderer_source_requires_exact_owned_no_follow_identity_at_open() {
        let temp = tempfile::tempdir().expect("fixture");
        let paths = Paths::at(temp.path().join("control"));
        paths.ensure().expect("directories");
        let id = Uuid::new_v4();
        let path = paths.wallpapers_dir().join(format!("{id}.png"));
        let outside = temp.path().join("outside.png");
        fs::write(&path, b"owned").expect("media");
        fs::write(&outside, b"foreign").expect("original");
        let item: Item = serde_json::from_value(serde_json::json!({
            "id":id, "kind":"image", "path":path, "title":"fixture", "added_at":"1970-01-01T00:00:00Z"
        }))
        .expect("item");
        let source = Source::capture(&paths, &item, Visibility::Public).expect("owned source");
        assert!(source.current());
        let parked = temp.path().join("parked.png");
        fs::rename(&path, &parked).expect("preserve original");
        std::os::unix::fs::symlink(&outside, &path).expect("alias");
        assert!(!source.current());
        assert!(Source::capture(&paths, &item, Visibility::Public).is_none());
        fs::remove_file(&path).expect("remove alias");
        fs::hard_link(&outside, &path).expect("hardlink alias");
        assert!(Source::capture(&paths, &item, Visibility::Public).is_none());
        fs::remove_file(&path).expect("remove alias");
        fs::rename(&parked, &path).expect("restore owned");
        assert!(Source::capture(&paths, &item, Visibility::Public).is_some());
        assert_eq!(fs::read(path).unwrap(), b"owned");
        assert_eq!(fs::read(outside).unwrap(), b"foreign");
    }
}
