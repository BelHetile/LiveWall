use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use prost::Message;
use serde::{Deserialize, Serialize};
use steamroom::apps::AppDetails;
use steamroom::client::{LoggedIn, SteamClient};
use steamroom::depot::{AppId, DepotId, ManifestId};
use steamroom::generated::{CPublishedFileGetDetailsRequest, CPublishedFileGetDetailsResponse};

use crate::depot::{Depot, FileScope, Limits, classify_steam};
use crate::details::published_details_many;
use crate::error::{Error, Result};
use crate::http::Http;
use crate::login::SteamSession;
use crate::queue::Job;

pub const WE_APP_ID: u32 = 431_960;
pub const SCENE_ASSETS_DEPOT: u32 = 431_961;
const ASSETS_STAGING: &str = ".assets.staging";
const ASSETS_OLD: &str = ".assets.old";
const STAGING_DIR: &str = ".staging";
const META_DIR: &str = ".livewall-workshop";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub id: u64,
    pub title: String,
    pub time_updated: i64,
    pub manifest: u64,
    pub size: u64,
    pub base: Option<u64>,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledAssets {
    pub manifest: u64,
    pub path: PathBuf,
    pub size: u64,
    pub files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Meta {
    title: String,
    time_updated: i64,
    manifest: u64,
    size: u64,
    base: Option<u64>,
    installed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheck {
    pub id: u64,
    pub title: String,
    pub installed_updated: Option<i64>,
    pub latest_updated: i64,
    pub latest_size: u64,
    pub update_available: bool,
}

struct SteamItem {
    title: String,
    hcontent: u64,
    size: u64,
    time_updated: i64,
}

async fn steam_item(client: &SteamClient<LoggedIn>, id: u64) -> Result<SteamItem> {
    let request = CPublishedFileGetDetailsRequest {
        publishedfileids: vec![id],
        includechildren: Some(true),
        ..Default::default()
    };
    let response = client
        .call_service_method("PublishedFile.GetDetails#1", &request.encode_to_vec())
        .await
        .map_err(classify_steam)?;
    let details: CPublishedFileGetDetailsResponse = response.decode()?;
    let item = details
        .publishedfiledetails
        .into_iter()
        .next()
        .ok_or(Error::NotFound(id))?;
    if item.consumer_appid.unwrap_or(0) != WE_APP_ID {
        return Err(Error::NotFound(id));
    }
    let hcontent = item.hcontent_file.unwrap_or(0);
    if hcontent == 0 {
        return Err(Error::NoContent(id));
    }
    return Ok(SteamItem {
        title: item
            .title
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| id.to_string()),
        hcontent,
        size: item.file_size.unwrap_or(0),
        time_updated: i64::from(item.time_updated.unwrap_or(0)),
    });
}

pub fn project_dependency(project_json: &str) -> Option<u64> {
    let text = project_json.trim_start_matches('\u{feff}');
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let dependency = value.get("dependency")?;
    let id = match dependency {
        serde_json::Value::String(text) => text.trim().parse::<u64>().ok()?,
        serde_json::Value::Number(number) => number.as_u64()?,
        _ => return None,
    };
    return (id != 0).then_some(id);
}

fn meta_path(root: &Path, id: u64) -> PathBuf {
    return root.join(META_DIR).join(format!("{id}.json"));
}

fn read_meta(root: &Path, id: u64) -> Result<Option<Meta>> {
    return match fs::read_to_string(meta_path(root, id)) {
        Ok(text) => Ok(Some(serde_json::from_str(&text)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    };
}

pub fn clear_originals(root: &Path) -> std::io::Result<()> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let is_item = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.parse::<u64>().is_ok());
        if is_item && entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        }
    }
    return Ok(());
}

pub fn forget(root: &Path, id: u64) -> std::io::Result<()> {
    return match fs::remove_file(meta_path(root, id)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    };
}

pub fn installed(root: &Path, id: u64) -> Result<Option<Installed>> {
    let path = root.join(id.to_string());
    if !path.is_dir() {
        return Ok(None);
    }
    let Some(meta) = read_meta(root, id)? else {
        return Ok(None);
    };
    return Ok(Some(Installed {
        id,
        title: meta.title,
        time_updated: meta.time_updated,
        manifest: meta.manifest,
        size: meta.size,
        base: meta.base,
        path,
    }));
}

