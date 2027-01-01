use std::path::PathBuf;
use std::sync::Arc;

use proto::{ErrorCode, Response, ResponseBody};
use serde::Serialize;
use tokio::sync::oneshot;

use crate::download;
use crate::i18n;
use crate::import;
use crate::media::probe;
use crate::media::{optimize, plan};
use crate::model::{FolderId, Item, ItemId, ItemKind};
use crate::paths::{DirKind, Paths};
use crate::tools;

use super::route::{ok, parse_folder, parse_item};
use super::{App, Event, LOCKED, NO_SUCH_FOLDER, NO_SUCH_ITEM, post};

const NO_OPTIMIZE_JOB: &str = i18n::key("no optimize job for this item");

impl App {
    pub(super) fn start_import(
        &mut self,
        paths: Vec<String>,
        folder: Option<&str>,
        reply: oneshot::Sender<Response>,
    ) {
        let folder = match folder.map(parse_folder).transpose() {
            Ok(folder) => folder,
            Err(response) => {
                let _ = reply.send(response);
                return;
            }
        };
        if folder.is_some_and(|id| !self.library.has_folder(id)) {
            let _ = reply.send(Response::err(ErrorCode::NotFound, NO_SUCH_FOLDER));
            return;
        }
        if !self.unlocked && self.library.is_locked_folder(folder) {
            let _ = reply.send(Response::err(ErrorCode::Locked, LOCKED));
            return;
        }
        let dest = self.paths.wallpapers_dir();
        let thumbs = self.paths.thumbs_dir();
        let policy = self.probe_policy();
        let bases = self.bundle_folders();
        self.handle.spawn(async move {
            let transfer = import::Transfer::Copy;
            let report = import::run(&paths, &dest, &thumbs, policy, transfer, bases).await;
            post(Event::ImportDone {
                report,
                folder,
                reply,
            });
        });
    }

    pub(super) fn bundle_folders(&self) -> import::Bases {
        return self
            .library
            .items
            .iter()
            .filter(|item| item.kind.is_folder())
            .filter(|item| self.unlocked || !self.library.is_private_id(item.id))
            .filter_map(|item| Some((item.workshop?, PathBuf::from(&item.path))))
            .collect();
    }

    pub(super) fn finish_import(
        &mut self,
        report: &import::Report,
        folder: Option<FolderId>,
    ) -> Response {
        let added = report.imported.len();
        let items: Vec<Item> = report
            .imported
            .iter()
            .map(|imported| imported.item.clone())
            .collect();
        if let Err(response) = self.add_items(items, folder) {
            return response;
        }
        return ok(&AddReport {
            added,
            skipped: report.skipped,
            results: &report.results,
        });
    }

    pub(super) fn add_items(
        &mut self,
        mut items: Vec<Item>,
        folder: Option<FolderId>,
    ) -> Result<(), Response> {
        let av1: Vec<String> = if probe::av1_hardware() {
            Vec::new()
        } else {
            items
                .iter()
                .filter(|item| item.codec.as_deref() == Some("av01"))
                .map(|item| item.title.clone())
                .collect()
        };
        if !av1.is_empty() {
            crate::ui::av1_notice(&av1, self.settings.optimize_on_import);
        }
        let mut queue = Vec::new();
        for item in &mut items {
            item.volume = self.settings.volume;
            item.speed = self.settings.speed;
            if item.needs_optimize && self.settings.optimize_on_import {
                queue.push(item.id);
            }
        }
        let ids: Vec<ItemId> = items.iter().map(|item| item.id).collect();
        self.library.items.extend(items);
        let moved = folder
            .filter(|id| !ids.is_empty() && self.library.has_folder(*id))
            .map(|folder| self.move_to_folder(&ids, Some(folder)));
        self.save_and_reapply();
        for item in queue {
            let _ = self.on_optimize_requested(item);
        }
        return match moved {
            Some(response) if matches!(response.body, ResponseBody::Err(_)) => Err(response),
            _ => Ok(()),
        };
    }

    pub(super) fn finish_download_import(&mut self, job: &str, items: Vec<Item>) {
        let done = items.first().map(|item| download::JobState::Done {
            item: item.id.to_string(),
            path: item.path.clone(),
        });
        let _ = self.add_items(items, None);
        if let Some(state) = done {
            self.downloads.complete(job, state);
        }
    }

    pub(super) fn start_download(
        &mut self,
        url: String,
        consent: bool,
        reply: oneshot::Sender<Response>,
    ) {
        let queue = Arc::clone(&self.downloads);
        let paths = self.paths.clone();
        let settings_consent = self.settings.tools.install_consent;
        let policy = self.probe_policy();
        let height = self.max_display_px();
        let av1_hw = probe::av1_hardware();
        self.preparing_downloads += 1;
        crate::ui::changed();
        self.reply_with(reply, async move {
            let resolved = resolve_download(
                &url,
                consent || settings_consent,
                &paths,
                policy,
                height,
                av1_hw,
                &queue,
            )
            .await;
            post(Event::DownloadResolved);
            return match resolved {
                Ok(id) => ok(&serde_json::json!({ "id": id, "state": "queued" })),
                Err((code, message)) => Response::err(code, message),
            };
        });
    }

