use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBeep, NSButton, NSControl, NSControlStateValueOn, NSEventType, NSMenu, NSMenuItem,
    NSMenuItemValidation, NSPopUpButton, NSSearchField, NSSegmentedControl, NSSlider, NSSwitch, NSWindow,
    NSWindowDelegate,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol};
use proto::{ApplyTarget, Geometry, HotkeyAction, Request};
use serde_json::json;

use crate::app::{self, Event, post};
use crate::model::ItemId;
use crate::ui::inspector::input::same_inspector_target;
use crate::ui::settings::{self, Change, Input};
use crate::ui::state::{
    FolderChoice, FolderDestination, KINDS, Scope, Sort, TAG_DELETE_FOLDER, TAG_ICON_FOLDER, TAG_LOCK_FOLDER,
    TAG_NEW_FOLDER, TAG_RENAME_FOLDER, TAG_RESET, TAG_UNLOCK_FOLDER, folder_position, privacy_title,
};
use crate::ui::widgets::{self, NumberField, ns};
use crate::ui::{
    UI, Ui, busy, commit, dialogs, inspector, later, patch, report, reveal, send, submit, sync_inspector, toolbar,
    update, view,
};

const MODE_NAMES: [&str; 3] = ["system", "light", "dark"];
pub const PRIVACY_KEY: &str = "x";

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    pub struct Actions;

    unsafe impl NSObjectProtocol for Actions {}

    impl Actions {
        #[unsafe(method(scope:))]
        fn scope(&self, sender: &NSMenuItem) {
            commit(|ui| {
                if let Some(scope) = toolbar::scope_choice(sender, &ui.library) {
                    ui.filter.scope = scope;
                } else {
                    report(&super::navigation::desktop_changed());
                }
            });
        }

        #[unsafe(method(folder:))]
        fn folder(&self, sender: &NSMenuItem) {
            if sender.tag() == TAG_NEW_FOLDER {
                dialogs::new_folder(self.mtm(), None);
            }
        }

        #[unsafe(method(folderLock:))]
        fn folder_lock(&self, sender: &NSMenuItem) {
            let tag = sender.tag();
            if matches!(tag, TAG_LOCK_FOLDER | TAG_UNLOCK_FOLDER | super::state::TAG_HIDE_FOLDER) && super::staging_denied() { return; }
            let Some((id, lock)) = UI.with_borrow(|ui| {
                let ui = ui.as_ref()?;
                let index = ui.filter.folder?;
                return Some((*ui.library.folder_ids.get(index)?, *ui.library.locks.get(index)?));
            }) else {
                return;
            };
            let (locked, hidden) = match tag {
                TAG_RENAME_FOLDER => return dialogs::rename_folder(self.mtm(), id),
                TAG_DELETE_FOLDER => return dialogs::delete_folder(self.mtm(), id),
                TAG_ICON_FOLDER => return dialogs::icon_picker(self.mtm(), id),
                TAG_LOCK_FOLDER => (Some(true), None),
                TAG_UNLOCK_FOLDER => (Some(false), None),
                _ => (None, Some(!lock.hidden)),
            };
            submit(move |app| Some(app.set_folder_lock(id, locked, hidden)));
        }

        #[unsafe(method(togglePrivacy:))]
        fn toggle_privacy(&self, _sender: Option<&AnyObject>) {
    if super::staging_denied() { return; }
            submit(|app| {
                if app.is_unlocked() {
                    app.lock();
                } else {
                    app.request_unlock();
                }
                return None;
            });
        }

        #[unsafe(method(sort:))]
        fn sort(&self, sender: &NSMenuItem) {
            let sort = Sort::ALL.get(tag_index(sender)).map_or(Sort::NameAscending, |(sort, _)| *sort);
            commit(|ui| ui.filter.sort = sort);
        }

        #[unsafe(method(tableHeader:))]
        fn table_header(&self, sender: &NSButton) {
            let command = UI.with(|slot| {
                let slot = slot.try_borrow().ok()?;
                let ui = slot.as_ref()?;
                if !ui.seen || ui.pages.page != super::state::Page::Library { return None }
                let column = ui.wall.header_column(sender)?;
                match column {
                    1 | 2 => Some(HeaderAction::Menu(table_filter_menu(self.mtm(), ui, column))),
                    _ if ui.filter.playlist.is_some() => None,
                    0 => Some(HeaderAction::Sort(if ui.filter.sort == Sort::NameAscending { Sort::NameDescending } else { Sort::NameAscending })),
                    3 => Some(HeaderAction::Sort(if ui.filter.sort == Sort::Largest { Sort::Smallest } else { Sort::Largest })),
                    4 => Some(HeaderAction::Sort(if ui.filter.sort == Sort::Newest { Sort::Oldest } else { Sort::Newest })),
                    _ => None,
                }
            });
            match command {
                Some(HeaderAction::Sort(sort)) => commit(|ui| ui.filter.sort = sort),
                Some(HeaderAction::Menu(menu)) => toolbar::drop_down(sender, &menu),
                None => {}
            }
        }

        #[unsafe(method(tableFolder:))]
        fn table_folder(&self, sender: &NSMenuItem) {
            let choice = widgets::menu_id(sender);
            commit(|ui| {
                if ui.pages.page != super::state::Page::Library || ui.filter.playlist.is_some() { return }
                if sender.tag() == 0 && choice.is_none() {
                    ui.filter.folder = None;
                } else if let Some(index) = choice.and_then(|id| folder_position(&ui.library.folder_ids, id))
                    && !ui.library.sealed(index)
                {
                    ui.filter.folder = Some(index);
                }
            });
        }

        #[unsafe(method(kind:))]
        fn kind(&self, sender: &NSMenuItem) {
            let kind = KINDS.get(tag_index(sender)).and_then(|(kind, _)| *kind);
            commit(|ui| ui.filter.kind = kind);
        }

        #[unsafe(method(search:))]
        fn search(&self, sender: &NSSearchField) {
            let query = sender.stringValue().to_string();
            commit(|ui| ui.filter.query = query);
        }

        #[unsafe(method(layout:))]
        fn layout(&self, _sender: Option<&AnyObject>) {
            let list = UI.with_borrow(|ui| ui.as_ref().is_some_and(|ui| ui.toolbar.layout.selectedIndex() == 1));
            patch(json!({ "appearance": { "list": list } }));
        }

        #[unsafe(method(showGrid:))]
        fn show_grid(&self, _sender: Option<&AnyObject>) {
            patch(json!({ "appearance": { "list": false } }));
        }

        #[unsafe(method(showList:))]
        fn show_list(&self, _sender: Option<&AnyObject>) {
            patch(json!({ "appearance": { "list": true } }));
        }

        #[unsafe(method(find:))]
        fn find(&self, _sender: Option<&AnyObject>) {
            update(|ui, mtm| {
                if ui.pages.page == super::state::Page::Workshop {
                    ui.focus_page();
                } else {
                    if ui.pages.page != super::state::Page::Library {
                        ui.go(mtm, super::sidebar::Place::Page(super::state::Page::Library));
                    }
                    ui.window.makeFirstResponder(Some(&ui.toolbar.search));
                }
            });
        }

        #[unsafe(method(deselect:))]
        fn deselect(&self, _sender: Option<&AnyObject>) {
            update(|ui, mtm| {
                if ui.pages.page == super::state::Page::Stage { ui.leave_stage(mtm); } else { ui.select(None); }
            });
        }
    }

    impl Actions {
        #[unsafe(method(kindChip:))]
        fn kind_chip(&self, sender: &NSSegmentedControl) {
            let at = sender.selectedSegment();
            commit(|ui| ui.filter.kind = ui.wall.kind_at(at));
        }

        #[unsafe(method(command:))]
        fn player_command(&self, sender: &NSButton) {
    if super::staging_denied() { return; }
            if let Some(action) = usize::try_from(sender.tag()).ok().and_then(|i| HotkeyAction::ALL.get(i)).copied() {
                post(Event::Hotkey(action));
            }
        }

        #[unsafe(method(lockFollow:))]
        fn lock_follow(&self, _sender: Option<&AnyObject>) {
            update(|ui, _| Ui::lock_follow_displayed(!ui.library.lock_explicit));
        }

        #[unsafe(method(lockFollowSetting:))]
        fn lock_follow_setting(&self, sender: &NSButton) {
            update(|ui, _| {
                let expected = match sender.tag() { 1 => true, 0 => false, _ => return };
                if app::with(|app| app.lock_image_revision().0.is_none()) != Some(expected) {
                    ui.sync_settings();
                    report(&proto::Response::err(proto::ErrorCode::Invalid, "Lock screen selection changed; try again."));
                    return;
                }
                Ui::lock_follow();
            });
        }

        #[unsafe(method(retrySave:))]
        fn retry_save(&self, _sender: Option<&AnyObject>) {
            submit(|app| Some(app.dispatch(&Request::PersistenceRetry)));
        }

        #[unsafe(method(leaveStage:))]
        fn leave_stage(&self, _sender: Option<&AnyObject>) {
            later(Ui::leave_stage);
        }

        #[unsafe(method(previewWallpaper:))]
        fn preview_wallpaper(&self, _sender: Option<&AnyObject>) {
            update(|ui, mtm| {
                if let Some(index) = ui.selected { ui.stage(mtm, index); }
            });
        }

        #[unsafe(method(deskChange:))]
        fn desk_change(&self, sender: &NSButton) {
            let mut menu = None;
            update(|ui, mtm| {
                if let Some(intent) = ui.pages.desks.intent_for(sender, false) {
                    menu = Some(ui.desk_menu(mtm, intent));
                }
            });
            if let Some(menu) = menu {
                toolbar::drop_down(sender, &menu);
                update(|ui, _| ui.desk_choices = None);
            }
        }

        #[unsafe(method(assignDesk:))]
        fn assign_desk(&self, sender: &NSMenuItem) {
            let Ok(index) = usize::try_from(sender.tag()) else { return };
            update(|ui, _| {
                if let Some((target, choices)) = &ui.desk_choices && let Some(id) = choices.get(index) {
                    ui.put(*id, target.clone());
                }
            });
        }

        #[unsafe(method(deskReset:))]
        fn desk_reset(&self, sender: &NSButton) {
            update(|ui, _| {
                if let Some(intent) = ui.pages.desks.intent_for(sender, true) {
                    ui.change_desk(None, intent);
                }
            });
        }

        #[unsafe(method(folderAt:))]
        fn folder_at(&self, sender: &NSMenuItem) {
            if matches!(sender.tag(), TAG_LOCK_FOLDER | TAG_UNLOCK_FOLDER | super::state::TAG_HIDE_FOLDER) && super::staging_denied() { return; }
            let Some(id) = widgets::menu_id(sender) else { return };
            let Some((lock, sealed)) = UI.with_borrow(|slot| {
                let ui = slot.as_ref()?;
                let index = folder_position(&ui.library.folder_ids, id)?;
                Some((*ui.library.locks.get(index)?, ui.library.sealed(index)))
            }) else { return };
            if sealed { unlock(); return; }
            let (locked, hidden) = match sender.tag() {
                TAG_RENAME_FOLDER => return dialogs::rename_folder(self.mtm(), id),
                TAG_DELETE_FOLDER => return dialogs::delete_folder(self.mtm(), id),
                TAG_ICON_FOLDER => return dialogs::icon_picker(self.mtm(), id),
                TAG_LOCK_FOLDER => (Some(true), None),
                TAG_UNLOCK_FOLDER => (Some(false), None),
                super::state::TAG_HIDE_FOLDER => (None, Some(!lock.hidden)),
                _ => return,
            };
            submit(move |app| Some(app.set_folder_lock(id, locked, hidden)));
        }

        #[unsafe(method(addFiles:))]
        fn add_files(&self, sender: &NSMenuItem) {
            dialogs::add_files(self.mtm(), sender.tag() == 1);
        }

        #[unsafe(method(showAdd:))]
        fn show_add(&self, _sender: Option<&AnyObject>) {
            let parts = UI.with_borrow(|ui| ui.as_ref().map(|ui| ui.toolbar.add_parts()));
            if let Some((button, menu)) = parts {
                toolbar::drop_down(&button, &menu);
            }
        }

        #[unsafe(method(download:))]
        fn download(&self, _sender: Option<&AnyObject>) {
            dialogs::download_sheet(self.mtm());
        }

        #[unsafe(method(moveFolder:))]
        fn move_folder(&self, sender: &NSPopUpButton) {
            let Some(choice) = sender.selectedItem().and_then(|item| widgets::folder_choice(&item)) else { return };
            let current = UI.with(|slot| {
                let slot = slot.try_borrow().ok()?;
                let ui = slot.as_ref()?;
                let id = ui.inspector.folder_control_item(sender)?;
                if inspector_target(ui) != Some(id) { return None }
                let item = ui.library.items.get(ui.library.position(id)?)?;
                FolderChoice::current(id, item.folder, &ui.library.folder_ids)
            });
            let Some(current) = current.filter(|current| current.item == choice.item) else { return };
            // NSPopUpButton changes its selection before sending the action.
            // Restore the actual membership until a checked operation commits.
            let Some(actual) = sender.itemArray().iter().find(|entry| widgets::folder_choice(entry) == Some(current)) else {
                super::changed();
                return;
            };
            sender.selectItem(Some(&actual));
            if choice != current {
                move_choice(self.mtm(), choice);
            }
        }

        #[unsafe(method(newFolderPrivate:))]
        fn new_folder_private(&self, sender: &NSButton) {
            let on = sender.state() == NSControlStateValueOn;
            let hide = unsafe { sender.superview() }
                .and_then(|row| row.viewWithTag(dialogs::PRIVATE_HIDE_TAG))
                .and_then(|view| view.downcast::<NSButton>().ok());
            if let Some(hide) = hide {
                hide.setEnabled(on);
                if !on {
                    hide.setState(0);
                }
            }
        }

        #[unsafe(method(moveTo:))]
        fn move_to(&self, sender: &NSMenuItem) {
            if let Some(choice) = widgets::folder_choice(sender) {
                move_choice(self.mtm(), choice);
            }
        }

        #[unsafe(method(delete:))]
        fn delete(&self, sender: Option<&AnyObject>) {
            if let Some(id) = operation_item(sender) {
                super::library_actions::confirm_remove(self.mtm(), id);
            }
        }
    }

    impl Actions {
        #[unsafe(method(showWorkshop:))]
        fn show_workshop(&self, _sender: Option<&AnyObject>) {
            super::opening(Ui::show_workshop);
        }

        #[unsafe(method(workshopMature:))]
        fn workshop_mature(&self, sender: &NSButton) {
            let mature = sender.state() == NSControlStateValueOn;
            patch(json!({ "workshop_show_mature_results": mature }));
        }

        #[unsafe(method(workshopSearch:))]
        fn workshop_search(&self, _sender: Option<&AnyObject>) {
            later(|ui, _| {
                if let Some(workshop) = &mut ui.workshop {
                    workshop.find();
                }
            });
        }

        #[unsafe(method(workshopTurn:))]
        fn workshop_turn(&self, sender: &NSButton) {
            let step = sender.tag();
            later(move |ui, _| {
                if let Some(workshop) = &mut ui.workshop {
                    workshop.turn(step);
                }
            });
        }

        #[unsafe(method(workshopGet:))]
        fn workshop_get(&self, sender: &NSButton) {
            let index = sender.tag();
            later(move |ui, _| {
                if let Some(workshop) = &mut ui.workshop {
                    workshop.get(index, &ui.library.steam);
                }
            });
        }

        #[unsafe(method(cancelSignIn:))]
        fn cancel_sign_in(&self, _sender: Option<&AnyObject>) {
            submit(|app| {
                for job in app.workshop_jobs().into_iter().filter(|job| job.state.is_active()) {
                    app.dispatch(&Request::DownloadCancel { id: job.id });
                }
                return None;
            });
        }

        #[unsafe(method(stopDownloads:))]
        fn stop_downloads(&self, _sender: Option<&AnyObject>) {
            submit(|app| {
                app.stop_downloads();
                return None;
            });
        }

        #[unsafe(method(sceneFiles:))]
        fn scene_files(&self, _sender: Option<&AnyObject>) {
            submit(|app| {
                app.submit(Request::WorkshopFiles { folder: None, consent: false });
                return None;
            });
        }

        #[unsafe(method(chooseSceneFiles:))]
        fn choose_scene_files(&self, _sender: Option<&AnyObject>) {
            dialogs::choose_scene_files(self.mtm());
        }

        #[unsafe(method(steamSignOut:))]
        fn steam_sign_out(&self, _sender: Option<&AnyObject>) {
            submit(|app| Some(app.dispatch(&Request::WorkshopSignOut)));
        }

        #[unsafe(method(property:))]
        fn property(&self, sender: &NSControl) {
            let captured = UI.with(|slot| {
                let slot = slot.try_borrow().ok()?;
                let ui = slot.as_ref()?;
                let (item, name, value) = ui.inspector.property(sender)?;
                same_inspector_target(inspector_target(ui), item).then_some((item, name, value))
            });
            if let Some((item, name, value)) = captured {
                // The click that ends the typing may have chosen another wallpaper by then.
                later(move |_, _| {
                    let answer = app::with(|app| app.set_property(item, &name, Some(value)));
                    if let Some(Err(response)) = answer { report(&response); }
                });
            }
        }
    }

    impl Actions {
        #[unsafe(method(chooseFile:))]
        fn choose_file(&self, sender: &NSButton) {
            let wanted = UI.with(|slot| {
                let slot = slot.try_borrow().ok()?;
                let ui = slot.as_ref()?;
                let (item, property) = ui.inspector.wanted(sender)?;
                same_inspector_target(inspector_target(ui), item).then(|| (item, property.clone()))
            });
            if let Some((item, property)) = wanted {
                dialogs::choose_file(self.mtm(), item, &property);
            }
        }

        #[unsafe(method(clearFile:))]
        fn clear_file(&self, sender: &NSButton) {
            let captured = UI.with(|slot| {
                let slot = slot.try_borrow().ok()?;
                let ui = slot.as_ref()?;
                let (item, property) = ui.inspector.wanted(sender)?;
                same_inspector_target(inspector_target(ui), item).then(|| (item, property.name.clone()))
            });
            if let Some((item, name)) = captured {
                later(move |ui, _| {
                    if same_inspector_target(inspector_target(ui), item) {
                        let answer = app::with(|app| app.set_property(item, &name, None));
                        if let Some(Err(response)) = answer { report(&response); }
                    }
                });
            }
        }

        #[unsafe(method(newPlaylist:))]
        fn new_playlist(&self, _sender: Option<&AnyObject>) {
            super::playlists::create(self.mtm(), None);
        }

        #[unsafe(method(newPlaylistWithItem:))]
        fn new_playlist_with_item(&self, sender: &NSMenuItem) {
            if let Some(id) = widgets::menu_id(sender) {
                super::playlists::create(self.mtm(), Some(id));
            }
        }

        #[unsafe(method(libraryItemAction:))]
        fn library_item_action(&self, sender: &NSMenuItem) {
            super::library_actions::handle(self.mtm(), sender);
        }

        #[unsafe(method(showScopedReset:))]
        fn show_scoped_reset(&self, sender: &NSButton) {
            super::direct_assignment::show_reset_menu(sender);
        }

        #[unsafe(method(resetScopedWallpaper:))]
        fn reset_scoped_wallpaper(&self, sender: &NSMenuItem) {
            super::direct_assignment::reset(self.mtm(), sender);
        }

        #[unsafe(method(copyAddedFiles:))]
        fn copy_added_files(&self, sender: &NSSwitch) { super::storage_ui::copy_mode(self.mtm(), sender); }

        #[unsafe(method(chooseStorage:))]
        fn choose_storage(&self, _sender: &NSButton) { super::storage_ui::choose_storage(self.mtm()); }
        #[unsafe(method(reviewStorage:))]
        fn review_storage(&self, _sender: &NSButton) { super::storage_ui::review_storage(self.mtm()); }
        #[unsafe(method(cancelStorage:))]
        fn cancel_storage(&self, _sender: &NSButton) { super::storage_ui::cancel_storage(); }
        #[unsafe(method(finishStorage:))]
        fn finish_storage(&self, _sender: &NSButton) { super::storage_ui::finish_storage(self.mtm()); }
        #[unsafe(method(storageReferenceAction:))]
        fn storage_reference(&self, sender: &NSButton) { super::storage_ui::reference_button(self.mtm(), sender); }

        #[unsafe(method(playlistAction:))]
        fn playlist_action(&self, sender: &NSMenuItem) {
            super::playlists::handle(self.mtm(), sender);
        }

        #[unsafe(method(addPlaylistMember:))]
        fn add_playlist_member(&self, _sender: &NSButton) {
            super::playlists::add_wallpaper(self.mtm());
        }

        #[unsafe(method(assignPlaylistMenu:))]
        fn assign_playlist_menu(&self, sender: &NSButton) {
            super::playlists::show_assignments(sender);
        }

        #[unsafe(method(stopPlaylist:))]
        fn stop_playlist(&self, _sender: &NSButton) {
            super::playlists::stop_selected();
        }

        #[unsafe(method(calendarDay:))]
        fn calendar_day(&self, sender: &NSButton) {
            super::calendar::day_menu(sender);
        }

        #[unsafe(method(calendarDayChoice:))]
        fn calendar_day_choice(&self, sender: &NSMenuItem) {
            super::calendar::day_choice(sender);
        }

        #[unsafe(method(editPlaylist:))]
        fn edit_playlist(&self, _sender: &NSButton) {
            super::playlists::edit_selected(self.mtm());
        }

        #[unsafe(method(showPlaylistActions:))]
        fn show_playlist_actions(&self, button: &NSButton) {
            super::playlists::show_menu(button);
        }

        #[unsafe(method(showSettings:))]
        fn show_settings(&self, _sender: Option<&AnyObject>) {
            super::open_settings();
        }

        #[unsafe(method(checkForUpdates:))]
        fn check_for_updates(&self, _sender: Option<&AnyObject>) {
            super::updates::check(self.mtm());
        }

        #[unsafe(method(automaticUpdateChecks:))]
        fn automatic_update_checks(&self, sender: &NSSwitch) {
            super::updates::toggle(self.mtm(), sender);
        }

        #[unsafe(method(listen:))]
        fn listen(&self, _sender: Option<&AnyObject>) {
    if super::staging_denied() { return; }
            update(|ui, _| {
                if let Some(item) = ui.selected.and_then(|index| ui.library.items.get(index)) {
                    ui.inspector.toggle_listen(item);
                }
            });
        }

        #[unsafe(method(hideLibrary:))]
        fn hide_library(&self, _sender: Option<&AnyObject>) {
            later(super::Ui::hide);
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            post(Event::Quit);
        }

        #[unsafe(method(settingSlide:))]
        fn setting_slide(&self, sender: &NSSlider) {
            let (tag, value, live) = (sender.tag(), sender.doubleValue(), dragging(self.mtm()));
            later(move |ui, mtm| {
                ui.settings(mtm).slid(tag, value);
                if !live {
                    configure(tag, &Input::Number(value.round()));
                }
            });
        }

        #[unsafe(method(settingTyped:))]
        fn setting_typed(&self, sender: &NumberField) {
            let tag = sender.tag();
            let value = sender.value();
            if !busy() {
                later(move |ui, mtm| match value {
                    Some(value) => {
                        let value = ui.settings(mtm).typed(tag, value);
                        configure(tag, &Input::Number(value));
                    }
                    None => ui.sync_settings(),
                });
            }
        }

        #[unsafe(method(restoreShortcuts:))]
        fn restore_shortcuts(&self, _sender: Option<&AnyObject>) {
    if super::staging_denied() { return; }
            submit(|app| Some(app.restore_hotkeys()));
        }

        #[unsafe(method(mode:))]
        fn mode(&self, sender: &NSSegmentedControl) {
            let mode = MODE_NAMES.get(usize::try_from(sender.selectedSegment()).unwrap_or(0));
            patch(json!({ "appearance": { "mode": mode } }));
        }

        #[unsafe(method(toggle:))]
        fn toggle(&self, sender: &NSSwitch) {
            configure(sender.tag(), &Input::Flag(sender.state() == NSControlStateValueOn));
        }

        #[unsafe(method(choose:))]
        fn choose(&self, sender: &NSPopUpButton) {
            let index = usize::try_from(sender.indexOfSelectedItem()).unwrap_or(0);
            configure(sender.tag(), &Input::Index(index));
        }

        #[unsafe(method(hotkeyScope:))]
        fn hotkey_scope(&self, sender: &NSPopUpButton) {
    if super::staging_denied() { return; }
            let scope = inspector::scope_at(sender.indexOfSelectedItem());
            let Some((id, combo)) = UI.with_borrow(|ui| {
                let ui = ui.as_ref()?;
                let item = ui.selected.and_then(|index| ui.library.items.get(index))?;
                return Some((item.id, item.hotkey.clone()));
            }) else {
                return;
            };
            if let Some(combo) = combo {
                let text = crate::hotkey::format(&combo);
                submit(move |app| Some(app.set_item_hotkey(id, Some(&text), scope)));
            }
        }

        #[unsafe(method(pickIcon:))]
        fn pick_icon(&self, sender: &NSButton) {
            let index = sender.tag() - dialogs::PICK_TAG;
            NSApplication::sharedApplication(self.mtm()).stopModalWithCode(dialogs::PICK_RESPONSE + index);
        }

        #[unsafe(method(removeIcon:))]
        fn remove_icon(&self, sender: &NSMenuItem) {
            if let Some(icon) = dialogs::picked(sender.tag())
                && let Some(response) = app::with(|app| app.remove_icon(&icon))
            {
                super::report(&response);
            }
            NSApplication::sharedApplication(self.mtm()).stopModalWithCode(dialogs::REOPEN_RESPONSE);
        }

        #[unsafe(method(saveStyle:))]
        fn save_style(&self, _sender: Option<&AnyObject>) {
            dialogs::save_style(self.mtm());
        }

        #[unsafe(method(importStyle:))]
        fn import_style(&self, _sender: Option<&AnyObject>) {
            dialogs::import_style(self.mtm());
        }

        #[unsafe(method(exportStyle:))]
        fn export_style(&self, _sender: Option<&AnyObject>) {
            dialogs::export_style(self.mtm());
        }

        #[unsafe(method(deleteStyle:))]
        fn delete_style(&self, _sender: Option<&AnyObject>) {
            dialogs::delete_style();
        }

        #[unsafe(method(customColor:))]
        fn custom_color(&self, _sender: Option<&AnyObject>) {
            later(|ui, _| {
                let Some((accent, canvas)) = ui.settings.as_ref().and_then(settings::Settings::custom_colors) else {
                    return;
                };
                patch(json!({ "appearance": { "theme": "Custom", "accent": accent.to_hex(), "canvas": canvas.to_hex() } }));
            });
        }
    }

    impl Actions {
        #[unsafe(method(setWallpaper:))]
        fn set_wallpaper(&self, _sender: Option<&AnyObject>) {
            apply_selection();
        }

        #[unsafe(method(applyTo:))]
        fn apply_to(&self, sender: &NSMenuItem) {
            if super::staging_denied() { return; }
            update(|ui, _| {
                let Some(ticket) = toolbar::scope_ticket_choice(sender, &ui.library) else {
                    report(&super::navigation::desktop_changed()); return;
                };
                let Some(scope) = ui.library.resolve_scope_ticket(&ticket) else { return; };
                let Some(index) = ui.selected else { return; };
                ui.filter.scope = scope;
                assign_ticket(ui, &ticket, index);
            });
        }

        #[unsafe(method(reveal:))]
        fn reveal_item(&self, sender: &NSMenuItem) {
            if let Ok(index) = usize::try_from(sender.tag()) {
                reveal(index);
            }
        }

        #[unsafe(method(setBoth:))]
        fn set_both(&self, sender: &NSButton) {
    if super::staging_denied() { return; }
            update(|ui, _| {
                let Some(id) = ui.inspector.both_item(sender) else { return };
                if inspector_target(ui) != Some(id) { return }
                let Some(item) = ui.library.position(id).and_then(|index| ui.library.items.get(index)) else { return };
                let (target, everywhere) = match ui.inspector.target.unwrap_or(ui.filter.scope) {
                    Scope::All => (ApplyTarget::Default, true),
                    Scope::Space(index) => {
                        let Some(space) = ui.library.spaces.get(index).cloned() else { return };
                        (ApplyTarget::Space { space }, false)
                    }
                };
                if let Some(response) = app::with(|app| app.apply_both_checked(id, &target, everywhere, None,
                    item.path.to_str(), item.changed_at(), None)) { report(&response); }
            });
        }

        #[unsafe(method(setLock:))]
        fn set_lock(&self, _sender: Option<&AnyObject>) {
            lock(false);
        }

        #[unsafe(method(lockFrame:))]
        fn lock_frame(&self, _sender: Option<&AnyObject>) {
            lock(true);
        }

        #[unsafe(method(inspectorTab:))]
        fn inspector_tab(&self, sender: &NSSegmentedControl) {
            update(|ui, _| {
                let Some(id) = inspector_target(ui) else { return };
                let Some(item) = ui.library.position(id).and_then(|index| ui.library.items.get(index)) else { return };
                ui.inspector.switch_tab(sender, &ui.library, item);
            });
        }

        #[unsafe(method(lockScrub:))]
        fn lock_scrub(&self, sender: &NSSlider) {
            update(|ui, _| { if inspector_target(ui).is_some() { ui.inspector.lock_scrub(sender); } });
        }

        #[unsafe(method(lockSample:))]
        fn lock_sample(&self, sender: &NSButton) {
            update(|ui, _| { if inspector_target(ui).is_some() { ui.inspector.lock_sample(sender); } });
        }

        #[unsafe(method(lockSceneTime:))]
        fn lock_scene_time(&self, sender: &objc2_app_kit::NSTextField) {
            update(|ui, _| { if inspector_target(ui).is_some() { ui.inspector.lock_scene_time(sender); } });
        }

        #[unsafe(method(lockSceneGenerate:))]
        fn lock_scene_generate(&self, sender: &NSButton) {
            update(|ui, _| { if inspector_target(ui).is_some() { ui.inspector.lock_scene_generate(sender); } });
        }

        #[unsafe(method(lockApply:))]
        fn lock_apply(&self, sender: &NSButton) {
    if super::staging_denied() { return; }
            update(|ui, _| {
                let Some(choice) = ui.inspector.lock_choice(sender) else {
                    if ui.inspector.lock_is_apply(sender) { dialogs::notice("Generate a still for this time first."); }
                    return
                };
                if inspector_target(ui) != Some(choice.revision.id) { return }
                if let Some(response) = app::with(|app| {
                    if !choice.revision.still_visible(app) {
                        return proto::Response::err(proto::ErrorCode::Invalid, "The wallpaper changed or is no longer available. Try again.");
                    }
                    app.set_lock_screen(Some(choice.revision.id), choice.time,
                        choice.revision.path.to_str(), choice.revision.modified)
                }) { report(&response); }
            });
        }

        #[unsafe(method(lockOther:))]
        fn lock_other(&self, sender: &NSButton) {
            update(|ui, _| {
                if inspector_target(ui).is_some() {
                    ui.inspector.choose_lock_other(sender, &ui.window);
                }
            });
        }

        #[unsafe(method(replaceSystemWallpaper:))]
        fn replace_system_wallpaper(&self, _sender: &NSButton) {
            if !super::staging_denied() {
                app::with(app::App::replace_macos_wallpaper);
            }
        }

        #[unsafe(method(lockFollowSelected:))]
        fn lock_follow_selected(&self, sender: &NSButton) {
            update(|ui, _| {
                if inspector_target(ui).is_none() || !ui.inspector.lock_follows(sender) { return }
                Ui::lock_follow_displayed(false);
            });
        }

        #[unsafe(method(resetAuthor:))]
        fn reset_author(&self, sender: &NSButton) {
            update(|ui, _| {
                let Some(id) = ui.inspector.author_reset_item(sender) else { return };
                if inspector_target(ui) == Some(id)
                    && let Some(response) = app::with(|app| app.reset_author_properties(id))
                { report(&response); }
            });
        }

        #[unsafe(method(resetView:))]
        fn reset_view(&self, sender: &NSButton) {
            update(|ui, _| {
                let Some(id) = ui.inspector.view_reset_item(sender) else { return };
                if inspector_target(ui) == Some(id)
                    && let Some(response) = app::with(|app| app.reset_view_properties(id))
                { report(&response); }
            });
        }

        #[unsafe(method(run:))]
        fn run_command(&self, sender: &NSMenuItem) {
    if super::staging_denied() { return; }
            if let Some(action) = HotkeyAction::ALL.get(tag_index(sender)) {
                let action = *action;
                submit(move |app| {
                    app.run_hotkey(action);
                    return None;
                });
            }
        }

        #[unsafe(method(resetSettings:))]
        fn reset_settings(&self, sender: Option<&AnyObject>) {
            if let Some(id) = operation_item(sender) {
                submit(move |app| Some(app.reset_item(id)));
            }
        }

        #[unsafe(method(rotate:))]
        fn rotate(&self, sender: Option<&AnyObject>) {
            let back = sender.and_then(|sender| sender.downcast_ref::<NSMenuItem>().map(NSMenuItem::tag).or_else(|| {
                sender.downcast_ref::<NSButton>().map(|button| button.tag())
            })) == Some(inspector::ROTATE_LEFT);
            if let Some(id) = operation_item(sender) {
                let request = Request::Rotate { id: id.to_string(), turns: if back { 3 } else { 1 } };
                submit(move |app| {
                    app.submit(request);
                    return None;
                });
            }
        }

        #[unsafe(method(optimize:))]
        fn optimize(&self, sender: Option<&AnyObject>) {
            if let Some(id) = operation_item(sender) {
                let request = Request::Optimize { id: id.to_string() };
                submit(move |app| Some(app.dispatch(&request)));
            }
        }
    }

    impl Actions {
        #[unsafe(method(typed:))]
        fn typed(&self, sender: &NumberField) {
            if busy() {
                return;
            }
            match sender.value() {
                Some(value) => adjust(sender, value, false),
                None => later(|ui, _| sync_inspector(ui)),
            }
        }

        #[unsafe(method(target:))]
        fn target(&self, sender: &NSMenuItem) {
            let tag = sender.tag();
            commit(|ui| {
                if tag == TAG_RESET {
                    ui.inspector.target = None;
                } else if let Some(scope) = toolbar::scope_choice(sender, &ui.library) {
                    ui.inspector.target = Some(scope);
                } else {
                    report(&super::navigation::desktop_changed());
                }
            });
        }

        #[unsafe(method(play:))]
        fn play(&self, _sender: Option<&AnyObject>) {
            crate::ui::toggle_play();
        }

        #[unsafe(method(mute:))]
        fn mute(&self, sender: &NSButton) {
            update(|ui, _| {
                let selected = inspector_target(ui);
                let from = ui.inspector.view_button_item(sender);
                let Some(item) = selected_item(ui) else { return };
                let settings = &mut item.settings;
                let Some((muted, volume)) = inspector::input::toggle_mute(selected, from, settings.muted, settings.volume)
                    else { return };
                settings.muted = muted;
                settings.volume = volume;
                commit_item(item.id, Some(settings.volume), None, Some(settings.muted));
                sync_inspector(ui);
            });
        }

        #[unsafe(method(fill:))]
        fn fill(&self, sender: &NSSegmentedControl) {
            let mode = usize::try_from(sender.selectedSegment()).ok().and_then(|index| inspector::FILLS.get(index));
            let Some(mode) = mode.copied() else {
                return;
            };
            update(|ui, _| {
                let Some(id) = ui.inspector.fill_item(sender) else { return };
                if inspector_target(ui) != Some(id) { return }
                let Some(item) = selected_item(ui) else {
                    return;
                };
                let geometry = item.modes.get(&mode).copied().unwrap_or_default();
                item.settings.mode = mode;
                (item.settings.x, item.settings.y, item.settings.zoom) = (geometry.x, geometry.y, geometry.zoom);
                send(&Request::SetGeometry { item: item.id.to_string(), mode, geometry });
                sync_inspector(ui);
            });
        }

        #[unsafe(method(slide:))]
        fn slide(&self, sender: &NSSlider) {
            let (tag, value, live) = (sender.tag(), sender.doubleValue(), dragging(self.mtm()));
            adjust(sender, if tag == inspector::SPEED { (value * 20.0).round() / 20.0 } else { value }, live);
        }
    }

    unsafe impl NSMenuItemValidation for Actions {
        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, item: &NSMenuItem) -> bool {
            if item.action() == Some(sel!(checkForUpdates:)) {
                super::updates::menu_enabled(self.mtm(), item)
            } else {
                validate(item)
            }
        }
    }

    impl Actions {
        #[unsafe(method(panesMoved:))]
        fn panes_moved(&self, _notification: &NSNotification) {
            later(Ui::inspector_moved);
        }
    }

    unsafe impl NSWindowDelegate for Actions {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, sender: &NSWindow) -> bool {
            sender.sheetParent().is_none_or(|parent| {
                parent.endSheet(sender);
                return false;
            })
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            widgets::close_color_panel(self.mtm());
            later(|ui, mtm| {
                if ui.window.isVisible() || ui.window.isMiniaturized() {
                    ui.watch(mtm);
                } else {
                    ui.closed(mtm);
                }
            });
        }

        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn window_did_change_occlusion_state(&self, _notification: &NSNotification) {
            later(Ui::watch);
        }

        #[unsafe(method(windowDidMiniaturize:))]
        fn window_did_miniaturize(&self, _notification: &NSNotification) {
            later(Ui::watch);
        }

        #[unsafe(method(windowDidDeminiaturize:))]
        fn window_did_deminiaturize(&self, _notification: &NSNotification) {
            later(Ui::watch);
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, notification: &NSNotification) {
            let window = notification.object().and_then(|object| object.downcast::<NSWindow>().ok());
            // A typed value does not wait for the window to come back.
            if let Some(window) = window
                && !busy()
                && widgets::typing_in(&window).is_some()
            {
                window.makeFirstResponder(None);
            }
        }
    }
);

