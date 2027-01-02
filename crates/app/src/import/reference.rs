//! Explicit read-only references to external local media. Never transfer,
//! optimize, rotate or delete the original as part of this import path.
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use proto::FillMode;
use uuid::Uuid;

use super::{
    ImportError, ImportedItem, PathResult, PathStatus, Report, StagedUserImport, extension_of, guarded::Guard,
    kind_for, limiter, probe, reason_text, title_of,
};
use crate::model::{Availability, FileTime, Item, MediaStorage, SourceFingerprint, SourceIdentity};
use crate::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceSnapshot {
    pub path: String,
    pub fingerprint: SourceFingerprint,
}

fn file_time(time: SystemTime) -> Option<FileTime> {
    return match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => {
            Some(FileTime { seconds: i64::try_from(duration.as_secs()).ok()?, nanoseconds: duration.subsec_nanos() })
        }
        Err(error) => {
            let duration = error.duration();
            let seconds = i64::try_from(duration.as_secs()).ok()?.checked_neg()?;
            let nanos = duration.subsec_nanos();
            if nanos == 0 {
                Some(FileTime { seconds, nanoseconds: 0 })
            } else {
                Some(FileTime { seconds: seconds.checked_sub(1)?, nanoseconds: 1_000_000_000 - nanos })
            }
        }
    };
}

fn fingerprint(path: &Path, meta: &fs::Metadata) -> Result<SourceFingerprint, ImportError> {
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(ImportError::Changed);
    }
    let modified = file_time(meta.modified().map_err(|_| ImportError::Changed)?).ok_or(ImportError::Changed)?;
    return Ok(SourceFingerprint {
        identity: SourceIdentity {
            volume: local_volume_id(path, meta.dev())?,
            device: meta.dev(),
            inode: meta.ino(),
            birth: meta.created().ok().and_then(file_time),
        },
        size: meta.len(),
        modified,
    });
}

#[repr(C)]
struct Volume {
    length: u32,
    uuid: [u8; 16],
}

fn local_volume_id(path: &Path, device: u64) -> Result<Option<Uuid>, ImportError> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| ImportError::Changed)?;
    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: NUL-terminated path, initialized output only on success.
    if unsafe { libc::statfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(ImportError::Changed);
    }
    let stat = unsafe { stat.assume_init() };
    if stat.f_flags & u32::try_from(libc::MNT_LOCAL).unwrap_or_default() == 0 {
        return Err(ImportError::Remote);
    }
    // statfs supplies a NUL-terminated mountpoint. Ask that mounted filesystem,
    // not the synthesized path of the selected file, for its persistent UUID.
    let mount = unsafe { std::ffi::CStr::from_ptr(stat.f_mntonname.as_ptr()) };
    let root = Path::new(std::ffi::OsStr::from_bytes(mount.to_bytes()));
    if fs::metadata(root).map_err(|_| ImportError::Changed)?.dev() != device {
        return Err(ImportError::Changed);
    }
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut volume = Volume { length: 0, uuid: [0; 16] };
    let size = std::mem::size_of::<Volume>();
    // SAFETY: mount is terminated; only the declared attribute and exact output size are requested.
    let rc = unsafe {
        libc::getattrlist(mount.as_ptr(), (&raw mut attrs).cast(), (&raw mut volume).cast(), size, libc::FSOPT_NOFOLLOW)
    };
    let uuid = Uuid::from_bytes(volume.uuid);
    Ok((rc == 0 && volume.length as usize == size && !uuid.is_nil()).then_some(uuid))
}

/// Fast check before opening/decoding a previously authorized canonical path.
/// A changed byte length/mtime requests a reprobe; changed inode requires relink.
pub fn reference_matches(path: &Path, expected: &SourceFingerprint) -> bool {
    return path.is_absolute()
        && path.canonicalize().is_ok_and(|canonical| canonical == path)
        && fs::symlink_metadata(path).ok().and_then(|meta| fingerprint(path, &meta).ok()).is_some_and(|seen| {
            expected.identity.accepts_observation(&seen.identity)
                && seen.size == expected.size
                && seen.modified == expected.modified
        });
}

pub fn capture_reference(paths: &Paths, input: &Path) -> Result<ReferenceSnapshot, ImportError> {
    let text = input.to_str().ok_or(ImportError::Changed)?.to_string();
    Guard::capture(paths, &[text])?.validate()?;
    let meta = fs::symlink_metadata(input).map_err(|_| ImportError::Changed)?;
    let fingerprint = fingerprint(input, &meta)?;
    let canonical = input.canonicalize().map_err(|_| ImportError::Changed)?;
    let kind = extension_of(&canonical).and_then(|extension| kind_for(&extension)).ok_or(ImportError::Changed)?;
    if !kind.supports_reference() || !reference_matches(&canonical, &fingerprint) {
        return Err(ImportError::Changed);
    }
    return Ok(ReferenceSnapshot { path: canonical.to_str().ok_or(ImportError::Changed)?.into(), fingerprint });
}

