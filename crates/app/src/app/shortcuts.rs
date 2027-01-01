use proto::{ApplyTarget, ErrorCode, HotkeyAction, HotkeyScope, KeyCombo, Response, ResponseBody};
use serde::Serialize;

use crate::hotkey;
use crate::i18n;
use crate::menu::MenuAction;
use crate::model::{Item, ItemHotkey, ItemId, LockAssignment};
use crate::platform::hotkeys::{Hotkeys, Owner, RegisterError};
use crate::playlist::PlaylistId;

use super::placement::Selection;
use super::playlists::NO_SUCH_PLAYLIST;
use super::route::ok;
use super::{App, NO_SUCH_ITEM};

const VOLUME_STEP: f32 = 0.1;

impl App {
    pub fn run_hotkey(&mut self, action: HotkeyAction) {
        match action {
            HotkeyAction::Next => {
                let _ = self.select(Selection::Next, None);
            }
            HotkeyAction::Previous => {
                let _ = self.select(Selection::Previous, None);
            }
            HotkeyAction::Random => {
                let _ = self.select(Selection::Random, None);
            }
            HotkeyAction::TogglePause => {
                let paused = self.paused;
                let _ = self.set_paused(!paused);
            }
            HotkeyAction::ToggleMute => {
                let muted = self.settings.muted;
                let _ = self.set_muted(!muted);
            }
            HotkeyAction::VolumeUp => self.nudge_volume(VOLUME_STEP),
            HotkeyAction::VolumeDown => self.nudge_volume(-VOLUME_STEP),
            HotkeyAction::Lock => self.lock(),
        }
    }

    fn nudge_volume(&mut self, delta: f32) {
        let Some(id) = self.showing_item() else {
            return;
        };
        let Some(entry) = self.library.item(id) else {
            return;
        };
        let base = if entry.muted { 0.0 } else { entry.volume };
        let volume = (base + delta).clamp(0.0, 1.0);
        let _ = self.set_item(
            &id.to_string(),
            Some(volume),
            None,
            Some(volume <= 0.0),
            None,
        );
    }

    pub(super) fn run_menu(&mut self, action: MenuAction) {
        match action {
            MenuAction::TogglePause => self.run_hotkey(HotkeyAction::TogglePause),
            MenuAction::Next => self.run_hotkey(HotkeyAction::Next),
            MenuAction::Previous => self.run_hotkey(HotkeyAction::Previous),
            MenuAction::Random => self.run_hotkey(HotkeyAction::Random),
            MenuAction::ToggleMute => self.run_hotkey(HotkeyAction::ToggleMute),
            MenuAction::ToggleLaunchAtLogin => {
                let enabled = !self.settings.launch_at_login;
                let _ = self.set_login_item(enabled);
            }
            MenuAction::OpenLibrary => crate::ui::reopen(),
            MenuAction::Settings => crate::ui::show_settings(),
            MenuAction::Workshop => crate::ui::workshop::open(),
            MenuAction::TogglePrivacy => crate::ui::toggle_privacy(),
            MenuAction::Quit => self.shutdown(),
        }
    }

    pub(super) fn set_paused(&mut self, paused: bool) -> Response {
        self.paused = paused;
        self.reapply();
        self.sync_playlists();
        return ok(&self.state());
    }

    pub(super) fn set_muted(&mut self, muted: bool) -> Response {
        self.settings.muted = muted;
        self.persist_settings();
        self.reapply();
        return ok(&self.state());
    }

    pub fn set_hotkey(&mut self, action: HotkeyAction, combo: Option<String>) -> Response {
        let Some(text) = combo else {
            return self.bind_hotkey(action, None);
        };
        return match hotkey::parse(&text) {
            Ok(combo) => self.bind_hotkey(action, Some(combo)),
            Err(error) => Response::err(ErrorCode::Invalid, error.to_string()),
        };
    }

    pub fn restore_hotkeys(&mut self) {
        let defaults = proto::Hotkeys::default();
        for action in HotkeyAction::ALL {
            let _ = self.apply_binding(action, None);
        }
        for action in HotkeyAction::ALL {
            let _ = self.apply_binding(action, defaults.get(action).cloned());
        }
        self.persist_settings();
    }

