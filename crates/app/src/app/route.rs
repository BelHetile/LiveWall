use proto::{ErrorCode, Request, Response};
use serde::Serialize;
use uuid::Uuid;

use crate::i18n;
use crate::model::{FolderId, ItemId};
use crate::platform::system::{self, LoginItemStatus};
use crate::playlist::{EntryId, PlaylistId};
use crate::ui::workshop::Command;

use super::placement::Selection;
use super::playlists::NO_SUCH_PLAYLIST;
use super::privacy;
use super::{App, EMPTY_NAME, LOCKED, NO_SUCH_ITEM};

const INVALID_ITEM_ID: &str = i18n::key("invalid item id");
const INVALID_FOLDER_ID: &str = i18n::key("invalid folder id");
const INVALID_PLAYLIST_ID: &str = i18n::key("invalid playlist id");
const INVALID_ENTRY_ID: &str = i18n::key("invalid playlist entry id");
pub(super) const NO_PROPERTIES: &str = i18n::key("this wallpaper has no properties to change");
const SERIALIZATION_FAILED: &str = i18n::key("serialization failed");

impl App {
    fn deny(&self, request: &Request) -> Option<Response> {
        if self.unlocked || !privacy::denies(&self.library, request) {
            return None;
        }
        return Some(Response::err(ErrorCode::Locked, LOCKED));
    }

    pub fn dispatch(&mut self, request: &Request) -> Response {
        if let Some(denied) = self.deny(request) {
            return denied;
        }
        return self.route(request).unwrap_or_else(|response| response);
    }

