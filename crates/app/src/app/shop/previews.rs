use std::path::{Path, PathBuf};
use std::time::SystemTime;

use workshop::Http;

use super::classify;
use crate::app::{App, Event, post};
use crate::ui::workshop::Failure;

const PREVIEW_LIMIT: usize = 24 * 1024 * 1024;
const PREVIEW_FILES: usize = 240;
const PREVIEW_BYTES: u64 = 240 * 1024 * 1024;

impl App {
    pub fn workshop_request_preview(&mut self, url: String) {
        if self.shop.previews.contains_key(&url) {
            return;
        }
        let Some(http) = self.workshop_http() else {
            post(Event::WorkshopPreview {
                url,
                result: Err(Failure::Offline),
            });
            return;
        };
        let dir = self.paths.preview_cache_dir();
        let task_url = url.clone();
        let handle = self.handle.spawn(async move {
            let result = preview_bytes(&http, &dir, &task_url).await;
            post(Event::WorkshopPreview {
                url: task_url,
                result,
            });
        });
        self.shop.previews.insert(url, handle);
    }

    pub fn workshop_cancel_preview(&mut self, url: &str) {
        if let Some(task) = self.shop.previews.remove(url) {
            task.abort();
        }
    }

    pub(in crate::app) fn workshop_preview_ready(&mut self, url: &str) {
        self.shop.previews.remove(url);
    }
}

fn cache_file(dir: &Path, url: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    let digest = hasher.finalize();
    let mut name = String::with_capacity(70);
    for byte in digest {
        write!(name, "{byte:02x}").expect("writing to a string");
    }
    return dir.join(format!("{name}.img"));
}

fn prune_cache(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let time = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((time, meta.len(), entry.path()));
    }
    files.sort_by_key(|(time, _, _)| *time);
    let mut total: u64 = files.iter().map(|(_, size, _)| *size).sum();
    let mut count = files.len();
    for (_, size, path) in files {
        if count <= PREVIEW_FILES && total <= PREVIEW_BYTES {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
            count = count.saturating_sub(1);
        }
    }
}

async fn preview_bytes(http: &Http, dir: &Path, url: &str) -> Result<Vec<u8>, Failure> {
    let file = cache_file(dir, url);
    if let Ok(bytes) = std::fs::read(&file) {
        return Ok(bytes);
    }
    let bytes = http
        .get_bytes(url, PREVIEW_LIMIT)
        .await
        .map_err(|error| classify(&error))?;
    if let Err(error) = std::fs::create_dir_all(dir) {
        tracing::warn!(%error, path = %dir.display(), "cannot create the preview cache");
    } else if let Err(error) = std::fs::write(&file, &bytes) {
        tracing::warn!(%error, path = %file.display(), "cannot write the preview cache");
    } else {
        prune_cache(dir);
    }
    return Ok(bytes);
}