impl Actions {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        return unsafe { msg_send![super(this), init] };
    }
}

enum HeaderAction {
    Sort(Sort),
    Menu(Retained<NSMenu>),
}

fn table_filter_menu(mtm: MainThreadMarker, ui: &Ui, column: isize) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let target: &AnyObject = &ui.actions;
    if column == 1 {
        for (index, (kind, title)) in KINDS.iter().enumerate() {
            let entry = widgets::menu_item(
                mtm,
                title,
                sel!(kind:),
                Some(target),
                isize::try_from(index).unwrap_or_default(),
                None,
            );
            entry.setState(isize::from(ui.filter.kind == *kind));
            menu.addItem(&entry);
        }
    } else {
        let all = widgets::menu_item(mtm, "All Folders", sel!(tableFolder:), Some(target), 0, None);
        all.setState(isize::from(ui.filter.folder.is_none()));
        menu.addItem(&all);
        for (index, id) in
            ui.library.folder_ids.iter().copied().enumerate().filter(|(index, _)| !ui.library.sealed(*index))
        {
            let Some(title) = ui.library.folders.get(index) else { continue };
            let entry = widgets::menu_item(mtm, "", sel!(tableFolder:), Some(target), 1, None);
            entry.setTitle(&widgets::raw(title));
            entry.setState(isize::from(ui.filter.folder == Some(index)));
            widgets::bind_menu_id(&entry, id);
            menu.addItem(&entry);
        }
    }
    menu
}

