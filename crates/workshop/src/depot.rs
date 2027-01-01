use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use steamroom::cdn::{CdnClient, CdnServerPool};
use steamroom::client::{LoggedIn, SteamClient};
use steamroom::depot::manifest::DepotManifest;
use steamroom::depot::{AppId, CellId, ChunkId, DepotId, DepotKey, ManifestId};
use steamroom::enums::{DepotFileFlags, EResultError};
use steamroom::error::ConnectionError;
use steamroom_client::download::{BoxError, CdnChunkFetcher, ChunkFetcher, DepotJob};
use steamroom_client::event::DownloadEvent;
use steamroom_client::manifest::parse_cdn_manifest;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;

use crate::download::{SCENE_ASSETS_DEPOT, WE_APP_ID};
use crate::error::{Error, Result};

pub const DEFAULT_MAX_ITEM_BYTES: u64 = 8 * 1024 * 1024 * 1024;
pub const DEFAULT_MAX_FILES: usize = 20_000;
const EDITOR_MODELS: &str = "assets/datasets/";
const MAX_PARALLEL_FILES: usize = 16;
const MAX_PARALLEL_CHUNKS: usize = 16;
const MAX_CHUNKS_PER_FILE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_item_bytes: u64,
    pub max_files: usize,
}

impl Default for Limits {
    fn default() -> Self {
        return Self {
            max_item_bytes: DEFAULT_MAX_ITEM_BYTES,
            max_files: DEFAULT_MAX_FILES,
        };
    }
}

pub(crate) type Progress = Arc<dyn Fn(u64, u64) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileScope {
    All,
    Assets,
}

impl FileScope {
    fn keeps(self, filename: &str) -> bool {
        return match self {
            Self::All => true,
            Self::Assets => {
                let normalized = filename.replace('\\', "/");
                normalized.starts_with("assets/")
                    && normalized.len() > "assets/".len()
                    && !normalized.starts_with(EDITOR_MODELS)
            }
        };
    }
}

pub(crate) struct Depot<'a> {
    pub id: u32,
    pub manifest: u64,
    pub scope: FileScope,
    pub limits: Limits,
    pub staging: &'a Path,
}

pub(crate) struct Staged {
    pub bytes: u64,
    pub files: usize,
}