    pub fn record_hotkey(&mut self, recording: bool) {
        for action in HotkeyAction::ALL {
            if recording {
                self.hotkeys.unregister(action);
            } else if let Some(combo) = self.settings.hotkeys.get(action)
                && let Err(error) = self.hotkeys.register(action, combo)
            {
                self.hotkey_failures.insert(action, register_message(error));
            }
        }
        if recording {
            for owner in self.hotkeys.registered_owners() {
                self.hotkeys.unregister_owner(owner);
            }
        } else {
            self.register_bound_hotkeys();
        }
    }

    fn owner_combo(&self, owner: Owner) -> Option<KeyCombo> {
        return match owner {
            Owner::Item(item) => self
                .library
                .item(item)
                .and_then(|entry| entry.hotkey.as_ref())
                .map(|bound| bound.combo.clone()),
            Owner::Playlist(id) => self
                .library
                .playlist(id)
                .and_then(|playlist| playlist.hotkey.clone()),
        };
    }

    pub(super) fn register_bound_hotkeys(&mut self) {
        self.hotkey_owner_failures.clear();
        let owners: Vec<Owner> = self
            .library
            .items
            .iter()
            .map(|item| Owner::Item(item.id))
            .chain(
                self.library
                    .playlists
                    .iter()
                    .map(|playlist| Owner::Playlist(playlist.id)),
            )
            .collect();
        for owner in owners {
            self.register_owner_hotkey(owner);
        }
    }

    fn register_owner_hotkey(&mut self, owner: Owner) {
        if let Some(combo) = self.owner_combo(owner)
            && let Err(error) = self.hotkeys.register_owner(owner, &combo)
        {
            self.hotkey_owner_failures
                .insert(owner, register_message(error));
        }
    }

    pub fn item_hotkey_failure(&self, item: ItemId) -> Option<&str> {
        return self
            .hotkey_owner_failures
            .get(&Owner::Item(item))
            .map(String::as_str);
    }

    pub fn playlist_hotkey_failure(&self, id: PlaylistId) -> Option<&str> {
        return self
            .hotkey_owner_failures
            .get(&Owner::Playlist(id))
            .map(String::as_str);
    }

    fn shown_title(&self, item: &Item) -> String {
        if !self.unlocked && self.library.is_private(item) {
            return i18n::tr("Private wallpaper");
        }
        return item.title.clone();
    }

    fn combo_owner(&self, combo: &KeyCombo, except: Option<Owner>) -> Option<(Owner, String)> {
        let item = self
            .library
            .items
            .iter()
            .find(|entry| {
                Some(Owner::Item(entry.id)) != except
                    && entry
                        .hotkey
                        .as_ref()
                        .is_some_and(|bound| hotkey::same(&bound.combo, combo))
            })
            .map(|entry| (Owner::Item(entry.id), self.shown_title(entry)));
        return item.or_else(|| {
            return self
                .library
                .playlists
                .iter()
                .find(|playlist| {
                    Some(Owner::Playlist(playlist.id)) != except
                        && playlist
                            .hotkey
                            .as_ref()
                            .is_some_and(|bound| hotkey::same(bound, combo))
                })
                .map(|playlist| (Owner::Playlist(playlist.id), playlist.name.clone()));
        });
    }

    fn store_owner_hotkey(&mut self, owner: Owner, combo: Option<KeyCombo>, scope: HotkeyScope) {
        match owner {
            Owner::Item(item) => {
                if let Some(entry) = self.library.item_mut(item) {
                    entry.hotkey = combo.map(|combo| ItemHotkey { combo, scope });
                }
            }
            Owner::Playlist(id) => {
                if let Some(playlist) = self.library.playlist_mut(id) {
                    playlist.hotkey = combo;
                }
            }
        }
        self.persist_library();
    }

    fn clear_owner_hotkey(&mut self, owner: Owner) {
        self.hotkeys.unregister_owner(owner);
        self.hotkey_owner_failures.remove(&owner);
        self.store_owner_hotkey(owner, None, HotkeyScope::Desktop);
    }

