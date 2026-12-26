use proto::{ApplyTarget, ErrorCode, HotkeyScope, Response};

use crate::i18n;
use crate::model::{Item, ItemId, LockAssignment};
use crate::platform::spaces;
use crate::platform::{cancel_timer, schedule_timer};
use crate::random;
use crate::rules;

use super::privacy;
use super::route::{ok, parse_item};
use super::{App, Event, NO_SUCH_ITEM};

impl App {
    pub fn desktops(&self) -> (Vec<String>, usize) {
        let topology = self.engine.spaces();
        let spaces: Vec<String> = spaces::plan(topology)
            .into_iter()
            .map(|spec| spec.key.space)
            .collect();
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
        if !self.settings.lock_linked {
            self.pin_lock();
        }
        self.apply_target(item, target);
        self.commit(transition);
        return ok(&serde_json::json!({ "applied": item.map(|id| id.to_string()) }));
    }

    pub fn place(&mut self, item: ItemId, spaces: &[String], parts: Parts) -> Response {
        if let Err(response) = self.playable(item) {
            return response;
        }
        let linked = self.settings.lock_linked;
        let both = parts == Parts::Both || (parts == Parts::Linked && linked);
        if !both {
            self.pin_lock();
        }
        if spaces.is_empty() {
            self.apply_target(Some(item), &ApplyTarget::Default);
            for assignment in self.library.placement.spaces.values_mut() {
                assignment.item = None;
            }
        }
        for space in spaces {
            let space = space.clone();
            self.apply_target(Some(item), &ApplyTarget::Space { space });
        }
        if both {
            self.library.placement.lock = if linked {
                None
            } else {
                self.library.lock_assignment(item, None)
            };
        }
        self.commit(None);
        return ok(&serde_json::json!({ "applied": item.to_string() }));
    }

    pub(super) fn shown_still(&self) -> Option<LockAssignment> {
        let space = self.current_space();
        let shown = self
            .library
            .resolve(space.as_deref(), self.reveals_desktop());
        let item = self.library.playable_item(shown)?;
        return self.library.lock_assignment(item, None);
    }

    pub(super) fn pin_lock(&mut self) {
        if self.library.placement.lock.is_none() {
            self.library.placement.lock = self.shown_still();
        }
    }

    pub(super) fn relink(&mut self) {
        if self.settings.lock_linked {
            self.library.placement.lock = None;
            self.library.placement.shortcut_lock_back = None;
        } else {
            self.pin_lock();
        }
        self.save_and_reapply();
    }

    pub(super) fn adopt_link(&mut self) {
        let stored = std::fs::read(self.paths.settings_file())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .unwrap_or_default();
        if stored.get("lock_linked").is_some() {
            return;
        }
        if stored["lock_follows_wallpaper"] == true {
            self.library.placement.lock = None;
            self.library.placement.shortcut_lock_back = None;
            for bound in self
                .library
                .items
                .iter_mut()
                .filter_map(|item| item.hotkey.as_mut())
            {
                bound.scope = HotkeyScope::Both;
            }
            self.persist_library();
        }
        self.settings.lock_linked = self.library.placement.lock.is_none();
        self.persist_settings();
    }

    pub(super) fn rotation_settings(&self) -> (bool, u32, bool) {
        return (
            self.settings.auto_rotate,
            self.settings.rotate_minutes,
            self.settings.shuffle,
        );
    }

    pub(super) fn restart_rotation(&mut self) {
        cancel_timer(self.rotate_timer.take());
        if self.settings.auto_rotate {
            let interval = f64::from(self.settings.rotate_minutes) * 60.0;
            self.rotate_timer = Some(schedule_timer(interval, true, || Event::RotateTick));
        }
    }

    pub(super) fn rotate_tick(&mut self) {
        let eligible = self.selectable_ids().len();
        if !rules::should_rotate(
            self.settings.auto_rotate,
            self.paused,
            &self.verdict,
            eligible,
        ) {
            return;
        }
        if privacy::holds_private(&self.library, self.unlocked, &self.settings.privacy) {
            return;
        }
        let selection = if self.settings.shuffle {
            Selection::Random
        } else {
            Selection::Next
        };
        let _ = self.select(selection, None);
    }

    pub fn set_lock(&mut self, lock: Option<(ItemId, Option<f32>)>) -> Response {
        let Some((item, time)) = lock else {
            self.library.placement.lock = None;
            self.save_and_reapply();
            return ok(&serde_json::json!({ "lock": null }));
        };
        let Some(assignment) = self.library.lock_assignment(item, time) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        };
        self.library.placement.lock = Some(assignment);
        self.save_and_reapply();
        return ok(&serde_json::json!({ "lock": item.to_string(), "time": assignment.time }));
    }

    pub fn use_frame(&mut self, item: ItemId, time: f32) -> Response {
        let follows = self.settings.lock_linked && self.library.placement.lock.is_none();
        if follows && self.shown_still().map(|still| still.item) == Some(item) {
            return self.set_item(&item.to_string(), None, None, None, Some(time));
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
                self.library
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
        let id = parse_item(item)?;
        let Some(entry) = self.library.item_mut(id) else {
            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
        };
        entry.mode = mode;
        entry.modes.insert(mode, geometry);
        self.save_and_reapply();
        return Ok(ok(&serde_json::json!({ "item": id.to_string() })));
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
        let ids = self.selectable_ids();
        if ids.is_empty() {
            return Response::err(ErrorCode::NotFound, i18n::key("library is empty"));
        }
        let current = self
            .current_item()
            .and_then(|id| ids.iter().position(|existing| *existing == id));
        let index = match selection {
            Selection::Next => current.map_or(0, |index| (index + 1) % ids.len()),
            Selection::Previous => {
                current.map_or(ids.len() - 1, |index| (index + ids.len() - 1) % ids.len())
            }
            Selection::Random => random_index(ids.len(), current),
        };
        if !self.settings.lock_linked {
            self.pin_lock();
        }
        self.library.placement.default.item = Some(ids[index]);
        self.library.remember(None, Some(ids[index]));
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