    pub(super) fn finish_optimize(
        &mut self,
        item: ItemId,
        result: Result<optimize::Optimized, String>,
    ) {
        match result {
            Ok(optimized) => {
                if let Some(entry) = self.library.item_mut(item) {
                    entry.path = optimized.path;
                    entry.kind = optimized.probe.kind;
                    entry.width = optimized.probe.width;
                    entry.height = optimized.probe.height;
                    entry.fps = optimized.probe.fps;
                    entry.codec = optimized.probe.codec;
                    entry.audio_codec = optimized.probe.audio_codec;
                    entry.hdr = optimized.probe.hdr;
                    entry.duration = optimized.probe.duration;
                    entry.playable = true;
                    entry.needs_optimize = false;
                    entry.optimize_reason = None;
                    entry.optimized = true;
                }
                self.engine.forget(item);
                tracing::info!(%item, "optimize complete");
            }
            Err(reason) => {
                let playable = self.library.item(item).is_some_and(|entry| entry.playable);
                if playable {
                    tracing::warn!(%item, %reason, "optimize failed; keeping original");
                } else {
                    tracing::warn!(%item, %reason, "optimize failed; removing unplayable item");
                    let _ = self.remove_items(&[item.to_string()]);
                }
            }
        }
        self.save_and_reapply();
    }

    pub(super) fn start_probe(&mut self, path: String, reply: oneshot::Sender<Response>) {
        let Some(kind) = std::path::Path::new(&path)
            .extension()
            .and_then(|value| value.to_str())
            .and_then(import::kind_for)
        else {
            let _ = reply.send(Response::err(
                ErrorCode::Media,
                i18n::key("unsupported format"),
            ));
            return;
        };
        let policy = self.probe_policy();
        self.reply_with(reply, async move {
            let task = tokio::task::spawn_blocking(move || {
                let found = probe::inspect(std::path::Path::new(&path), kind);
                let verdict = probe::verdict(&found, policy);
                return (found, verdict);
            });
            return match task.await {
                Ok((found, verdict)) => {
                    ok(&serde_json::json!({ "probe": found, "verdict": verdict }))
                }
                Err(_) => Response::err(ErrorCode::Internal, i18n::key("probe failed")),
            };
        });
    }

    pub(super) fn start_tools(&mut self, reply: oneshot::Sender<Response>) {
        let tools_dir = self.paths.tools_dir();
        self.reply_with(reply, async move {
            let report = tools::report(&tools_dir).await;
            return ok(&report);
        });
    }

    pub(super) fn start_tools_install(
        &mut self,
        tool: &str,
        consent: bool,
        reply: oneshot::Sender<Response>,
    ) {
        let Some(kind) = tools::ToolKind::from_id(tool) else {
            let _ = reply.send(Response::err(ErrorCode::Invalid, i18n::key("unknown tool")));
            return;
        };
        if !consent && !self.settings.tools.install_consent {
            let _ = reply.send(Response::err(
                ErrorCode::ConsentRequired,
                i18n::key("tool installation requires consent"),
            ));
            return;
        }
        let tools_dir = self.paths.tools_dir();
        self.reply_with(reply, async move {
            return match tools::install(kind, &tools_dir).await {
                Ok(path) => {
                    ok(&serde_json::json!({ "tool": kind, "path": path.to_string_lossy() }))
                }
                Err(message) => Response::err(ErrorCode::ToolMissing, message),
            };
        });
    }