    fn bind_owner(
        &mut self,
        owner: Owner,
        combo: Option<&str>,
        scope: HotkeyScope,
    ) -> Result<Option<(KeyCombo, Option<String>)>, Response> {
        let Some(text) = combo else {
            self.clear_owner_hotkey(owner);
            return Ok(None);
        };
        let combo = hotkey::parse(text)
            .map_err(|error| Response::err(ErrorCode::Invalid, error.to_string()))?;
        if let Err(error) = hotkey::validate_item(&combo, &self.settings.hotkeys) {
            return Err(Response::err(
                ErrorCode::Invalid,
                validation_message(&error, &combo),
            ));
        }
        let unchanged = self
            .owner_combo(owner)
            .is_some_and(|bound| hotkey::same(&bound, &combo));
        if unchanged && !self.hotkey_owner_failures.contains_key(&owner) {
            self.store_owner_hotkey(owner, Some(combo.clone()), scope);
            return Ok(Some((combo, None)));
        }
        let previous = self.combo_owner(&combo, Some(owner));
        if let Some((other, _)) = &previous {
            self.hotkeys.unregister_owner(*other);
        }
        if let Err(error) = self.hotkeys.register_owner(owner, &combo) {
            if let Some((other, _)) = &previous {
                self.register_owner_hotkey(*other);
            }
            return Err(Response::err(
                ErrorCode::Invalid,
                register_failure(error, &combo),
            ));
        }
        if let Some((other, _)) = &previous {
            self.clear_owner_hotkey(*other);
        }
        self.hotkey_owner_failures.remove(&owner);
        self.store_owner_hotkey(owner, Some(combo.clone()), scope);
        let moved = previous.map(|(_, title)| {
            return i18n::trf(
                "%@ was moved from “%@”.",
                &[
                    i18n::Arg::Text(hotkey::display(&combo)),
                    i18n::Arg::Text(title),
                ],
            );
        });
        return Ok(Some((combo, moved)));
    }

    pub fn set_item_hotkey(
        &mut self,
        item: ItemId,
        combo: Option<&str>,
        scope: HotkeyScope,
    ) -> Response {
        if self.library.item(item).is_none() {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        }
        return match self.bind_owner(Owner::Item(item), combo, scope) {
            Err(response) => response,
            Ok(None) => ok(&serde_json::json!({ "item": item.to_string(), "combo": null })),
            Ok(Some((combo, moved))) => ok(&serde_json::json!({
                "item": item.to_string(),
                "combo": hotkey::format(&combo),
                "display": hotkey::display(&combo),
                "scope": scope,
                "moved": moved,
            })),
        };
    }

    pub fn set_playlist_hotkey(&mut self, id: PlaylistId, combo: Option<&str>) -> Response {
        if self.library.playlist(id).is_none() {
            return Response::err(ErrorCode::NotFound, NO_SUCH_PLAYLIST);
        }
        return match self.bind_owner(Owner::Playlist(id), combo, HotkeyScope::Desktop) {
            Err(response) => response,
            Ok(None) => ok(&serde_json::json!({ "playlist": id.to_string(), "combo": null })),
            Ok(Some((combo, moved))) => ok(&serde_json::json!({
                "playlist": id.to_string(),
                "combo": hotkey::format(&combo),
                "display": hotkey::display(&combo),
                "moved": moved,
            })),
        };
    }

    pub(super) fn play_hotkey(&mut self, id: PlaylistId) {
        let space = self.current_space();
        let target = self.hotkey_target(space.as_deref());
        let response = self.play_playlist(id, &target, None);
        if matches!(response.body, ResponseBody::Err(_)) {
            objc2_app_kit::NSBeep();
        }
    }

