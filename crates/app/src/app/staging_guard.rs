//! Narrow no-OS staging policy. This is not a general test-mode bypass: the
//! dedicated executable holds a validated fixture root and signed identity.
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use proto::Request;
use serde_json::Value;

use crate::model::{Icon, ItemKind, Library, Settings};
use crate::paths::{Paths, Visibility};

pub(super) const UNSUPPORTED: &str = "This operation is unavailable in isolated update staging.";
const MAX_PNG_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DIMENSION: u32 = 4096;

fn settings_patch_allowed(patch: &Value) -> bool {
    patch.as_object().is_some_and(|fields| {
        !fields.is_empty()
            && fields.iter().all(|(name, value)| match name.as_str() {
                "muted"
                | "volume"
                | "speed"
                | "auto_rotate"
                | "rotate_minutes"
                | "shuffle"
                | "pause_when_focused"
                | "pause_when_maximized"
                | "pause_when_fullscreen"
                | "pause_when_hot"
                | "pause_when_low_power"
                | "optimize_on_import"
                | "optimize_fps_limit"
                | "stop_after_seconds"
                | "adaptive_fps"
                | "open_library_at_launch"
                | "dock_icon"
                | "language"
                | "appearance"
                | "transition" => true,
                "copy_added_files" => value.as_bool() == Some(true),
                _ => false,
            })
    })
}

/// The exact product model and local synthetic library remain functional;
/// no real desktop/Lock assignment, authentication, hotkey, remote tool,
/// migration, external reference or author-page operation enters this mode.
pub(super) fn request_allowed(request: &Request) -> bool {
    match request {
        Request::Status
        | Request::Current
        | Request::Quit
        | Request::Lock
        | Request::Spaces
        | Request::Windows
        | Request::Desktop
        | Request::StaticBaselineStatus
        | Request::Rules
        | Request::LibraryList
        | Request::PersistenceGet
        | Request::PersistenceRetry
        | Request::StorageGet
        | Request::PlaylistList
        | Request::SettingsGet
        | Request::HotkeysGet
        | Request::Menu
        | Request::Downloads
        | Request::DownloadStatus { .. }
        | Request::OptimizeStatus { .. }
        | Request::LibraryAdd { .. }
        | Request::LibraryRemove { .. }
        | Request::LibraryRename { .. }
        | Request::LibraryMove { .. }
        | Request::FolderCreate { .. }
        | Request::FolderRename { .. }
        | Request::FolderDelete { .. }
        | Request::PlaylistDelete { .. }
        | Request::SetGeometry { .. }
        | Request::SetItem { .. }
        | Request::Mute
        | Request::Unmute => true,
        Request::PlaylistCreate { hotkey, .. } => hotkey.is_none(),
        Request::PlaylistUpdate { hotkey, clear_hotkey, .. } => hotkey.is_none() && !clear_hotkey,
        Request::SettingsSet { patch } => settings_patch_allowed(patch),
        _ => false,
    }
}

fn invalid() -> io::Error {
    io::Error::other(UNSUPPORTED)
}

fn owner_uid() -> u32 {
    // SAFETY: no parameters or side effects.
    unsafe { libc::geteuid() }
}

fn valid_file(metadata: &std::fs::Metadata) -> bool {
    metadata.is_file()
        && metadata.uid() == owner_uid()
        && metadata.nlink() == 1
        && metadata.mode() & 0o022 == 0
        && metadata.len() >= 33
        && metadata.len() <= MAX_PNG_BYTES
}

fn png_header(header: &[u8; 24]) -> bool {
    header[..8] == *b"\x89PNG\r\n\x1a\n"
        && header[8..16] == *b"\x00\x00\x00\x0dIHDR"
        && [16, 20].into_iter().all(|i| {
            let size = u32::from_be_bytes(header[i..i + 4].try_into().expect("four header bytes"));
            (1..=MAX_DIMENSION).contains(&size)
        })
}

pub(super) fn open_png(root: &Path, path: &Path) -> io::Result<File> {
    open_png_at(root, path, None)
}

