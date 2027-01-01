use proto::{ApplyTarget, ErrorCode, HotkeyScope, Response};

use crate::i18n;
use crate::model::{Item, ItemId, LockAssignment};
use crate::platform::spaces;
use crate::playlist::Step;
use crate::random;

use super::route::{ok, parse_item};
use super::{App, NO_SUCH_ITEM};

impl App {
    pub fn desktops(&self) -> (Vec<String>, usize) {
        let topology = self.engine.spaces();
        let spaces = spaces::names(topology);
        let current = spaces
            .iter()
            .position(|space| *space == topology.current)
            .unwrap_or(0);
        return (spaces, current);
    }

    pub(super) fn current_item(&self) -> Option<ItemId> {
        return self.library.resolve(None, self.unlocked);
    }

    fn playable(&self, id: ItemId) -> Result<&Item, Response> {
        let Some(entry) = self.library.item(id) else {
            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
        };
        if !entry.playable {
            let reason = entry
                .optimize_reason
                .clone()
                .unwrap_or_else(|| i18n::key("media is not playable until optimized").to_string());
            return Err(Response::err(ErrorCode::Media, reason));
        }
        return Ok(entry);
    }

    pub(super) fn apply(
        &mut self,
        item: Option<&str>,
        target: &ApplyTarget,
        transition: Option<&proto::Transition>,
    ) -> Response {
        let item = match item.map(parse_item).transpose() {
            Ok(item) => item,
            Err(response) => return response,
        };
        if let Some(Err(response)) = item.map(|id| self.playable(id)) {
            return response;
        }
        self.end_run(target);
        self.apply_target(item, target);
        if let Some(id) = item {
            self.library.mark_used(id);
        }
        self.commit(transition);
        return ok(&serde_json::json!({ "applied": item.map(|id| id.to_string()) }));
    }

    pub fn place(&mut self, item: ItemId, spaces: &[String], parts: Parts) -> Response {
        if let Err(response) = self.playable(item) {
            return response;
        }
        if spaces.is_empty() {
            match parts {
                Parts::Linked => {}
                Parts::Both => self.link_lock(),
                Parts::Desktop => self.pin_lock(),
            }
            self.library.placement.run = None;
            self.library.placement.runs.clear();
            self.apply_target(Some(item), &ApplyTarget::Default);
            for assignment in self.library.placement.spaces.values_mut() {
                assignment.item = None;
            }
        }
        for space in spaces {
            let target = ApplyTarget::Space {
                space: space.clone(),
            };
            self.end_run(&target);
            self.apply_target(Some(item), &target);
        }
        self.library.mark_used(item);
        self.commit(None);
        return ok(&serde_json::json!({ "applied": item.to_string() }));
    }

    pub(super) fn followed(&self) -> Option<LockAssignment> {
        let (spaces, _) = self.desktops();
        return self.library.followed(&spaces, self.reveals_desktop());
    }

    pub(super) fn pin_lock(&mut self) {
        if self.library.placement.lock.is_none() {
            self.library.placement.lock = self.followed();
        }
    }

    pub(super) fn link_lock(&mut self) {
        self.library.placement.lock = None;
        self.library.placement.shortcut_lock_back = None;
        self.library.placement.shortcut_unlinked = false;
    }

    pub fn toggle_link(&mut self) -> Response {
        if self.library.placement.lock.is_some() {
            return self.set_lock(None);
        }
        self.pin_lock();
        self.save_and_reapply();
        let lock = self.library.placement.lock;
        return ok(&serde_json::json!({ "lock": lock.map(|lock| lock.item.to_string()) }));
    }

    pub(super) fn adopt_follow(&mut self) {
        let stored = std::fs::read(self.paths.settings_file())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .unwrap_or_default();
        if stored["lock_follows_wallpaper"] != true {
            return;
        }
        self.link_lock();
        for bound in self
            .library
            .items
            .iter_mut()
            .filter_map(|item| item.hotkey.as_mut())
        {
            bound.scope = HotkeyScope::Both;
        }
        self.persist_library();
        self.persist_settings();
    }