    pub fn toggle_item(&mut self, item: ItemId) {
        let Some(entry) = self.library.item(item).filter(|entry| entry.playable) else {
            return;
        };
        if !self.unlocked && self.library.is_private(entry) {
            objc2_app_kit::NSBeep();
            return;
        }
        let scope = entry
            .hotkey
            .as_ref()
            .map_or(HotkeyScope::Desktop, |bound| bound.scope);
        let linked = self.library.placement.lock.is_none();
        let space = self.current_space();
        let everywhere = self.hotkey_target(space.as_deref()) == ApplyTarget::Default;
        let on_desktop = self.library.resolve(space.as_deref(), true) == Some(item);
        if linked && everywhere && scope == HotkeyScope::Desktop {
            self.pin_lock();
            self.library.placement.shortcut_unlinked = self.library.placement.lock.is_some();
        }
        let on_lock = match self.library.placement.lock {
            Some(lock) => lock.item == item,
            None => {
                scope == HotkeyScope::Both && self.followed().is_some_and(|lock| lock.item == item)
            }
        };
        let desktop_back = self.library.playable_item(
            space
                .as_ref()
                .and_then(|space| self.library.placement.shortcut_back.get(space).copied()),
        );
        let lock_back = self
            .library
            .placement
            .shortcut_lock_back
            .filter(|lock| self.library.item(lock.item).is_some());
        let plan = hotkey_toggle(scope, on_desktop, on_lock, desktop_back, lock_back);
        if plan.desktop == Some(DesktopMove::Show) || plan.lock == Some(LockMove::Show) {
            self.library.mark_used(item);
        }
        if let Some(step) = plan.desktop {
            self.move_desktop(item, space.as_deref(), step);
            if self.library.placement.shortcut_unlinked
                && scope == HotkeyScope::Desktop
                && step != DesktopMove::Show
                && self.library.placement.lock == self.followed()
            {
                self.link_lock();
            }
        }
        match plan.lock {
            Some(LockMove::Show) if linked && everywhere && scope == HotkeyScope::Both => {
                self.move_lock(item, LockMove::Restore(None));
            }
            Some(step) => self.move_lock(item, step),
            None => {}
        }
        self.commit(None);
    }

    fn move_desktop(&mut self, item: ItemId, space: Option<&str>, step: DesktopMove) {
        let target = self.hotkey_target(space);
        self.end_run(&target);
        match step {
            DesktopMove::Show => {
                if let Some(space) = space {
                    match self.library.resolve(Some(space), true) {
                        Some(current) => {
                            self.library
                                .placement
                                .shortcut_back
                                .insert(space.to_string(), current);
                        }
                        None => {
                            self.library.placement.shortcut_back.remove(space);
                        }
                    }
                }
                self.apply_target(Some(item), &target);
            }
            DesktopMove::Back(previous) => {
                if let Some(space) = space {
                    self.library.placement.shortcut_back.remove(space);
                }
                self.apply_target(Some(previous), &target);
            }
            DesktopMove::Default => {
                if let Some(space) = space {
                    self.library.placement.shortcut_back.remove(space);
                }
                if let ApplyTarget::Space { space } = &target
                    && let Some(assignment) = self.library.placement.spaces.get_mut(space)
                {
                    assignment.item = None;
                }
            }
        }
    }

    fn move_lock(&mut self, item: ItemId, step: LockMove) {
        let current = self.library.placement.lock;
        self.library.placement.shortcut_unlinked = false;
        match step {
            LockMove::Show => {
                if current.map(|lock| lock.item) == Some(item) {
                    return;
                }
                let assignment = self
                    .library
                    .lock_assignment(item, None)
                    .unwrap_or(LockAssignment { item, time: 0.0 });
                self.library.placement.shortcut_lock_back = current;
                self.library.placement.lock = Some(assignment);
            }
            LockMove::Restore(previous) => {
                self.library.placement.shortcut_lock_back = current;
                self.library.placement.lock = previous;
            }
        }
    }

    fn bind_hotkey(&mut self, action: HotkeyAction, combo: Option<KeyCombo>) -> Response {
        if let Err(response) = self.apply_binding(action, combo) {
            return response;
        }
        self.persist_settings();
        return ok(&self.hotkeys_report());
    }

