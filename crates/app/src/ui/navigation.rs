//! Actions shared by the library, the full-size preview, and the desktop overview.
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSMenu, NSMenuItem, NSView};
use proto::Request;

use super::sidebar::Place;
use super::state::{Page, Scope, folder_position};
use super::view::Target;
use super::{Ui, submit, widgets};
use crate::model::ItemId;

impl Ui {
    pub(super) fn go(&mut self, mtm: MainThreadMarker, place: Place) {
        if self.recovery_required {
            return;
        }
        if place == Place::Page(Page::Workshop) && super::staging_denied() {
            return;
        }
        let page = match place {
            Place::Page(Page::Library) => {
                self.filter.folder = None;
                self.filter.playlist = None;
                Page::Library
            }
            Place::Page(Page::Desks) => Page::Desks,
            Place::Page(Page::Workshop) => Page::Workshop,
            Place::Playlist(id) => {
                if self.library.playlist(id).is_none() {
                    return;
                }
                self.filter.folder = None;
                self.filter.playlist = Some(id);
                Page::Library
            }
            Place::Folder(id) => {
                let Some(index) = folder_position(&self.library.folder_ids, id) else { return };
                if self.library.sealed(index) {
                    if super::staging_denied() {
                        return;
                    }
                    submit(|app| {
                        app.request_unlock();
                        None
                    });
                    self.sidebar.sync(&self.library, &self.filter, self.pages.page);
                    return;
                }
                self.filter.folder = Some(index);
                self.filter.playlist = None;
                Page::Library
            }
            _ => return,
        };
        if page == Page::Workshop {
            self.mount_workshop(mtm);
        }
        self.pages.show(page);
        self.sync_workshop_activity();
        if self.seen
            && page == Page::Workshop
            && let Some(workshop) = &mut self.workshop
        {
            workshop.sync_folders(&self.library);
            workshop.sync(&self.library.steam);
            workshop.open();
        }
        self.refresh(mtm);
        self.focus_page();
    }

    fn mount_workshop(&mut self, mtm: MainThreadMarker) {
        if self.workshop.is_none() {
            let mut workshop = super::workshop::Workshop::new(mtm, &self.actions);
            workshop.sync_maturity(
                self.values.get("workshop_show_mature_results").and_then(serde_json::Value::as_bool).unwrap_or(false),
            );
            self.pages.workshop.addSubview(&workshop.view);
            widgets::pin(&workshop.view, &self.pages.workshop, 0.0);
            self.workshop = Some(workshop);
        }
    }

    pub(super) fn restore_workshop(&mut self, mtm: MainThreadMarker, snapshot: super::workshop::BrowseSnapshot) {
        self.mount_workshop(mtm);
        if let Some(workshop) = &mut self.workshop {
            workshop.sync_folders(&self.library);
            workshop.restore(snapshot);
        }
    }

    pub(super) fn focus_page(&self) {
        let view: &NSView = match self.pages.page {
            Page::Library => &self.wall,
            Page::Desks => &self.pages.desks,
            Page::Stage => &self.pages.stage.view,
            Page::Workshop => {
                let Some(workshop) = &self.workshop else { return };
                &workshop.search
            }
        };
        self.window.makeFirstResponder(Some(view));
    }

    pub(super) fn stage(&mut self, mtm: MainThreadMarker, index: usize) {
        if self.visible_selection(Some(index)).is_none() {
            return;
        }
        self.selected = Some(index);
        self.pages.show(Page::Stage);
        self.refresh(mtm);
        self.focus_page();
    }

    pub(super) fn stage_step(&mut self, mtm: MainThreadMarker, delta: isize) {
        let visible = self.filter.visible(&self.library);
        let Some(at) = self.selected.and_then(|selected| visible.iter().position(|i| *i == selected)) else { return };
        let next = if delta < 0 { if at == 0 { visible.len() - 1 } else { at - 1 } } else { (at + 1) % visible.len() };
        self.stage(mtm, visible[next]);
    }