impl Depot<'_> {
    pub(crate) async fn stage(
        &self,
        client: &SteamClient<LoggedIn>,
        progress: &Progress,
    ) -> Result<Staged> {
        let key = client
            .get_depot_decryption_key(DepotId(self.id), AppId(WE_APP_ID))
            .await
            .map_err(classify_steam)?;
        let servers = client
            .get_cdn_servers(CellId(0), Some(5))
            .await
            .map_err(classify_steam)?;
        if servers.is_empty() {
            return Err(Error::Download("no Steam CDN servers".to_string()));
        }
        let servers = CdnServerPool::new(servers);
        let cdn = CdnClient::new().map_err(classify_steam)?;
        let mut manifest = self.manifest(client, &cdn, &servers, &key).await?;
        manifest
            .files
            .retain(|file| self.scope.keeps(&file.filename));
        if manifest.files.is_empty() {
            return Err(Error::Download(format!(
                "depot {} has no files to download",
                self.id
            )));
        }
        let (bytes, files) = validate_manifest(&manifest, &self.limits)?;
        fs::create_dir_all(self.staging)?;
        prune_staging(self.staging, &manifest)?;
        let counter = Arc::new(ByteCounter {
            done: AtomicU64::new(0),
            total: bytes,
            progress: Arc::clone(progress),
        });
        counter.add(0);
        self.fetch(
            manifest,
            key,
            CdnChunkFetcher::new(cdn, servers, None),
            counter,
        )
        .await?;
        return Ok(Staged { bytes, files });
    }

    async fn manifest(
        &self,
        client: &SteamClient<LoggedIn>,
        cdn: &CdnClient,
        servers: &CdnServerPool,
        key: &DepotKey,
    ) -> Result<DepotManifest> {
        let (depot, id) = (DepotId(self.id), ManifestId(self.manifest));
        let code = client
            .get_manifest_request_code(AppId(WE_APP_ID), depot, id, None, None)
            .await
            .map_err(classify_steam)?
            .unwrap_or(0);
        let data = cdn
            .download_manifest_pooled(servers, depot, id, code, None)
            .await
            .map_err(classify_steam)?;
        let mut manifest = parse_cdn_manifest(&data)
            .map_err(|error| Error::Download(format!("manifest: {error}")))?;
        if manifest.filenames_encrypted {
            manifest
                .decrypt_filenames(key)
                .map_err(|error| Error::Download(format!("manifest names: {error}")))?;
        }
        return Ok(manifest);
    }

    async fn fetch(
        &self,
        manifest: DepotManifest,
        key: DepotKey,
        chunks: CdnChunkFetcher,
        counter: Arc<ByteCounter>,
    ) -> Result<()> {
        let fetcher = Arc::new(CountingFetcher {
            inner: chunks,
            chunk_sizes: manifest
                .files
                .iter()
                .flat_map(|file| &file.chunks)
                .map(|chunk| (chunk.id.clone(), u64::from(chunk.uncompressed_size)))
                .collect(),
            permits: Semaphore::new(MAX_PARALLEL_CHUNKS),
            counter: Arc::clone(&counter),
        });
        let mut jobs = JoinSet::new();
        for part in split_manifest(manifest) {
            let (events, skipped) = mpsc::unbounded_channel();
            let job = DepotJob::builder()
                .depot_id(DepotId(self.id))
                .depot_key(key.clone())
                .install_dir(self.staging.to_path_buf())
                .max_downloads(MAX_CHUNKS_PER_FILE)
                .verify(true)
                .non_atomic(true)
                .event_sender(events)
                .build()
                .map_err(|error| Error::Download(error.to_string()))?;
            let fetcher = Arc::clone(&fetcher);
            let counter = Arc::clone(&counter);
            jobs.spawn(async move {
                let sizes = part
                    .files
                    .iter()
                    .map(|file| (file.filename.clone(), file.size))
                    .collect();
                let download = async move { job.download(&part, fetcher).await };
                let (result, ()) = tokio::join!(download, count_skipped(skipped, sizes, &counter));
                return result.map_err(|report| Error::Download(report.to_string()));
            });
        }
        while let Some(finished) = jobs.join_next().await {
            finished.map_err(|error| Error::Download(error.to_string()))??;
        }
        return Ok(());
    }
}

async fn count_skipped(
    mut events: mpsc::UnboundedReceiver<DownloadEvent>,
    sizes: HashMap<String, u64>,
    counter: &ByteCounter,
) {
    while let Some(event) = events.recv().await {
        if let DownloadEvent::FileSkipped { filename } = event {
            counter.add(sizes.get(&filename).copied().unwrap_or(0));
        }
    }
}

pub(crate) fn classify_steam(error: steamroom::Error) -> Error {
    if let steamroom::Error::Connection(connection) = &error {
        match connection {
            ConnectionError::DepotAccessDenied(depot)
                if *depot == WE_APP_ID || *depot == SCENE_ASSETS_DEPOT =>
            {
                return Error::NotOwned;
            }
            ConnectionError::ServiceMethodFailed(
                EResultError::AccessDenied
                | EResultError::InsufficientPrivilege
                | EResultError::Banned,
            ) => return Error::NotOwned,
            _ => {}
        }
    }
    return Error::Steam(error);
}

pub fn safe_relative_path(raw: &str) -> Result<PathBuf> {
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return Err(Error::UnsafePath(raw.to_string()));
    }
    let mut out = PathBuf::new();
    for component in trimmed.split('/') {
        if component.is_empty()
            || component == "."
            || component == ".."
            || component.contains('\0')
            || component.len() > 255
        {
            return Err(Error::UnsafePath(raw.to_string()));
        }
        out.push(component);
    }
    return Ok(out);
}