    fn on_optimize_requested(&self, item: ItemId) -> Result<(), (ErrorCode, String)> {
        let Some(entry) = self.library.item(item) else {
            return Err((ErrorCode::NotFound, NO_SUCH_ITEM.to_string()));
        };
        if !entry.needs_optimize {
            return Err((
                ErrorCode::Media,
                i18n::key("item does not need optimization").to_string(),
            ));
        }
        let tools_dir = self.paths.tools_dir();
        let container = std::path::Path::new(&entry.path)
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase);
        let route = if entry.kind == ItemKind::Gif {
            plan::Route::Apple
        } else {
            plan::route(
                container.as_deref(),
                entry.codec.as_deref(),
                probe::av1_hardware(),
            )
        };
        let ffmpeg = match route {
            plan::Route::Apple => None,
            plan::Route::Ffmpeg => match tools::locate(tools::ToolKind::Ffmpeg, &tools_dir) {
                Some(path) => Some(path),
                None => {
                    return Err((
                        ErrorCode::ToolMissing,
                        i18n::key("ffmpeg is not installed").to_string(),
                    ));
                }
            },
        };
        let fallback = plan::Source {
            width: entry.width,
            height: entry.height,
            fps: entry.fps,
            bit_depth: None,
            hdr: entry.hdr,
            transfer: None,
            audio: plan::audio_plan(entry.audio_codec.as_deref(), false),
        };
        let job = optimize::Job {
            item,
            kind: entry.kind,
            input: PathBuf::from(&entry.path),
            thumbs_dir: self
                .paths
                .dir_for(DirKind::Thumbs, self.library.visibility(entry)),
            ffmpeg,
            fps_limit: self.settings.optimize_fps_limit,
            max_pixels: self.max_display_px(),
            duration: entry.duration,
            fallback,
        };
        if !self.optimize.enqueue(job) {
            return Err((
                ErrorCode::Busy,
                i18n::key("optimize is already queued for this item").to_string(),
            ));
        }
        return Ok(());
    }

    pub(super) fn start_optimize(&self, id: &str) -> Result<Response, Response> {
        let uuid = parse_item(id)?;
        return Ok(match self.on_optimize_requested(uuid) {
            Ok(()) => ok(&serde_json::json!({ "id": id, "state": "queued" })),
            Err((code, message)) => Response::err(code, message),
        });
    }

    pub(super) fn optimize_status(&self, id: &str) -> Result<Response, Response> {
        let uuid = parse_item(id)?;
        if !self.unlocked && self.library.is_private_id(uuid) {
            return Ok(Response::err(ErrorCode::NotFound, NO_OPTIMIZE_JOB));
        }
        return Ok(match self.optimize.status(uuid) {
            Some(state) => ok(&state.report(uuid)),
            None => Response::err(ErrorCode::NotFound, NO_OPTIMIZE_JOB),
        });
    }

    pub(super) fn download_status(&self, id: &str) -> Response {
        if let Some(job) = id.parse().ok().and_then(|id| self.workshop_report(id)) {
            return ok(&job);
        }
        return match self.downloads.status(id) {
            Some(state) => ok(&state.report(id)),
            None => Response::err(ErrorCode::NotFound, i18n::key("no such download job")),
        };
    }

    pub(super) fn probe_policy(&self) -> probe::Policy {
        return probe::Policy {
            fps_limit: self.settings.optimize_fps_limit,
            max_pixels: self.max_display_px(),
        };
    }

    pub(super) fn max_display_px(&self) -> u32 {
        return self.engine.max_display_px();
    }

    pub fn optimize_progress(&self, item: ItemId) -> Option<f64> {
        return match self.optimize.status(item)? {
            optimize::JobState::Queued => Some(0.0),
            optimize::JobState::Running { percent, .. } => Some(percent),
            _ => None,
        };
    }

    pub fn preparing_downloads(&self) -> usize {
        return self.preparing_downloads;
    }

    pub fn download_progress(&self) -> Vec<download::JobReport> {
        return self
            .downloads
            .reports()
            .into_iter()
            .filter(|report| {
                matches!(
                    report.state,
                    download::Phase::Queued
                        | download::Phase::Downloading
                        | download::Phase::Merging
                        | download::Phase::Importing
                )
            })
            .collect();
    }

    pub fn ensure_thumbnail(&self, item: &Item) {
        let (id, kind, path, duration) =
            (item.id, item.kind, PathBuf::from(&item.path), item.duration);
        let thumbs = self
            .paths
            .dir_for(DirKind::Thumbs, self.library.visibility(item));
        self.handle.spawn(async move {
            if crate::media::thumb::ensure(id, kind, path, duration, thumbs)
                .await
                .is_some()
            {
                crate::ui::changed();
            }
        });
    }
}

async fn resolve_download(
    url: &str,
    consent: bool,
    paths: &Paths,
    policy: probe::Policy,
    height: u32,
    av1_hw: bool,
    queue: &download::Queue,
) -> Result<String, (ErrorCode, String)> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err((ErrorCode::Invalid, i18n::key("invalid url").to_string()));
    }
    let tools_dir = paths.tools_dir();
    let yt_dlp = require_tool(tools::ToolKind::YtDlp, &tools_dir, consent).await?;
    let ffmpeg = require_tool(tools::ToolKind::Ffmpeg, &tools_dir, consent).await?;
    let deno = match tools::locate(tools::ToolKind::Deno, &tools_dir) {
        Some(path) => Some(path),
        None if consent => tools::install(tools::ToolKind::Deno, &tools_dir).await.ok(),
        None => None,
    };
    let spec = download::Spec {
        url: url.to_string(),
        yt_dlp,
        ffmpeg,
        deno,
        incoming: paths.incoming_dir(),
        wallpapers: paths.wallpapers_dir(),
        thumbs: paths.thumbs_dir(),
        policy,
        height,
        av1_hw,
    };
    return Ok(queue.enqueue(spec));
}

async fn require_tool(
    kind: tools::ToolKind,
    tools_dir: &std::path::Path,
    consent: bool,
) -> Result<PathBuf, (ErrorCode, String)> {
    if let Some(path) = tools::locate(kind, tools_dir) {
        return Ok(path);
    }
    if !consent {
        return Err((
            ErrorCode::ConsentRequired,
            format!("{kind} is not installed; consent required"),
        ));
    }
    return tools::install(kind, tools_dir)
        .await
        .map_err(|error| (ErrorCode::ToolMissing, error));
}

#[derive(Serialize)]
struct AddReport<'a> {
    added: usize,
    skipped: usize,
    results: &'a [import::PathResult],
}