    pub(super) fn leave_stage(&mut self, mtm: MainThreadMarker) {
        self.pages.show(Page::Library);
        self.refresh(mtm);
        self.focus_page();
        if let Some(index) = self.selected {
            self.wall.reveal(index);
        }
    }

    pub(super) fn file_away(&self, item: ItemId, place: Place) {
        if self.library.position(item).is_none() {
            return;
        }
        if let Place::Playlist(id) = place {
            super::playlists::drop_item(self, id, item);
            return;
        }
        let folder = match place {
            Place::Page(Page::Library) => None,
            Place::Folder(id) => {
                let Some(index) = folder_position(&self.library.folder_ids, id) else { return };
                if self.library.sealed(index) {
                    return;
                }
                let private_reference = self.library.locks.get(index).is_some_and(|lock| lock.locked)
                    && self
                        .library
                        .position(item)
                        .and_then(|index| self.library.items.get(index))
                        .is_some_and(|item| item.reference);
                if private_reference {
                    // The drag callback already borrows Ui. Present the explicit
                    // copy confirmation after it returns, never within that borrow.
                    dispatch2::DispatchQueue::main().exec_async(move || {
                        if let Some(mtm) = MainThreadMarker::new() {
                            super::storage_ui::managed_copy(mtm, item, true);
                        }
                    });
                    return;
                }
                Some(id.to_string())
            }
            _ => return,
        };
        submit(move |app| Some(app.dispatch(&Request::LibraryMove { ids: vec![item.to_string()], folder })));
    }

    pub(super) fn lifted(&mut self, on: bool) {
        if self.recovery_required {
            return;
        }
        self.artwork_lifted = on;
        self.pages.shelf.show(on, &self.library, &self.look.colors, &self.actions);
        self.pages.player.view.setHidden(on || self.pages.page == Page::Stage);
        if !on {
            self.pages.shelf.release_artwork();
        }
        self.update_artwork_demand();
    }

    pub(super) fn find_item(&mut self, mtm: MainThreadMarker, index: usize) {
        if self.library.items.get(index).is_none() {
            return;
        }
        self.filter.folder = None;
        self.filter.playlist = None;
        self.filter.kind = None;
        self.filter.query.clear();
        self.toolbar.search.setStringValue(&widgets::raw(""));
        self.pages.show(Page::Library);
        self.selected = Some(index);
        self.refresh(mtm);
        self.focus_page();
        self.wall.reveal(index);
    }

    pub(super) fn choose_desk(&mut self, mtm: MainThreadMarker, target: Target) {
        if let Target::Desktop(space) = target {
            self.filter.scope = Scope::Space(space);
        }
        if let Some(index) = self.library.shown(target) {
            self.find_item(mtm, index);
        } else {
            self.go(mtm, Place::Page(Page::Library));
        }
    }

    pub(super) fn put(&self, item: ItemId, target: super::desks::DeskIntent) {
        self.change_desk(Some(item), target);
    }

    pub(super) fn change_desk(&self, item: Option<ItemId>, target: super::desks::DeskIntent) {
        if super::staging_denied() {
            return;
        }
        if item.is_some_and(|id| self.library.position(id).is_none()) {
            return;
        }
        if target == super::desks::DeskIntent::LockPreview {
            if item.is_none() {
                request_follow_desktop();
                return;
            }
            let expected = item
                .and_then(|id| self.library.position(id))
                .map(|index| (self.library.items[index].path.clone(), self.library.items[index].modified));
            if item.is_some() && expected.is_none() {
                return;
            }
            submit(move |app| {
                let (path, modified) =
                    expected.as_ref().map_or((None, None), |(path, modified)| (path.to_str(), *modified));
                Some(app.set_local_lock_preview_checked(item, None, path, modified))
            });
            return;
        }
        let super::desks::DeskIntent::Desktop(ticket) = target else {
            return;
        };
        if ticket.resolve(&self.library.spaces).is_none() {
            super::report(&desktop_changed());
            return;
        }
        submit(move |app| {
            let Some((target, everywhere)) = app.validate_scope_ticket(&ticket) else {
                return Some(desktop_changed());
            };
            Some(app.apply(item.map(|id| id.to_string()).as_deref(), &target, everywhere, None))
        });
    }