/// Commands of the menu bar that do not need the library window. Their keys work while it has never been opened too.
fn works_alone(action: Sel) -> bool {
    [sel!(showSettings:), sel!(showWorkshop:), sel!(togglePrivacy:), sel!(download:), sel!(run:), sel!(quit:)]
        .contains(&action)
}

/// Commands for the library itself, which may be closed while the settings are still open.
fn needs_library(action: Sel) -> bool {
    [
        sel!(addFiles:),
        sel!(folder:),
        sel!(folderLock:),
        sel!(newPlaylist:),
        sel!(find:),
        sel!(deselect:),
        sel!(showGrid:),
        sel!(showList:),
        sel!(previewWallpaper:),
        sel!(setWallpaper:),
        sel!(setLock:),
        sel!(lockFrame:),
        sel!(resetSettings:),
        sel!(rotate:),
        sel!(delete:),
    ]
    .contains(&action)
}

fn validate(item: &NSMenuItem) -> bool {
    let action = item.action();
    if !super::built() && !action.is_some_and(works_alone) {
        return false;
    }
    if action.is_some_and(needs_library) && !super::library_open() {
        return false;
    }
    if action == Some(sel!(folderLock:)) && item.tag() == TAG_ICON_FOLDER {
        return UI.with(|ui| {
            ui.try_borrow().ok().is_some_and(|ui| ui.as_ref().is_some_and(|ui| ui.filter.folder.is_some()))
        });
    }
    if action.is_some_and(|action| {
        [
            sel!(setWallpaper:),
            sel!(setLock:),
            sel!(lockFrame:),
            sel!(resetSettings:),
            sel!(rotate:),
            sel!(delete:),
            sel!(previewWallpaper:),
            sel!(optimize:),
            sel!(applyTo:),
            sel!(moveTo:),
            sel!(moveFolder:),
        ]
        .contains(&action)
    }) {
        let selected = UI.with(|slot| {
            let Ok(slot) = slot.try_borrow() else { return false };
            let Some(ui) = slot.as_ref() else { return false };
            let Some(source) = ui.visible_selection(ui.selected).and_then(|index| ui.library.items.get(index)) else {
                return false;
            };
            let available = || super::preview_geometry::source_matches(source);
            match action {
                Some(action) if [sel!(setWallpaper:), sel!(setLock:), sel!(applyTo:)].contains(&action) => {
                    source.playable && available()
                }
                Some(action) if action == sel!(lockFrame:) => {
                    source.kind == crate::model::ItemKind::Video && source.playable && available()
                }
                Some(action) if action == sel!(rotate:) => {
                    !source.reference && source.kind.turns() && source.playable && available()
                }
                Some(action) if action == sel!(optimize:) => {
                    !source.reference && source.optimizable && source.progress.is_none() && available()
                }
                Some(action) if [sel!(resetSettings:), sel!(previewWallpaper:)].contains(&action) => available(),
                _ => true,
            }
        });
        if !selected {
            return false;
        }
        if action == Some(sel!(moveTo:)) || action == Some(sel!(moveFolder:)) {
            return widgets::folder_choice(item).is_some_and(|choice| {
                UI.with(|slot| {
                    slot.try_borrow()
                        .ok()
                        .and_then(|slot| {
                            let ui = slot.as_ref()?;
                            let source = ui.visible_selection(ui.library.position(choice.item));
                            let allowed = match choice.destination {
                                FolderDestination::Folder(id) => folder_position(&ui.library.folder_ids, id)
                                    .is_some_and(|index| !ui.library.sealed(index)),
                                _ => true,
                            };
                            Some(source.is_some() && allowed)
                        })
                        .unwrap_or(false)
                })
            });
        }
    }
    if action != Some(sel!(togglePrivacy:)) {
        return true;
    }
    let shown = UI.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        let library = &slot.as_ref()?.library;
        Some((library.unlocked, library.has_locked))
    });
    if let Some((unlocked, guarded)) =
        shown.or_else(|| app::with(|app| (app.is_unlocked(), app.library().folders.iter().any(|folder| folder.locked))))
    {
        item.setTitle(&ns(privacy_title(unlocked)));
        item.setKeyEquivalent(&ns(if unlocked { PRIVACY_KEY } else { "" }));
        item.setHidden(!guarded);
    }
    return true;
}