pub async fn check_updates(http: &Http, root: &Path, ids: &[u64]) -> Result<Vec<UpdateCheck>> {
    let details = published_details_many(http, ids).await?;
    let mut checks = Vec::with_capacity(details.len());
    for detail in details {
        let installed_updated = read_meta(root, detail.id)?.map(|meta| meta.time_updated);
        let update_available = installed_updated
            .is_some_and(|installed_updated| detail.time_updated > installed_updated);
        checks.push(UpdateCheck {
            id: detail.id,
            title: detail.title,
            installed_updated,
            latest_updated: detail.time_updated,
            latest_size: detail.size,
            update_available,
        });
    }
    return Ok(checks);
}

fn write_meta(root: &Path, id: u64, meta: &Meta) -> Result<()> {
    let dir = root.join(META_DIR);
    fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{id}.json.tmp"));
    let target = dir.join(format!("{id}.json"));
    fs::write(&tmp, serde_json::to_vec(meta)?)?;
    fs::rename(&tmp, &target)?;
    return Ok(());
}

fn now_seconds() -> i64 {
    return SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
        });
}

fn swap_into_place(staging: &Path, target: &Path, old: &Path) -> Result<()> {
    if old.exists() {
        fs::remove_dir_all(old)?;
    }
    let had_old = target.exists();
    if had_old {
        fs::rename(target, old)?;
    }
    if let Err(error) = fs::rename(staging, target) {
        if had_old {
            let _ = fs::rename(old, target);
        }
        return Err(error.into());
    }
    if had_old {
        let _ = fs::remove_dir_all(old);
    }
    return Ok(());
}

fn scene_assets_manifest(details: &AppDetails) -> Option<ManifestId> {
    return details
        .depot(DepotId(SCENE_ASSETS_DEPOT))?
        .manifest("public")
        .map(|manifest| manifest.manifest_id);
}

pub(crate) struct Downloader {
    pub session: SteamSession,
    pub root: PathBuf,
    pub limits: Limits,
}

impl Downloader {
    pub(crate) async fn item(
        &self,
        job: &Job<Installed>,
        id: u64,
        known_bases: Option<&[u64]>,
    ) -> Result<Installed> {
        let root = &self.root;
        let item = steam_item(self.session.client(), id).await?;
        let progress = job.progress(item.title.clone());
        progress(0, item.size);
        if item.size > self.limits.max_item_bytes {
            return Err(Error::ItemTooLarge {
                size: item.size,
                limit: self.limits.max_item_bytes,
            });
        }
        let staging = root.join(STAGING_DIR).join(id.to_string());
        let depot = Depot {
            id: WE_APP_ID,
            manifest: item.hcontent,
            scope: FileScope::All,
            limits: self.limits,
            staging: &staging,
        };
        let staged = depot.stage(self.session.client(), &progress).await?;
        let mut base = None;
        if let Some(known_bases) = known_bases
            && let Ok(project) = fs::read_to_string(staging.join("project.json"))
            && let Some(base_id) = project_dependency(&project)
            && base_id != id
        {
            if !known_bases.contains(&base_id) && installed(root, base_id)?.is_none() {
                Box::pin(self.item(job, base_id, None)).await?;
            }
            base = Some(base_id);
        }
        let path = root.join(id.to_string());
        let old = root.join(STAGING_DIR).join(format!("{id}.old"));
        swap_into_place(&staging, &path, &old)?;
        let meta = Meta {
            title: item.title.clone(),
            time_updated: item.time_updated,
            manifest: item.hcontent,
            size: staged.bytes,
            base,
            installed_at: now_seconds(),
        };
        write_meta(root, id, &meta)?;
        return Ok(Installed {
            id,
            title: item.title,
            time_updated: item.time_updated,
            manifest: item.hcontent,
            size: staged.bytes,
            base,
            path,
        });
    }