    fn route(&mut self, request: &Request) -> Result<Response, Response> {
        return Ok(match request {
            Request::Status => ok(&self.status_report()),
            Request::Pause => self.set_paused(true),
            Request::Resume => self.set_paused(false),
            Request::TogglePause => self.set_paused(!self.paused),
            Request::Mute => self.set_muted(true),
            Request::Unmute => self.set_muted(false),
            Request::Current => ok(&self.current_report()),
            Request::LibraryList => ok(&self.library_view()),
            Request::LibraryRemove { ids } => self.remove_library_items(ids),
            Request::LibraryRename { title: name, .. }
            | Request::FolderCreate { name }
            | Request::FolderRename { name, .. }
            | Request::PlaylistCreate { name, .. }
            | Request::PlaylistRename { name, .. }
                if name.trim().is_empty() =>
            {
                return Err(Response::err(ErrorCode::Invalid, EMPTY_NAME));
            }
            Request::LibraryRename { id, title } => self.rename_item(id, title)?,
            Request::LibraryMove { ids, folder } => self.move_items(ids, folder.as_deref())?,
            Request::FolderCreate { name } => {
                let id = self.create_folder(name.clone(), None, None);
                ok(&serde_json::json!({ "id": id.to_string(), "name": name }))
            }
            Request::FolderRename { id, name } => self.rename_folder(id, name)?,
            Request::FolderDelete { id } => self.delete_folder(parse_folder(id)?),
            Request::FolderLock { id, locked, hidden } => {
                self.set_folder_lock(parse_folder(id)?, *locked, *hidden)
            }
            Request::FolderStyle { id, icon, color } => {
                self.style_folder(parse_folder(id)?, icon.as_deref(), color.as_deref())
            }
            Request::PlaylistList => ok(&serde_json::json!({ "playlists": self.playlists_view() })),
            Request::PlaylistCreate { name, items } => {
                let items = parse_items(items)?;
                if items.iter().any(|item| self.library.item(*item).is_none()) {
                    return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
                }
                let id = self.create_playlist(name.clone(), &items);
                match self.library.playlist(id) {
                    Some(playlist) => ok(&self.playlist_view(playlist)),
                    None => Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST),
                }
            }
            Request::PlaylistRename { id, name } => {
                self.rename_playlist(parse_playlist(id)?, name.clone())
            }
            Request::PlaylistDelete { id } => self.delete_playlist(parse_playlist(id)?),
            Request::PlaylistAdd { id, items, at } => {
                self.add_to_playlist(parse_playlist(id)?, &parse_items(items)?, *at)
            }
            Request::PlaylistRemove { id, entries } => {
                self.remove_from_playlist(parse_playlist(id)?, &parse_entries(entries)?)
            }
            Request::PlaylistMove { id, entries, to } => {
                self.reorder_playlist(parse_playlist(id)?, &parse_entries(entries)?, *to)
            }
            Request::PlaylistSet { id, patch } => self.set_playlist(parse_playlist(id)?, patch),
            Request::PlaylistSlot { id, entry, ends } => {
                self.set_slot_end(parse_playlist(id)?, parse_entry(entry)?, *ends)
            }
            Request::PlaylistPlay {
                id,
                target,
                transition,
            } => self.play_playlist(parse_playlist(id)?, target, transition.as_ref()),
            Request::PlaylistStop { target } => self.stop_playlist(target),
            Request::PlaylistHotkey { id, combo } => {
                self.set_playlist_hotkey(parse_playlist(id)?, combo.as_deref())
            }
            Request::IconImport { path } => match self.import_icon(std::path::Path::new(path)) {
                Ok(icon) => ok(&serde_json::json!({ "icon": icon })),
                Err(message) => Response::err(ErrorCode::Invalid, message),
            },
            Request::IconList => ok(&serde_json::json!({ "icons": self.custom_icons() })),
            Request::IconRemove { icon } => self.remove_icon(icon),
            Request::Lock => {
                self.lock();
                ok(&serde_json::json!({ "locked": true }))
            }
            Request::Apply {
                item,
                target,
                transition,
            } => self.apply(item.as_deref(), target, transition.as_ref()),
            Request::Next { transition } => self.select(Selection::Next, transition.as_ref()),
            Request::Previous { transition } => {
                self.select(Selection::Previous, transition.as_ref())
            }
            Request::Random { transition } => self.select(Selection::Random, transition.as_ref()),
            Request::SetGeometry {
                item,
                mode,
                geometry,
            } => self.set_geometry(item, *mode, *geometry)?,
            Request::SetItem {
                item,
                volume,
                speed,
                muted,
                still_time,
            } => self.set_item(item, *volume, *speed, *muted, *still_time)?,
            Request::LockScreen { item: None, .. } => self.set_lock(None),
            Request::LockScreen {
                item: Some(id),
                time,
            } => self.set_lock(Some((parse_item(id)?, *time))),
            Request::Spaces => ok(&serde_json::json!({
                "separate_spaces": self.engine.separate_spaces(),
                "topology": self.engine.spaces(),
            })),
            Request::Windows => ok(&serde_json::json!({
                "windows": self.engine.windows(),
                "nodes": self.engine.node_summary(),
            })),
            Request::Desktop => ok(&self.engine.desktop_report()),
            Request::Rules => ok(&self.rules_report()),
            Request::SettingsGet => ok(&self.settings),
            Request::SettingsSet { patch } => self.update_settings(patch)?,
            Request::HotkeysGet => ok(&self.hotkeys_report()),
            Request::HotkeysSet { action, combo } => self.set_hotkey(*action, combo.clone()),
            Request::ItemHotkey { item, combo, scope } => {
                self.set_item_hotkey(parse_item(item)?, combo.as_deref(), *scope)
            }
            Request::LoginItemGet => ok(&serde_json::json!({
                "status": if crate::dev::isolated() {
                    LoginItemStatus::NotRegistered
                } else {
                    system::login_item_status()
                },
            })),
            Request::LoginItemSet { enabled } => self.set_login_item(*enabled),
            Request::Menu => ok(&self.menu.report()),
            Request::Optimize { id } => self.start_optimize(id)?,
            Request::OptimizeStatus { id } => self.optimize_status(id)?,
            Request::OptimizeCancel { id } => {
                self.optimize.cancel(parse_item(id)?);
                ok(&serde_json::json!({ "id": id, "state": "cancelled" }))
            }
            Request::DownloadStatus { id } => self.download_status(id),
            Request::DownloadCancel { id } => {
                match id.parse() {
                    Ok(id) => self.workshop_command(Command::CancelDownload { id }),
                    Err(_) => self.downloads.cancel(id),
                }
                ok(&serde_json::json!({ "id": id, "state": "cancelled" }))
            }
            Request::Downloads => {
                let mut jobs = self.downloads.reports();
                jobs.extend(self.workshop_reports());
                ok(&jobs)
            }
            Request::Properties { item } => self.properties(item),
            Request::SetProperty { item, name, value } => {
                self.set_property(item, name, value.as_ref())
            }
            Request::SetProperties { item, changes } => self.set_properties(item, changes),
            Request::WorkshopDownload { item } => self.workshop_remote_download(item),
            Request::WorkshopSignOut => {
                self.workshop_command(Command::SignOut);
                ok(&serde_json::json!({}))
            }
            Request::Quit => ok(&serde_json::json!({})),
            Request::LibraryAdd { .. }
            | Request::Tools
            | Request::ToolsInstall { .. }
            | Request::Probe { .. }
            | Request::Download { .. }
            | Request::WorkshopSearch { .. } => Response::err(
                ErrorCode::Internal,
                i18n::key("request is handled asynchronously"),
            ),
        });
    }
}

pub(super) fn ok<T: Serialize>(value: &T) -> Response {
    return match serde_json::to_value(value) {
        Ok(data) => Response::ok(data),
        Err(_) => Response::err(ErrorCode::Internal, SERIALIZATION_FAILED),
    };
}

fn parse_id(value: &str, message: &'static str) -> Result<Uuid, Response> {
    return value
        .parse::<Uuid>()
        .map_err(|_| Response::err(ErrorCode::Invalid, message));
}

pub(super) fn parse_item(value: &str) -> Result<ItemId, Response> {
    return parse_id(value, INVALID_ITEM_ID);
}

pub(super) fn parse_folder(value: &str) -> Result<FolderId, Response> {
    return parse_id(value, INVALID_FOLDER_ID);
}

pub(super) fn parse_playlist(value: &str) -> Result<PlaylistId, Response> {
    return parse_id(value, INVALID_PLAYLIST_ID);
}

pub(super) fn parse_entry(value: &str) -> Result<EntryId, Response> {
    return parse_id(value, INVALID_ENTRY_ID);
}

fn parse_items(values: &[String]) -> Result<Vec<ItemId>, Response> {
    return values.iter().map(|value| parse_item(value)).collect();
}

fn parse_entries(values: &[String]) -> Result<Vec<EntryId>, Response> {
    return values.iter().map(|value| parse_entry(value)).collect();
}