fn unlock() {
    if super::staging_denied() {
        return;
    }
    submit(|app| {
        app.request_unlock();
        return None;
    });
}

fn tag_index(sender: &NSMenuItem) -> usize {
    return usize::try_from(sender.tag()).unwrap_or(0);
}

fn dragging(mtm: MainThreadMarker) -> bool {
    let event = NSApplication::sharedApplication(mtm).currentEvent();
    return event
        .is_some_and(|event| matches!(event.r#type(), NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged));
}

fn configure(tag: isize, input: &Input) {
    let request = match settings::change(tag, input) {
        Some(Change::Patch(patch)) => Request::SettingsSet { patch },
        Some(Change::Login(enabled)) => {
            if super::staging_denied() {
                later(|ui, _| ui.sync_settings());
                return;
            }
            Request::LoginItemSet { enabled }
        }
        None => return,
    };
    submit(move |app| Some(app.dispatch(&request)));
}

fn selected_item(ui: &mut Ui) -> Option<&mut view::Item> {
    return ui.selected.and_then(|index| ui.library.items.get_mut(index));
}

#[allow(clippy::cast_possible_truncation)]
fn commit_item(id: ItemId, volume: Option<f64>, speed: Option<f64>, muted: Option<bool>) {
    send(&Request::SetItem {
        item: id.to_string(),
        volume: volume.map(|value| value as f32),
        speed: speed.map(|value| value as f32),
        muted,
        still_time: None,
    });
}

fn operation_item(sender: Option<&AnyObject>) -> Option<ItemId> {
    UI.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        let ui = slot.as_ref()?;
        if let Some(button) = sender.and_then(|s| s.downcast_ref::<NSButton>()) {
            inspector::input::bound_item(inspector_target(ui), ui.inspector.view_button_item(button))
        } else {
            let at = ui.visible_selection(ui.selected)?;
            ui.library.items.get(at).map(|item| item.id)
        }
    })
}