    fn apply_binding(
        &mut self,
        action: HotkeyAction,
        combo: Option<KeyCombo>,
    ) -> Result<(), Response> {
        let Some(combo) = combo else {
            self.hotkeys.unregister(action);
            self.settings.hotkeys.set(action, None);
            self.hotkey_failures.remove(&action);
            return Ok(());
        };
        if let Err(error) = hotkey::validate(&combo, action, &self.settings.hotkeys) {
            return Err(Response::err(
                ErrorCode::Invalid,
                validation_message(&error, &combo),
            ));
        }
        if let Some((_, title)) = self.combo_owner(&combo, None) {
            let message = i18n::trf(
                "%@ is already used by %@. Press another combination.",
                &[
                    i18n::Arg::Text(hotkey::display(&combo)),
                    i18n::Arg::Text(title),
                ],
            );
            return Err(Response::err(ErrorCode::Invalid, message));
        }
        match self.hotkeys.register(action, &combo) {
            Ok(()) => {
                self.settings.hotkeys.set(action, Some(combo));
                self.hotkey_failures.remove(&action);
                return Ok(());
            }
            Err(error) => {
                return Err(Response::err(
                    ErrorCode::Invalid,
                    register_failure(error, &combo),
                ));
            }
        }
    }

    pub(super) fn hotkeys_report(&self) -> Vec<HotkeyEntry> {
        return HotkeyAction::ALL
            .into_iter()
            .map(|action| {
                let combo = self.settings.hotkeys.get(action);
                return HotkeyEntry {
                    action,
                    combo: combo.cloned(),
                    display: combo.map(hotkey::display),
                    registered: self.hotkeys.is_registered(action),
                    conflict: self.hotkey_failures.get(&action).cloned(),
                };
            })
            .collect();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesktopMove {
    Show,
    Back(ItemId),
    Default,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum LockMove {
    Show,
    Restore(Option<LockAssignment>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Toggle {
    desktop: Option<DesktopMove>,
    lock: Option<LockMove>,
}

fn hotkey_toggle(
    scope: HotkeyScope,
    on_desktop: bool,
    on_lock: bool,
    desktop_back: Option<ItemId>,
    lock_back: Option<LockAssignment>,
) -> Toggle {
    let desktop = || match (on_desktop, desktop_back) {
        (false, _) => DesktopMove::Show,
        (true, Some(previous)) => DesktopMove::Back(previous),
        (true, None) => DesktopMove::Default,
    };
    let restore = || LockMove::Restore(lock_back);
    return match scope {
        HotkeyScope::Desktop => Toggle {
            desktop: Some(desktop()),
            lock: None,
        },
        HotkeyScope::Lock => Toggle {
            desktop: None,
            lock: Some(if on_lock { restore() } else { LockMove::Show }),
        },
        HotkeyScope::Both => Toggle {
            desktop: Some(desktop()),
            lock: match (on_desktop, on_lock) {
                (false, _) => Some(LockMove::Show),
                (true, true) => Some(restore()),
                (true, false) => None,
            },
        },
    };
}

pub(super) fn register_all(
    hotkeys: &proto::Hotkeys,
) -> (Hotkeys, std::collections::BTreeMap<HotkeyAction, String>) {
    let mut registry = Hotkeys::install();
    let mut failures = std::collections::BTreeMap::new();
    for action in HotkeyAction::ALL {
        let Some(combo) = hotkeys.get(action) else {
            continue;
        };
        if let Err(error) = registry.register(action, combo) {
            failures.insert(action, register_message(error));
        }
    }
    return (registry, failures);
}

fn register_message(error: RegisterError) -> String {
    return match error {
        RegisterError::TakenByOtherApp => "taken by another app".to_string(),
        RegisterError::Failed(code) => format!("registration failed ({code})"),
    };
}

fn register_failure(error: RegisterError, combo: &KeyCombo) -> String {
    return match error {
        RegisterError::TakenByOtherApp => i18n::trf(
            "%@ is already used by another app. Press another combination.",
            &[i18n::Arg::Text(hotkey::display(combo))],
        ),
        failed @ RegisterError::Failed(_) => register_message(failed),
    };
}

fn validation_message(error: &hotkey::ValidationError, combo: &KeyCombo) -> String {
    return match error {
        hotkey::ValidationError::Reserved(owner) => i18n::trf(
            "%@ is already used by %@. Press another combination.",
            &[
                i18n::Arg::Text(hotkey::display(combo)),
                i18n::Arg::Text(i18n::tr(owner)),
            ],
        ),
        hotkey::ValidationError::Duplicate(other) => i18n::trf(
            "%@ is already used by %@. Press another combination.",
            &[
                i18n::Arg::Text(hotkey::display(combo)),
                i18n::Arg::Text(i18n::tr(hotkey::title(*other))),
            ],
        ),
        hotkey::ValidationError::MissingModifier => {
            i18n::tr("Needs at least one of ⌘ ⌃ ⌥, or an F-key")
        }
        hotkey::ValidationError::UnknownKey(_) => error.to_string(),
    };
}

#[derive(Serialize)]
pub(super) struct HotkeyEntry {
    action: HotkeyAction,
    combo: Option<KeyCombo>,
    display: Option<String>,
    registered: bool,
    conflict: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Library;
    use uuid::Uuid;

    #[test]
    fn desktop_shortcut_switches_to_the_wallpaper_and_back() {
        let previous = Uuid::new_v4();
        let first = hotkey_toggle(HotkeyScope::Desktop, false, false, Some(previous), None);
        assert_eq!(
            first,
            Toggle {
                desktop: Some(DesktopMove::Show),
                lock: None
            }
        );
        let second = hotkey_toggle(HotkeyScope::Desktop, true, false, Some(previous), None);
        assert_eq!(second.desktop, Some(DesktopMove::Back(previous)));
    }

    #[test]
    fn desktop_shortcut_without_a_back_slot_falls_back_to_the_default() {
        let nowhere = hotkey_toggle(HotkeyScope::Desktop, true, false, None, None);
        assert_eq!(nowhere.desktop, Some(DesktopMove::Default));
    }

    #[test]
    fn lock_screen_shortcut_restores_the_previous_lock_screen_with_its_time() {
        let previous = LockAssignment {
            item: Uuid::new_v4(),
            time: 3.0,
        };
        assert_eq!(
            hotkey_toggle(HotkeyScope::Lock, false, false, None, None).lock,
            Some(LockMove::Show)
        );
        assert_eq!(
            hotkey_toggle(HotkeyScope::Lock, false, true, None, Some(previous)).lock,
            Some(LockMove::Restore(Some(previous)))
        );
        assert_eq!(
            hotkey_toggle(HotkeyScope::Lock, false, true, None, None).lock,
            Some(LockMove::Restore(None))
        );
        assert_eq!(
            hotkey_toggle(HotkeyScope::Lock, true, true, None, None).desktop,
            None
        );
    }

    #[test]
    fn both_lets_the_desktop_decide_the_direction() {
        let toggle = hotkey_toggle(HotkeyScope::Both, false, true, None, None);
        assert_eq!(
            toggle,
            Toggle {
                desktop: Some(DesktopMove::Show),
                lock: Some(LockMove::Show)
            }
        );
        let back = hotkey_toggle(HotkeyScope::Both, true, true, None, None);
        assert_eq!(
            back,
            Toggle {
                desktop: Some(DesktopMove::Default),
                lock: Some(LockMove::Restore(None))
            }
        );
        let mixed = hotkey_toggle(HotkeyScope::Both, true, false, None, None);
        assert_eq!(
            mixed.lock, None,
            "a lock screen showing something else is left alone"
        );
    }

    #[test]
    fn back_slots_survive_a_restart_per_space() {
        let (before, shortcut) = (Uuid::new_v4(), Uuid::new_v4());
        let earlier_lock = LockAssignment {
            item: before,
            time: 2.0,
        };
        let mut library = Library::default();
        library.placement.default.item = Some(shortcut);
        library.placement.lock = Some(LockAssignment {
            item: shortcut,
            time: 4.5,
        });
        library
            .placement
            .shortcut_back
            .insert("space-a".into(), before);
        library.placement.shortcut_lock_back = Some(earlier_lock);
        let saved = serde_json::to_string(&library).expect("save");
        let restarted: Library = serde_json::from_str(&saved).expect("load");
        assert_eq!(
            restarted.placement.shortcut_back.get("space-a"),
            Some(&before)
        );
        assert!(!restarted.placement.shortcut_back.contains_key("space-b"));
        let toggle = hotkey_toggle(
            HotkeyScope::Both,
            true,
            true,
            restarted.placement.shortcut_back.get("space-a").copied(),
            restarted.placement.shortcut_lock_back,
        );
        assert_eq!(toggle.desktop, Some(DesktopMove::Back(before)));
        assert_eq!(toggle.lock, Some(LockMove::Restore(Some(earlier_lock))));
    }
}