pub fn validate_manifest(manifest: &DepotManifest, limits: &Limits) -> Result<(u64, usize)> {
    let mut total: u64 = 0;
    let mut files: usize = 0;
    for file in &manifest.files {
        safe_relative_path(&file.filename)?;
        let flags = DepotFileFlags::from_bits_retain(file.flags);
        if flags.is_symlink() || file.link_target.is_some() {
            return Err(Error::UnsafePath(format!(
                "symlink in manifest: {}",
                file.filename
            )));
        }
        files += 1;
        if files > limits.max_files {
            return Err(Error::TooManyFiles {
                count: files,
                limit: limits.max_files,
            });
        }
        total = total.saturating_add(file.size);
        if total > limits.max_item_bytes {
            return Err(Error::ItemTooLarge {
                size: total,
                limit: limits.max_item_bytes,
            });
        }
    }
    return Ok((total, files));
}

struct ByteCounter {
    done: AtomicU64,
    total: u64,
    progress: Progress,
}

impl ByteCounter {
    fn add(&self, bytes: u64) {
        let done = self.done.fetch_add(bytes, Ordering::Relaxed) + bytes;
        (self.progress)(done.min(self.total), self.total);
    }
}

struct CountingFetcher {
    inner: CdnChunkFetcher,
    chunk_sizes: HashMap<ChunkId, u64>,
    permits: Semaphore,
    counter: Arc<ByteCounter>,
}

impl ChunkFetcher for CountingFetcher {
    async fn fetch_chunk(
        &self,
        depot_id: DepotId,
        chunk_id: &ChunkId,
    ) -> std::result::Result<Bytes, BoxError> {
        let _permit = self.permits.acquire().await?;
        let data = self.inner.fetch_chunk(depot_id, chunk_id).await?;
        self.counter
            .add(self.chunk_sizes.get(chunk_id).copied().unwrap_or(0));
        return Ok(data);
    }
}

fn split_manifest(mut manifest: DepotManifest) -> Vec<DepotManifest> {
    let mut files = std::mem::take(&mut manifest.files);
    files.sort_by_key(|file| std::cmp::Reverse(file.size));
    let mut parts = vec![manifest; files.len().min(MAX_PARALLEL_FILES)];
    let count = parts.len();
    for (index, file) in files.into_iter().enumerate() {
        parts[index % count].files.push(file);
    }
    return parts;
}

fn prune_staging(staging: &Path, manifest: &DepotManifest) -> Result<()> {
    let mut wanted: HashSet<PathBuf> = HashSet::new();
    for file in &manifest.files {
        let path = staging.join(safe_relative_path(&file.filename)?);
        for parent in path.ancestors().take_while(|parent| *parent != staging) {
            wanted.insert(parent.to_path_buf());
        }
    }
    return prune_dir(staging, &wanted);
}