fn inspector_target(ui: &Ui) -> Option<ItemId> {
    if !ui.seen || ui.pages.page != super::state::Page::Library {
        return None;
    }
    let index = ui.visible_selection(ui.selected)?;
    let selected = ui.library.items.get(index)?.id;
    return same_inspector_target(ui.inspector.displayed_item(), selected).then_some(selected);
}

fn adjust(sender: &NSControl, value: f64, live: bool) {
    let captured = UI.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        let ui = slot.as_ref()?;
        let item = ui.inspector.adjustment_item(sender)?;
        same_inspector_target(inspector_target(ui), item).then_some(item)
    });
    let Some(captured) = captured else { return };
    let tag = sender.tag();
    update(move |ui, _| {
        if !same_inspector_target(inspector_target(ui), captured) {
            return;
        }
        if tag == inspector::SCRUB {
            ui.inspector.seek(value.max(0.0));
            return;
        }
        let Some(item) = selected_item(ui) else {
            return;
        };
        let value = inspector::stored(item, tag, value);
        let id = item.id;
        let mode = item.settings.mode;
        let settings = &mut item.settings;
        match tag {
            inspector::VOLUME => {
                settings.volume = value;
                settings.muted = value <= 0.0;
            }
            inspector::SPEED => settings.speed = value,
            inspector::HORIZONTAL => settings.x = value,
            inspector::VERTICAL => settings.y = value,
            inspector::ZOOM => settings.zoom = value,
            _ => {}
        }
        let geometry = Geometry { x: settings.x, y: settings.y, zoom: settings.zoom };
        let (volume, speed, muted) = (settings.volume, settings.speed, settings.muted);
        if !live {
            match tag {
                inspector::VOLUME => commit_item(id, Some(volume), None, Some(muted)),
                inspector::SPEED => commit_item(id, None, Some(speed), None),
                _ => send(&Request::SetGeometry { item: id.to_string(), mode, geometry }),
            }
        }
        sync_inspector(ui);
    });
}