fn open_png_at(root: &Path, path: &Path, expected_root: Option<(u64, u64)>) -> io::Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    if path.parent() != Some(root)
        || path.extension().and_then(std::ffi::OsStr::to_str) != Some("png")
        || root.canonicalize()? != root
        || path.canonicalize()? != path
    {
        return Err(invalid());
    }
    let root_dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)?;
    let root_meta = root_dir.metadata()?;
    if !root_meta.is_dir()
        || root_meta.uid() != owner_uid()
        || root_meta.mode() & 0o777 != 0o700
        || expected_root.is_some_and(|expected| expected != (root_meta.dev(), root_meta.ino()))
    {
        return Err(invalid());
    }
    crate::storage::owner_only_acl(&root_dir)?;
    let leaf = std::ffi::CString::new(path.file_name().ok_or_else(invalid)?.as_bytes()).map_err(|_| invalid())?;
    // Anchor the exact direct child to the opened private fixture directory.
    let raw = unsafe {
        libc::openat(
            root_dir.as_raw_fd(),
            leaf.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut file = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
    let before = file.metadata()?;
    let same =
        |left: &std::fs::Metadata, right: &std::fs::Metadata| left.dev() == right.dev() && left.ino() == right.ino();
    if !valid_file(&before)
        || !same(&before, &std::fs::symlink_metadata(path)?)
        || !same(&root_meta, &std::fs::symlink_metadata(root)?)
    {
        return Err(invalid());
    }
    crate::storage::owner_only_acl(&file)?;
    let mut header = [0; 24];
    file.read_exact(&mut header)?;
    if !png_header(&header) {
        return Err(invalid());
    }
    file.rewind()?;
    Ok(file)
}

pub(crate) fn validate_library(paths: &Paths, library: &Library) -> io::Result<()> {
    if library.media_root.is_some()
        || library.placement != crate::model::Placement::default()
        || library.folders.iter().any(|folder| {
            folder.locked
                || folder.hidden
                || folder.icon.as_deref().is_some_and(|icon| matches!(Icon::parse(icon), Some(Icon::Image(_))))
        })
    {
        return Err(invalid());
    }
    let root = paths.wallpapers_dir();
    for item in &library.items {
        if item.kind != ItemKind::Image
            || item.is_external()
            || library.is_private(item)
            || item.workshop.is_some()
            || !item.properties.is_empty()
        {
            return Err(invalid());
        }
        let path = paths.managed_item_path(item, Visibility::Public)?;
        if path != Path::new(&item.path) {
            return Err(invalid());
        }
        let _ = open_png(&root, &path)?;
    }
    Ok(())
}

pub(crate) fn validate_settings(settings: &Settings) -> io::Result<()> {
    if settings.default_screen_static_opt_in
        || settings.scenes.engine_folder.is_some()
        || settings.scenes.steam_account.is_some()
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(feature = "staging-support")]
pub(crate) fn source_allowed(path: &Path) -> bool {
    crate::staging::active_profile().is_some_and(|profile| {
        profile.verify_paths().is_ok()
            && open_png_at(
                &profile.sources(),
                path,
                Some((profile.identity().sources_dev, profile.identity().sources_ino)),
            )
            .is_ok()
    })
}

/// The original path is never passed to the actual decode/copy worker. Copy
/// from the anchored, bounded PNG descriptor into the job's own scratch.
#[cfg(feature = "staging-support")]
pub(crate) fn copy_source(path: &Path, target: &Path) -> io::Result<()> {
    use std::io::Write;
    let profile = crate::staging::active_profile().ok_or_else(invalid)?;
    profile.verify_paths()?;
    let mut source =
        open_png_at(&profile.sources(), path, Some((profile.identity().sources_dev, profile.identity().sources_ino)))?;
    let before = source.metadata()?;
    if !target.starts_with(profile.data())
        || target.parent().is_none_or(|parent| parent.canonicalize().ok().as_deref() != Some(parent))
    {
        return Err(invalid());
    }
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(target)?;
    crate::storage::owner_only_acl(&out)?;
    let copied = io::copy(&mut (&mut source).take(MAX_PNG_BYTES + 1), &mut out)?;
    out.flush()?;
    let after = source.metadata()?;
    let stamp =
        |m: &std::fs::Metadata| (m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec());
    if copied != before.len()
        || stamp(&before) != stamp(&after)
        || stamp(&before) != stamp(&std::fs::symlink_metadata(path)?)
    {
        return Err(invalid());
    }
    profile.verify_paths()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_policy_denies_unsafe_requests_and_reset_by_null_patch() {
        assert!(request_allowed(&Request::SettingsSet {
            patch: serde_json::json!({"muted":true,"copy_added_files":true})
        }));
        for patch in [
            Value::Null,
            serde_json::json!({}),
            serde_json::json!({"volume":0.4,"scenes":{"engine_folder":"/tmp"}}),
            serde_json::json!({"copy_added_files":false}),
            serde_json::json!({"launch_at_login":true}),
        ] {
            assert!(!request_allowed(&Request::SettingsSet { patch }));
        }
        for request in [
            Request::LoginItemGet,
            Request::LockFollowDesktop,
            Request::Resume,
            Request::Tools,
            Request::StoragePlan { parent: "/tmp".into() },
        ] {
            assert!(!request_allowed(&request));
        }
        for request in
            [Request::Lock, Request::Quit, Request::LibraryList, Request::PersistenceRetry, Request::PlaylistList]
        {
            assert!(request_allowed(&request));
        }
    }

    #[test]
    fn exact_explicit_empty_fixture_manifest_is_valid_without_creating_data() {
        let bytes = br#"{"v":1,"items":[],"folders":[],"placement":{}}"#;
        let library: Library = serde_json::from_slice(bytes).unwrap();
        assert_eq!(library, Library::default());
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("uncreated-data");
        let paths = Paths::at(data.clone());
        assert!(validate_library(&paths, &library).is_ok());
        assert!(!data.exists());
    }

    #[test]
    fn legacy_fixture_metadata_is_validated_without_external_or_private_authority() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("data"));
        let mut library = Library::default();
        assert!(validate_library(&paths, &library).is_ok());
        library.placement.default.item = Some(uuid::Uuid::new_v4());
        assert!(validate_library(&paths, &library).is_err());
        library.placement = crate::model::Placement::default();
        let display =
            crate::model::scoped_assignment::DisplayKey::parse("00000000-0000-4000-8000-000000000001").unwrap();
        let target = crate::model::scoped_assignment::ScopedTarget::Display(display);
        library
            .placement
            .display_targets
            .set_assignment(
                &target,
                crate::model::Assignment { item: Some(uuid::Uuid::new_v4()), ..Default::default() },
            )
            .unwrap();
        assert!(
            validate_library(&paths, &library).is_err(),
            "dormant typed placement is not a synthetic staging capability"
        );
        library.placement = crate::model::Placement::default();
        library.media_root = Some(crate::model::MediaRoot {
            path: "/unrelated".into(),
            owner: uuid::Uuid::new_v4(),
            generation: uuid::Uuid::new_v4(),
        });
        assert!(validate_library(&paths, &library).is_err());
        let mut settings = Settings::default();
        assert!(validate_settings(&settings).is_ok());
        settings.scenes.engine_folder = Some("/unrelated".into());
        assert!(validate_settings(&settings).is_err());
        settings.scenes.engine_folder = None;
        settings.scenes.steam_account = Some("fixture forbidden".into());
        assert!(validate_settings(&settings).is_err());
    }

    #[test]
    fn staged_source_is_only_bounded_owned_direct_png_not_alias_or_hardlink() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("sources");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let source = root.join("fixture.png");
        let mut png = vec![0; 33];
        png[..16].copy_from_slice(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR");
        png[16..20].copy_from_slice(&2u32.to_be_bytes());
        png[20..24].copy_from_slice(&1u32.to_be_bytes());
        std::fs::write(&source, &png).unwrap();
        assert!(open_png(&root, &source).is_ok());
        let outside = temp.path().canonicalize().unwrap().join("outside.png");
        std::fs::write(&outside, &png).unwrap();
        assert!(open_png(&root, &outside).is_err());
        let alias = root.join("alias.png");
        symlink(&outside, &alias).unwrap();
        assert!(open_png(&root, &alias).is_err());
        let hard = root.join("hard.png");
        std::fs::hard_link(&outside, &hard).unwrap();
        assert!(open_png(&root, &hard).is_err());
        let bad = root.join("bad.png");
        png[16..20].copy_from_slice(&4097u32.to_be_bytes());
        std::fs::write(&bad, png).unwrap();
        assert!(open_png(&root, &bad).is_err());
    }
}

#[cfg(test)]
#[path = "staging_guard_stress.rs"]
mod staging_guard_stress;