    pub fn set_lock(&mut self, lock: Option<(ItemId, Option<f32>)>) -> Response {
        let Some((item, time)) = lock else {
            self.link_lock();
            self.save_and_reapply();
            return ok(&serde_json::json!({ "lock": null }));
        };
        let Some(assignment) = self.library.lock_assignment(item, time) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        };
        self.library.placement.lock = Some(assignment);
        self.library.placement.shortcut_unlinked = false;
        self.library.mark_used(item);
        self.save_and_reapply();
        return ok(&serde_json::json!({ "lock": item.to_string(), "time": assignment.time }));
    }

    pub fn use_frame(&mut self, item: ItemId, time: f32) -> Response {
        let linked = self.library.placement.lock.is_none();
        if linked && self.followed().map(|lock| lock.item) == Some(item) {
            return self
                .set_item(&item.to_string(), None, None, None, Some(time))
                .unwrap_or_else(|error| error);
        }
        return self.set_lock(Some((item, Some(time))));
    }

    pub fn showing_item(&self) -> Option<ItemId> {
        let (spaces, current) = self.desktops();
        let space = spaces.into_iter().nth(current)?;
        return self.library.resolve(Some(&space), self.unlocked);
    }

    pub(super) fn current_space(&self) -> Option<String> {
        let (spaces, current) = self.desktops();
        return spaces.into_iter().nth(current);
    }

    pub(super) fn hotkey_target(&self, space: Option<&str>) -> ApplyTarget {
        return space
            .filter(|space| {
                self.library.placement.runs.contains_key(*space)
                    || self
                        .library
                        .placement
                        .spaces
                        .get(*space)
                        .is_some_and(|assignment| assignment.item.is_some())
            })
            .map_or(ApplyTarget::Default, |space| ApplyTarget::Space {
                space: space.to_string(),
            });
    }

    pub(super) fn set_geometry(
        &mut self,
        item: &str,
        mode: proto::FillMode,
        geometry: proto::Geometry,
    ) -> Result<Response, Response> {
        let id = self.edit_geometry(item, mode, geometry)?;
        self.save_and_reapply();
        return Ok(ok(&serde_json::json!({ "item": id.to_string() })));
    }

    pub(super) fn edit_geometry(
        &mut self,
        item: &str,
        mode: proto::FillMode,
        geometry: proto::Geometry,
    ) -> Result<ItemId, Response> {
        let id = parse_item(item)?;
        let Some(entry) = self.library.item_mut(id) else {
            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
        };
        entry.mode = mode;
        entry.modes.insert(mode, geometry);
        return Ok(id);
    }

    pub(super) fn apply_target(&mut self, item: Option<ItemId>, target: &ApplyTarget) {
        match target {
            ApplyTarget::Default => {
                self.library.placement.default.item = item;
                self.library.remember(None, item);
            }
            ApplyTarget::Space { space } => {
                let assignment = self
                    .library
                    .placement
                    .spaces
                    .entry(space.clone())
                    .or_default();
                assignment.item = item;
                self.library.remember(Some(space), item);
            }
        }
    }

    pub(super) fn selectable_ids(&self) -> Vec<ItemId> {
        return self
            .library
            .items
            .iter()
            .filter(|item| item.playable && (self.unlocked || !self.library.is_private(item)))
            .map(|item| item.id)
            .collect();
    }

    pub(super) fn select(
        &mut self,
        selection: Selection,
        transition: Option<&proto::Transition>,
    ) -> Response {
        let step = match selection {
            Selection::Next => Step::Next,
            Selection::Previous => Step::Previous,
            Selection::Random => Step::Random,
        };
        if let Some(response) = self.step_playlist(step, transition) {
            return response;
        }
        let ids = self.selectable_ids();
        if ids.is_empty() {
            return Response::err(ErrorCode::NotFound, i18n::key("library is empty"));
        }
        let space = self.current_space();
        let target = self.hotkey_target(space.as_deref());
        let shown = match &target {
            ApplyTarget::Default => self.current_item(),
            ApplyTarget::Space { space } => self.library.resolve(Some(space), self.unlocked),
        };
        let current = shown.and_then(|id| ids.iter().position(|existing| *existing == id));
        let index = match selection {
            Selection::Next => current.map_or(0, |index| (index + 1) % ids.len()),
            Selection::Previous => {
                current.map_or(ids.len() - 1, |index| (index + ids.len() - 1) % ids.len())
            }
            Selection::Random => random_index(ids.len(), current),
        };
        self.apply_target(Some(ids[index]), &target);
        self.library.mark_used(ids[index]);
        self.commit(transition);
        return ok(&serde_json::json!({ "item": ids[index].to_string() }));
    }
}

#[derive(Clone, Copy)]
pub(super) enum Selection {
    Next,
    Previous,
    Random,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parts {
    Linked,
    Both,
    Desktop,
}

#[allow(clippy::cast_possible_truncation)]
fn random_index(len: usize, current: Option<usize>) -> usize {
    return match current {
        Some(current) if len > 1 => (current + 1 + random::below(len - 1)) % len,
        _ => random::below(len),
    };
}