fn assign(ui: &Ui, scope: Scope, index: usize) {
    let Some(ticket) = ui.library.scope_ticket(scope) else {
        report(&super::navigation::desktop_changed());
        return;
    };
    assign_ticket(ui, &ticket, index);
}

fn assign_ticket(ui: &Ui, ticket: &super::state::ScopeTicket, index: usize) {
    let Some(index) = ui.visible_selection(Some(index)) else {
        return;
    };
    let id = ui.library.items[index].id.to_string();
    let response = app::with(|app| {
        let epoch = app.persistence_epoch();
        let Some((target, _)) = app.validate_scope_ticket(ticket) else {
            return super::navigation::desktop_changed();
        };
        let response = app.apply(Some(&id), &target, false, None);
        app.persistence_reply_since(epoch, response)
    });
    if let Some(response) = response {
        report(&response);
    }
}

fn lock(frame: bool) {
    if super::staging_denied() {
        return;
    }
    update(|ui, _| {
        let Some(item) = ui.visible_selection(ui.selected).and_then(|index| ui.library.items.get(index)) else {
            return;
        };
        let id = item.id;
        #[allow(clippy::cast_possible_truncation)]
        let time = if frame {
            if inspector_target(ui) != Some(id) {
                return;
            }
            let Some(time) = ui.inspector.time() else { return };
            Some(time as f32)
        } else {
            None
        };
        if let Some(response) =
            app::with(|app| app.set_lock_screen(Some(id), time, item.path.to_str(), item.changed_at()))
        {
            report(&response);
        }
    });
}