    pub(super) fn lock_follow_displayed(displayed_follows: bool) {
        if super::staging_denied() {
            return;
        }
        let actual_custom = crate::app::with(|app| app.lock_image_revision().0.is_some());
        if !actual_custom.is_some_and(|custom| follow_intent_matches(displayed_follows, custom)) {
            super::report(&proto::Response::err(
                proto::ErrorCode::Invalid,
                "Lock screen selection changed; try again.",
            ));
            return;
        }
        Self::lock_follow();
    }

    pub(super) fn lock_follow() {
        if super::staging_denied() {
            return;
        }
        let Some(expected) = crate::app::with(|app| app.lock_image_revision()) else { return };
        if expected.0.is_some() {
            dispatch2::DispatchQueue::main().exec_async(move || super::dialogs::confirm_lock_follow(expected));
        } else {
            // The Settings window may remain visible while Library art and
            // mtime are deliberately released. Capture the authorized live desktop source.
            let source = crate::app::with(|app| {
                if !app.primary_scope_available() {
                    return None;
                }
                let id = app.primary_visible_item()?;
                let item = crate::app::visible_items(app.library(), app.is_unlocked())
                    .into_iter()
                    .find(|item| item.id == id && item.is_playable())?;
                if !app.source_path_available(id) {
                    return None;
                }
                Some((id, item.path.clone(), std::fs::metadata(&item.path).and_then(|meta| meta.modified()).ok()))
            })
            .flatten();
            let Some((id, path, modified)) = source else {
                let message = if crate::app::with(|app| app.primary_scope_available()) == Some(true) {
                    "Choose a wallpaper first."
                } else {
                    "Current desktop unavailable"
                };
                dispatch2::DispatchQueue::main().exec_async(move || super::dialogs::updater_notice(message));
                return;
            };
            submit(move |app| {
                let shown = app.primary_visible_item();
                if !app.primary_scope_available() || app.lock_image_revision() != expected || shown != Some(id) {
                    return Some(proto::Response::err(
                        proto::ErrorCode::Invalid,
                        "Lock screen selection changed; try again.",
                    ));
                }
                Some(app.set_local_lock_preview_checked(Some(id), None, Some(&path), modified))
            });
        }
    }

    pub(super) fn desk_menu(&mut self, mtm: MainThreadMarker, target: super::desks::DeskIntent) -> Retained<NSMenu> {
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let mut choices = Vec::new();
        for item in &self.library.items {
            let Ok(tag) = isize::try_from(choices.len()) else { break };
            let entry = widgets::menu_item(mtm, "", objc2::sel!(assignDesk:), Some(&self.actions), tag, None);
            entry.setTitle(&widgets::raw(&item.title));
            entry.setEnabled(item.playable);
            choices.push(item.id);
            menu.addItem(&entry);
        }
        if choices.is_empty() {
            let entry = NSMenuItem::new(mtm);
            entry.setTitle(&widgets::ns("No wallpapers"));
            entry.setEnabled(false);
            menu.addItem(&entry);
        }
        self.desk_choices = Some((target, choices));
        menu
    }
}

pub(super) fn desktop_changed() -> proto::Response {
    proto::Response::err(proto::ErrorCode::Invalid, "Desktop selection changed; choose again.")
}

fn request_follow_desktop() {
    if let Some(expected) = crate::app::with(|app| app.lock_image_revision())
        && expected.0.is_some()
    {
        dispatch2::DispatchQueue::main().exec_async(move || super::dialogs::confirm_lock_follow(expected));
    }
}

fn follow_intent_matches(displayed_follows: bool, actual_custom: bool) -> bool {
    displayed_follows != actual_custom
}

#[cfg(test)]
mod lock_follow_tests {
    use super::*;
    #[test]
    fn displayed_follow_state_never_performs_the_opposite_after_state_change() {
        assert!(follow_intent_matches(true, false));
        assert!(follow_intent_matches(false, true));
        assert!(!follow_intent_matches(true, true));
        assert!(!follow_intent_matches(false, false));
    }
}