fn prune_dir(dir: &Path, wanted: &HashSet<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let is_dir = entry.file_type()?.is_dir();
        if wanted.contains(&path) {
            if is_dir {
                prune_dir(&path, wanted)?;
            }
        } else if is_dir {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    return Ok(());
}

#[cfg(test)]
mod tests {
    use steamroom::depot::manifest::ManifestFile;

    use super::*;

    #[test]
    fn safe_relative_path_accepts_nested_and_refuses_escapes() {
        assert_eq!(
            safe_relative_path("scene/objects\\1.json").expect("path"),
            PathBuf::from("scene/objects/1.json")
        );
        assert_eq!(
            safe_relative_path("folder/").expect("dir"),
            PathBuf::from("folder")
        );
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../b",
            "a//b",
            "./a",
            "\\\\server\\share",
            "a\0b",
        ] {
            assert!(
                matches!(safe_relative_path(bad), Err(Error::UnsafePath(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn validate_manifest_refuses_parent_and_symlink_and_caps() {
        let mut manifest = DepotManifest::new(vec![
            ManifestFile::new("project.json".to_string(), 10),
            ManifestFile::new("scene/scene.pkg".to_string(), 20),
        ]);
        assert_eq!(
            validate_manifest(&manifest, &Limits::default()).expect("ok"),
            (30, 2)
        );
        let tiny = Limits {
            max_item_bytes: 25,
            max_files: 10,
        };
        assert!(matches!(
            validate_manifest(&manifest, &tiny),
            Err(Error::ItemTooLarge { .. })
        ));
        let too_few = Limits {
            max_item_bytes: 100,
            max_files: 1,
        };
        assert!(matches!(
            validate_manifest(&manifest, &too_few),
            Err(Error::TooManyFiles { .. })
        ));
        manifest.files[1].filename = "../escape".to_string();
        assert!(matches!(
            validate_manifest(&manifest, &Limits::default()),
            Err(Error::UnsafePath(_))
        ));
        manifest.files[1].filename = "link".to_string();
        manifest.files[1].flags = DepotFileFlags::SYMLINK.bits();
        assert!(matches!(
            validate_manifest(&manifest, &Limits::default()),
            Err(Error::UnsafePath(_))
        ));
        let mut link = ManifestFile::new("link2".to_string(), 0);
        link.link_target = Some("/etc/passwd".to_string());
        let manifest = DepotManifest::new(vec![link]);
        assert!(matches!(
            validate_manifest(&manifest, &Limits::default()),
            Err(Error::UnsafePath(_))
        ));
    }

    #[test]
    fn asset_scope_keeps_only_assets_tree() {
        let mut manifest = DepotManifest::new(vec![
            ManifestFile::new("assets/shaders/a.glsl".to_string(), 3),
            ManifestFile::new("assets\\materials\\b.json".to_string(), 2),
            ManifestFile::new("assets2/nope".to_string(), 5),
            ManifestFile::new("assets\\datasets\\sam.onnx".to_string(), 5),
            ManifestFile::new("runtime/foo".to_string(), 5),
            ManifestFile::new("assets/".to_string(), 0),
            ManifestFile::new("assets/../escape".to_string(), 1),
        ]);
        manifest
            .files
            .retain(|file| FileScope::Assets.keeps(&file.filename));
        let names: Vec<&str> = manifest
            .files
            .iter()
            .map(|file| file.filename.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "assets/shaders/a.glsl",
                "assets\\materials\\b.json",
                "assets/../escape"
            ]
        );
        assert!(matches!(
            validate_manifest(&manifest, &Limits::default()),
            Err(Error::UnsafePath(_))
        ));
        manifest.files.pop();
        assert_eq!(
            validate_manifest(&manifest, &Limits::default()).expect("ok"),
            (5, 2)
        );
    }

    #[test]
    fn prune_staging_drops_files_of_an_older_version() {
        let staging = std::env::temp_dir().join(format!("lw-prune-{}", std::process::id()));
        for path in ["models/a.mdl", "models/old.mdl", "old/b.json", "scene.pkg"] {
            let path = staging.join(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            fs::write(path, "x").expect("write");
        }
        let manifest = DepotManifest::new(vec![
            ManifestFile::new("models\\a.mdl".to_string(), 1),
            ManifestFile::new("scene.pkg".to_string(), 1),
        ]);
        prune_staging(&staging, &manifest).expect("prune");
        assert!(staging.join("models/a.mdl").is_file());
        assert!(staging.join("scene.pkg").is_file());
        assert!(!staging.join("models/old.mdl").exists());
        assert!(!staging.join("old").exists());
        fs::remove_dir_all(&staging).expect("clean");
    }

    #[test]
    fn split_manifest_keeps_every_file_once() {
        let files = (0..40)
            .map(|index| ManifestFile::new(format!("f{index}"), index))
            .collect();
        let parts = split_manifest(DepotManifest::new(files));
        assert_eq!(parts.len(), MAX_PARALLEL_FILES);
        let names: HashSet<String> = parts
            .iter()
            .flat_map(|part| part.files.iter().map(|file| file.filename.clone()))
            .collect();
        assert_eq!(names.len(), 40);
        assert_eq!(parts.iter().map(|part| part.files.len()).sum::<usize>(), 40);
    }
}