fn move_choice(mtm: MainThreadMarker, choice: FolderChoice) {
    if choice.destination == FolderDestination::NewFolder {
        dialogs::new_folder(mtm, Some(choice.item));
        return;
    }
    let private_reference = UI.with_borrow(|slot| {
        let Some(ui) = slot.as_ref() else { return false };
        let Some(index) = ui.visible_selection(ui.library.position(choice.item)) else { return false };
        let FolderDestination::Folder(id) = choice.destination else { return false };
        let Some(folder) = folder_position(&ui.library.folder_ids, id) else { return false };
        ui.library.items.get(index).is_some_and(|item| item.reference)
            && ui.library.locks.get(folder).is_some_and(|lock| lock.locked)
            && !ui.library.sealed(folder)
    });
    if private_reference {
        super::storage_ui::managed_copy(mtm, choice.item, true);
        return;
    }
    update(|ui, _| {
        if ui.visible_selection(ui.library.position(choice.item)).is_none() {
            return;
        }
        let folder = match choice.destination {
            FolderDestination::Unfiled => None,
            FolderDestination::Folder(id) => {
                let Some(index) = folder_position(&ui.library.folder_ids, id) else { return };
                if ui.library.sealed(index) {
                    return;
                }
                Some(id.to_string())
            }
            FolderDestination::NewFolder => return,
        };
        let request = Request::LibraryMove { ids: vec![choice.item.to_string()], folder };
        submit(move |app| Some(app.dispatch(&request)));
    });
}