    pub(crate) async fn assets(&self, job: &Job<InstalledAssets>) -> Result<InstalledAssets> {
        let client = self.session.client();
        let details = client
            .app_details(AppId(WE_APP_ID))
            .await
            .map_err(classify_steam)?;
        let manifest = scene_assets_manifest(&details).ok_or_else(|| {
            return Error::Download(format!(
                "Wallpaper Engine has no public manifest for depot {SCENE_ASSETS_DEPOT}"
            ));
        })?;
        let staging = self.root.join(ASSETS_STAGING);
        let depot = Depot {
            id: SCENE_ASSETS_DEPOT,
            manifest: manifest.0,
            scope: FileScope::Assets,
            limits: self.limits,
            staging: &staging,
        };
        let staged = depot.stage(client, &job.progress(String::new())).await?;
        let path = self.root.join("assets");
        swap_into_place(&staging.join("assets"), &path, &self.root.join(ASSETS_OLD))?;
        fs::remove_dir_all(&staging)?;
        return Ok(InstalledAssets {
            manifest: manifest.0,
            path,
            size: staged.bytes,
            files: staged.files,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_dependency_reads_string_or_number_and_skips_missing() {
        assert_eq!(
            project_dependency(r#"{"title":"Starcraft","dependency":"3122339805"}"#),
            Some(3_122_339_805)
        );
        assert_eq!(project_dependency(r#"{"dependency":42}"#), Some(42));
        assert_eq!(
            project_dependency("\u{feff}{\"dependency\":\"7\"}"),
            Some(7)
        );
        assert_eq!(project_dependency(r#"{"dependency":"nope"}"#), None);
        assert_eq!(project_dependency(r#"{"dependency":""}"#), None);
        assert_eq!(project_dependency(r#"{"dependency":0}"#), None);
        assert_eq!(project_dependency(r#"{"title":"no dep"}"#), None);
        assert_eq!(project_dependency("not json"), None);
    }

    #[test]
    fn metadata_round_trip_and_update_check_logic() {
        let root =
            std::env::temp_dir().join(format!("lw-workshop-meta-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("123")).expect("mkdir");
        assert!(installed(&root, 123).expect("none").is_none());
        write_meta(
            &root,
            123,
            &Meta {
                title: "T".to_string(),
                time_updated: 500,
                manifest: 9,
                size: 10,
                base: Some(456),
                installed_at: 1,
            },
        )
        .expect("meta");
        let got = installed(&root, 123).expect("some").expect("present");
        assert_eq!(got.title, "T");
        assert_eq!(got.time_updated, 500);
        assert_eq!(got.base, Some(456));
        assert_eq!(got.path, root.join("123"));
        fs::create_dir_all(root.join("assets")).expect("assets");
        clear_originals(&root).expect("clear");
        assert!(!root.join("123").exists());
        assert!(root.join("assets").is_dir());
        assert!(installed(&root, 123).expect("none").is_none());
        let meta = read_meta(&root, 123).expect("read").expect("kept");
        assert_eq!(meta.time_updated, 500);
        forget(&root, 123).expect("forget");
        forget(&root, 123).expect("forget twice");
        assert!(read_meta(&root, 123).expect("read").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scene_assets_manifest_comes_from_public_pics_branch() {
        let parse = |text: &str| {
            let kv = steamroom::types::key_value::parse_text_kv(text).expect("kv");
            AppDetails::from_key_values(AppId(WE_APP_ID), kv)
        };
        let full = parse(
            r#""431960" { "depots" { "431961" { "manifests" { "public" { "gid" "8848" } } } } }"#,
        );
        assert_eq!(scene_assets_manifest(&full), Some(ManifestId(8848)));
        let bare = parse(r#""431960" { "depots" { "431961" { "manifests" { "public" "99" } } } }"#);
        assert_eq!(scene_assets_manifest(&bare), Some(ManifestId(99)));
        let beta =
            parse(r#""431960" { "depots" { "431961" { "manifests" { "beta" { "gid" "1" } } } } }"#);
        assert_eq!(scene_assets_manifest(&beta), None);
        let other_app = parse(
            r#""431960" { "depots" { "431960" { "manifests" { "public" { "gid" "5" } } } } }"#,
        );
        assert_eq!(scene_assets_manifest(&other_app), None);
    }
}
