//! Author-selected web property files are external imports, not a way to
//! reach another wallpaper's private storage. Stage the exact page asset in
//! hidden scratch before authorizing its publication into the chosen page.
use std::fs;
use std::io;
use std::path::{Component, Path};

use scene::page;

use super::{ImportError, guarded::Guard, rename_exclusive};
use crate::paths::Paths;

fn text(path: &Path) -> Result<String, ImportError> {
    return path.to_str().map(str::to_string).ok_or(ImportError::Changed);
}

/// Cheap preflight for the selected top-level file/directory. The worker
/// additionally validates every actual source of a directory property.
pub fn validate_external_asset(paths: &Paths, source: &Path) -> Result<(), ImportError> {
    Guard::capture(paths, &[text(source)?])?.validate()?;
    let meta = fs::metadata(source).map_err(|_| ImportError::Changed)?;
    if !(meta.is_file() || meta.is_dir()) {
        return Err(ImportError::Changed);
    }
    return Ok(());
}

pub struct StagedExternalAsset {
    scratch: tempfile::TempDir,
    guard: Guard,
    value: String,
    stamp: String,
}

impl StagedExternalAsset {
    /// Blocking worker: `page::take` writes only into a new hidden scratch page,
    /// never into the user's actual managed (possibly public) web wallpaper.
    pub fn stage(paths: &Paths, source: &Path) -> Result<Self, ImportError> {
        validate_external_asset(paths, source)?;
        let mut inputs = vec![text(source)?];
        for file in page::chosen_sources(source) {
            // media_in checks canonical containment and regular files. Keep a
            // second app-root guard here even for direct managed inode aliases.
            inputs.push(text(&file)?);
        }
        let guard = Guard::capture(paths, &inputs)?;
        guard.validate()?;
        let scratch = tempfile::Builder::new()
            .prefix("author-asset-")
            .tempdir_in(paths.media_incoming_dir())
            .map_err(|_| ImportError::Staging)?;
        let value = page::take(scratch.path(), source).map_err(|_| ImportError::Staging)?;
        guard.validate()?;
        let mut components = Path::new(&value).components();
        if components.next() != Some(Component::Normal(std::ffi::OsStr::new(page::CHOSEN))) {
            return Err(ImportError::Staging);
        }
        let Some(Component::Normal(stamp)) = components.next() else { return Err(ImportError::Staging) };
        let stamp = stamp
            .to_str()
            .filter(|stamp| {
                !stamp.is_empty() && stamp.len() <= 32 && stamp.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or(ImportError::Staging)?
            .to_string();
        if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
            return Err(ImportError::Staging);
        }
        return Ok(Self { scratch, guard, value, stamp });
    }

    /// Called only after the app has rechecked the current wallpaper's exact
    /// owned UUID path, property intent, visibility and unlock state. No media
    /// decoding/copy happens here, just an exclusive same-volume publication.
    pub fn publish(self, folder: &Path) -> Result<String, ImportError> {
        self.guard.validate()?;
        let folder_meta = fs::symlink_metadata(folder).map_err(|_| ImportError::Staging)?;
        if !folder_meta.is_dir() || folder.canonicalize().map_err(|_| ImportError::Staging)? != folder {
            return Err(ImportError::Staging);
        }
        let root = folder.join(page::CHOSEN);
        match fs::create_dir(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(ImportError::Staging),
        }
        if !fs::symlink_metadata(&root).map_err(|_| ImportError::Staging)?.is_dir()
            || root.canonicalize().map_err(|_| ImportError::Staging)? != root
        {
            return Err(ImportError::Staging);
        }
        let source = self.scratch.path().join(page::CHOSEN).join(&self.stamp);
        if !fs::symlink_metadata(&source).map_err(|_| ImportError::Staging)?.is_dir() {
            return Err(ImportError::Staging);
        }
        rename_exclusive(&source, &root.join(&self.stamp)).map_err(|_| ImportError::Staging)?;
        return Ok(self.value);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::paths::{DirKind, Visibility};

    fn fixture() -> (tempfile::TempDir, Paths, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("data"));
        paths.ensure().unwrap();
        let page = paths.wallpapers_dir().join("fixture.web");
        fs::create_dir(&page).unwrap();
        return (temp, paths, page.canonicalize().unwrap());
    }

    #[test]
    fn direct_private_asset_alias_and_folder_hardlink_fail_without_page_copy() {
        let (temp, paths, page) = fixture();
        let private = paths.dir_for(DirKind::Wallpapers, Visibility::Private).join("secret.png");
        fs::write(&private, b"private fixture").unwrap();
        let alias = temp.path().join("alias.png");
        std::os::unix::fs::symlink(&private, &alias).unwrap();
        let folder = temp.path().join("external-folder");
        fs::create_dir(&folder).unwrap();
        fs::hard_link(&private, folder.join("alias.png")).unwrap();
        for source in [&private, &alias, &folder] {
            assert!(matches!(StagedExternalAsset::stage(&paths, source), Err(ImportError::Protected)));
        }
        assert!(!page.join(page::CHOSEN).exists());
        assert_eq!(fs::read(&private).unwrap(), b"private fixture");
    }

    #[test]
    fn external_author_asset_publishes_only_after_guarded_stage_and_preserves_original() {
        let (temp, paths, page) = fixture();
        let source = temp.path().join("external.png");
        fs::write(&source, b"external fixture").unwrap();
        let staged = StagedExternalAsset::stage(&paths, &source).unwrap();
        let scratch = staged.scratch.path().to_path_buf();
        assert!(scratch.starts_with(paths.media_incoming_dir()));
        assert!(!page.join(page::CHOSEN).exists());
        let value = staged.publish(&page).unwrap();
        assert_eq!(fs::read(page.join(value)).unwrap(), b"external fixture");
        assert_eq!(fs::read(&source).unwrap(), b"external fixture");
        assert!(!scratch.exists());
        let stale = StagedExternalAsset::stage(&paths, &source).unwrap();
        fs::write(&source, b"changed original").unwrap();
        assert!(matches!(stale.publish(&page), Err(ImportError::Changed)));
        assert_eq!(fs::read_dir(page.join(page::CHOSEN)).unwrap().count(), 1);
    }
}