pub fn apply_selection() {
    if super::staging_denied() {
        return;
    }
    update(|ui, _| {
        if let Some(index) = ui.selected {
            assign(ui, ui.inspector.target.unwrap_or(ui.filter.scope), index);
        }
    });
}

pub fn place(item: Option<usize>, scope: Scope) {
    if super::staging_denied() {
        return;
    }
    let valid = UI.with_borrow(|ui| {
        let Some(ui) = ui.as_ref() else {
            return false;
        };
        return ui.library.scope_ticket(scope).is_some();
    });
    let Some(item) = item.filter(|_| valid) else {
        NSBeep();
        return;
    };
    update(|ui, _| {
        ui.filter.scope = scope;
        assign(ui, scope, item);
    });
}

pub fn apply(index: usize) {
    if super::staging_denied() {
        return;
    }
    update(|ui, _| assign(ui, ui.filter.scope, index));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_layout_shortcuts_do_not_change_settings_behind_a_closed_window() {
        for layout in [sel!(showGrid:), sel!(showList:)] {
            assert!(needs_library(layout));
            assert!(!works_alone(layout));
        }
        // Opening Settings or the Workshop is different from changing an unseen library view.
        for open in [sel!(showSettings:), sel!(showWorkshop:)] {
            assert!(!needs_library(open));
            assert!(works_alone(open));
        }
    }

    #[test]
    fn queued_control_cannot_mutate_a_replacement_or_hidden_selection() {
        let former = uuid::Uuid::new_v4();
        let replacement = uuid::Uuid::new_v4();
        assert!(same_inspector_target(Some(former), former));
        assert!(!same_inspector_target(Some(replacement), former));
        assert!(!same_inspector_target(None, former));
    }
}