pub fn validate_reference(paths: &Paths, item: &Item) -> Result<ReferenceSnapshot, ImportError> {
    let expected = item.source_fingerprint().ok_or(ImportError::Changed)?;
    let observed = capture_reference(paths, Path::new(&item.path))?;
    let kind = extension_of(Path::new(&observed.path)).and_then(|extension| kind_for(&extension));
    if observed.path != item.path
        || !expected.identity.accepts_observation(&observed.fingerprint.identity)
        || kind != Some(item.kind)
    {
        return Err(ImportError::Changed);
    }
    return Ok(observed);
}

fn unlinked(input: &Path) -> String {
    if let Err(error) = fs::metadata(input) {
        return format!("cannot import file: {error}");
    }
    let kind = extension_of(input).and_then(|extension| kind_for(&extension));
    let reason = if kind.is_some_and(crate::model::ItemKind::supports_reference) {
        "This file can’t be linked. Turn on “Copy Added Files into Library”."
    } else {
        "Only images, GIFs and videos can be linked. Turn on “Copy Added Files into Library” for everything else."
    };
    return reason.into();
}

fn rejected(input: &str, reason: &str) -> PathResult {
    return PathResult {
        path: input.into(),
        status: PathStatus::Rejected,
        id: None,
        title: None,
        thumbnail: None,
        verdict: None,
        reason: Some(reason.into()),
    };
}

fn inspect_reference(
    source: ReferenceSnapshot,
    input: &str,
    policy: probe::Policy,
) -> Result<ImportedItem, Box<PathResult>> {
    let path = Path::new(&source.path);
    let kind = extension_of(path)
        .and_then(|extension| kind_for(&extension))
        .filter(|kind| kind.supports_reference())
        .ok_or_else(|| {
        Box::new(rejected(input, "Turn on “Copy Added Files into Library” to add files of this kind."))
    })?;
    if !reference_matches(path, &source.fingerprint) {
        return Err(Box::new(rejected(input, "The file changed while it was being added. Try again.")));
    }
    let found = probe::inspect(path, kind);
    let verdict = probe::verdict(&found, policy);
    if let probe::Verdict::Unsupported { reason } = &verdict {
        return Err(Box::new(rejected(input, reason)));
    }
    if !reference_matches(path, &source.fingerprint) {
        return Err(Box::new(rejected(input, "The file changed while it was being added. Try again.")));
    }
    let id = Uuid::new_v4();
    let title = title_of(Path::new(input));
    let result = PathResult {
        path: input.into(),
        status: PathStatus::Imported,
        id: Some(id.to_string()),
        title: Some(title.clone()),
        thumbnail: None,
        verdict: Some(verdict.clone()),
        reason: None,
    };
    let item = Item {
        id,
        kind: found.kind,
        path: source.path,
        storage: MediaStorage::ExternalReference { fingerprint: source.fingerprint },
        media_revision: None,
        availability: Availability::Available,
        title,
        added_at: jiff::Timestamp::now(),
        folder: None,
        mode: FillMode::Fill,
        modes: BTreeMap::new(),
        volume: 1.0,
        speed: 1.0,
        muted: true,
        still_time: 0.0,
        optimized: false,
        width: found.width,
        height: found.height,
        duration: found.duration,
        fps: found.fps,
        codec: found.codec,
        audio_codec: found.audio_codec,
        hdr: found.hdr,
        playable: found.decodable,
        needs_optimize: matches!(verdict, probe::Verdict::NeedsOptimize { .. }),
        optimize_reason: reason_text(&verdict),
        hotkey: None,
        workshop: None,
        properties: BTreeMap::new(),
    };
    return Ok(ImportedItem { item, result });
}

pub struct StagedReferences {
    guard: super::guarded::BatchGuard,
    report: Report,
}
impl StagedReferences {
    pub async fn stage(paths: Paths, inputs: Vec<String>, policy: probe::Policy) -> Result<Self, ImportError> {
        let permit = limiter().acquire().await.map_err(|_| ImportError::Staging)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let guard = super::guarded::BatchGuard::capture(&paths, &inputs)?;
            let mut report = Report::default();
            for (input, access) in guard.inputs() {
                let result = match access.and_then(|()| capture_reference(&paths, Path::new(input))) {
                    Ok(source) => objc2::rc::autoreleasepool(|_| inspect_reference(source, input, policy)),
                    Err(ImportError::Protected) if guard.single() => return Err(ImportError::Protected),
                    Err(error @ (ImportError::Protected | ImportError::Remote)) => Err(Box::new(error.refusal(input))),
                    Err(_) => Err(Box::new(rejected(input, &unlinked(Path::new(input))))),
                };
                match result {
                    Ok(imported) => {
                        report.results.push(imported.result.clone());
                        report.imported.push(imported);
                    }
                    Err(result) => {
                        report.skipped += 1;
                        report.results.push(*result);
                    }
                }
            }
            Ok(Self { guard, report })
        })
        .await
        .map_err(|_| ImportError::Staging)?
    }
    pub fn item_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        return self.report.imported.iter().map(|entry| entry.item.id);
    }
    pub fn publish(mut self, paths: &Paths) -> Result<Report, ImportError> {
        self.guard.verify_report(&mut self.report)?;
        let mut rejected = BTreeMap::new();
        for entry in &self.report.imported {
            let checked = validate_reference(paths, &entry.item).and_then(|source| {
                if Some(&source.fingerprint) == entry.item.source_fingerprint() {
                    Ok(())
                } else {
                    Err(ImportError::Changed)
                }
            });
            if let Err(error) = checked {
                if self.guard.single() {
                    return Err(error);
                }
                rejected.insert(entry.result.path.clone(), error);
            }
        }
        super::guarded::reject_results(&mut self.report, &rejected);
        Ok(self.report)
    }
}

pub async fn stage_managed_copy(
    paths: Paths,
    item: Item,
    policy: probe::Policy,
) -> Result<StagedUserImport, ImportError> {
    let observed = validate_reference(&paths, &item)?;
    if Some(&observed.fingerprint) != item.source_fingerprint() {
        return Err(ImportError::Changed);
    }
    let mut staged = StagedUserImport::stage(paths.clone(), vec![observed.path], policy).await?;
    if validate_reference(&paths, &item)?.fingerprint != observed.fingerprint {
        return Err(ImportError::Changed);
    }
    staged.rekey_one(item.id)?;
    return Ok(staged);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::DirKind;

    fn fixture() -> (tempfile::TempDir, Paths) {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("data"));
        paths.ensure().unwrap();
        return (temp, paths);
    }

    #[test]
    fn a_file_that_cannot_be_linked_gets_the_reason_that_is_true() {
        let temp = tempfile::tempdir().unwrap();
        let path = |name: &str| temp.path().join(name);
        fs::write(path("linked twice.png"), b"picture").unwrap();
        fs::write(path("notes.txt"), b"text").unwrap();
        assert!(unlinked(&path("gone.png")).starts_with("cannot import file: No such file or directory"));
        assert!(unlinked(&path("linked twice.png")).starts_with("This file can"));
        assert!(unlinked(&path("notes.txt")).starts_with("Only images"));
    }

    #[test]
    fn external_reference_fingerprint_distinguishes_content_edit_inode_replacement_and_alias() {
        let (temp, paths) = fixture();
        let original = temp.path().join("source.png");
        fs::write(&original, b"first").unwrap();
        let captured = capture_reference(&paths, &original).unwrap();
        assert!(reference_matches(Path::new(&captured.path), &captured.fingerprint));
        let item:Item=serde_json::from_value(serde_json::json!({"id":Uuid::new_v4(),"kind":"image","path":captured.path,"storage":{"kind":"external-reference","fingerprint":captured.fingerprint},"title":"fixture","added_at":"2026-01-01T00:00:00Z"})).unwrap();
        fs::write(&original, b"modified bytes").unwrap();
        let observed = validate_reference(&paths, &item).unwrap();
        assert_eq!(observed.fingerprint.identity, captured.fingerprint.identity);
        assert_ne!(observed.fingerprint, captured.fingerprint);
        assert!(!reference_matches(&original, &captured.fingerprint));
        let retained = temp.path().join("retained.png");
        fs::rename(&original, &retained).unwrap();
        fs::write(&original, b"replacement").unwrap();
        assert!(validate_reference(&paths, &item).is_err());
        assert_eq!(fs::read(&retained).unwrap(), b"modified bytes");
        let managed = paths.dir_for(DirKind::Wallpapers, crate::paths::Visibility::Private).join("secret.png");
        fs::write(&managed, b"secret").unwrap();
        let alias = temp.path().join("alias.png");
        std::os::unix::fs::symlink(&managed, &alias).unwrap();
        assert_eq!(capture_reference(&paths, &alias), Err(ImportError::Protected));
        let hard = temp.path().join("hard.png");
        fs::hard_link(&original, &hard).unwrap();
        assert!(capture_reference(&paths, &original).is_err());
        assert_eq!(fs::read(hard).unwrap(), b"replacement");
    }
}
