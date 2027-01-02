//! Playlist controls share the library's visible projection. Every deferred action
//! binds the original playlist UUID, member UUID, and revision, never a row index.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSButton, NSColor, NSImageScaling, NSImageView,
    NSLayoutAttribute, NSLineBreakMode, NSMenu, NSMenuItem, NSModalResponse, NSModalResponseCancel, NSPopUpButton,
    NSTextField, NSView, NSWindow,
};
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use proto::{ApplyTarget, ErrorCode, Request, Response, ResponseBody};
use serde::{Deserialize, Serialize};

use crate::app;
use crate::i18n::{Arg, text, tr, tr_error, trf};
use crate::model::{ItemId, Playlist, PlaylistId};
use crate::ui::playlist_editor::Values;
use crate::ui::state::{Scope, ScopeTicket, desktop_name};
use crate::ui::view::{Library, PlaylistBinding, Target};
use crate::ui::widgets::Weight;
use crate::ui::{UI, Ui, dialogs, later, report, submit, toolbar, widgets};

pub const IMPORT_FIRST: &str = "Add files to the library first, then add them to a playlist.";
const CHANGED: &str = "The playlist changed. Try again.";

thread_local! {
    static SHEET: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
}

fn sheet(alert: &NSAlert, done: impl Fn(NSModalResponse) + 'static) {
    // A playlist sheet may contain private text. Require a live library parent
    // rather than queueing a standalone modal that could appear after relock.
    let can_present = UI.with_borrow(|slot| {
        slot.as_ref().is_some_and(|ui| {
            ui.window.isVisible() && !ui.window.isMiniaturized() && ui.window.attachedSheet().is_none()
        })
    });
    if !can_present {
        return;
    }
    let window = alert.window();
    SHEET.with_borrow_mut(|slot| *slot = Some(window.clone()));
    dialogs::sheet(alert, move |response| {
        SHEET.with_borrow_mut(|slot| {
            if slot.as_ref().is_some_and(|open| *open == window) {
                slot.take();
            }
        });
        done(response);
    });
}

// A mixed playlist's edit/delete sheet can contain private text. Close only our
// sheet as privacy relocks; all unrelated application dialogs keep their state.
pub fn cancel_sheet(ui: &Ui) {
    let window = SHEET.with_borrow_mut(Option::take);
    if let Some(window) = window {
        if ui.window.attachedSheet().is_some_and(|open| open == window) {
            ui.window.endSheet_returnCode(&window, NSModalResponseCancel);
        } else {
            let app = NSApplication::sharedApplication(ui.window.mtm());
            if app.modalWindow().is_some_and(|open| open == window) {
                app.stopModalWithCode(NSModalResponseCancel);
                window.orderOut(None);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemberEdit {
    Add,
    Remove,
    Earlier,
    Later,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Choice {
    Edit { id: PlaylistId, revision: u64 },
    Delete { id: PlaylistId, revision: u64 },
    Member { id: PlaylistId, revision: u64, item: ItemId, edit: MemberEdit },
    Assign { id: PlaylistId, revision: u64, ticket: ScopeTicket, everywhere: bool, assign: bool },
}

fn changed() -> Response {
    Response::err(ErrorCode::Invalid, CHANGED)
}

fn snapshot(id: PlaylistId, revision: u64) -> Option<Playlist> {
    let list = UI.with_borrow(|slot| {
        let ui = slot.as_ref()?;
        ui.library.playlist(id).filter(|list| list.revision == revision).cloned()
    });
    if list.is_none() {
        dialogs::notice(CHANGED);
    }
    list
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ReorderTicket {
    key: super::calendar::Key,
    source: ItemId,
}

fn reorder_allowed(ui: &Ui) -> bool {
    ui.seen
        && ui.pages.page == super::state::Page::Library
        && ui.filter.playlist.is_some()
        && ui.filter.kind.is_none()
        && ui.filter.query.trim().is_empty()
        && ui.filter.folder.is_none()
}

pub(super) fn capture_reorder(source: ItemId) -> Option<ReorderTicket> {
    UI.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        let ui = slot.as_ref()?;
        if !reorder_allowed(ui) || ui.library.position(source).is_none() {
            return None;
        }
        let list = ui.library.playlist(ui.filter.playlist?)?;
        list.items.contains(&source).then_some(ReorderTicket { key: super::calendar::Key::from(list), source })
    })
}

pub(super) fn reorder_ticket_current(ticket: ReorderTicket) -> bool {
    UI.with(|slot| {
        let Ok(slot) = slot.try_borrow() else { return false };
        let Some(ui) = slot.as_ref() else { return false };
        reorder_allowed(ui)
            && ui.filter.playlist == Some(ticket.key.id)
            && ui
                .library
                .playlist(ticket.key.id)
                .is_some_and(|list| list.revision == ticket.key.revision && list.items.contains(&ticket.source))
            && ui.library.position(ticket.source).is_some()
    })
}

pub(super) fn ticket_source(ticket: ReorderTicket) -> ItemId {
    ticket.source
}

fn reorder_items(items: &[ItemId], source: ItemId, anchor: ItemId, before: bool) -> Option<Vec<ItemId>> {
    if source == anchor {
        return None;
    }
    let from = items.iter().position(|id| *id == source)?;
    let mut next = items.to_vec();
    next.remove(from);
    let at = next.iter().position(|id| *id == anchor)? + usize::from(!before);
    next.insert(at, source);
    (next != items).then_some(next)
}

pub(super) fn complete_reorder(ticket: ReorderTicket, anchor: ItemId, before: bool) {
    super::later(move |ui, _| {
        if !reorder_allowed(ui)
            || ui.filter.playlist != Some(ticket.key.id)
            || ui.library.position(ticket.source).is_none()
            || ui.library.position(anchor).is_none()
        {
            return;
        }
        let Some(list) = ui.library.playlist(ticket.key.id).filter(|list| list.revision == ticket.key.revision) else {
            return;
        };
        let Some(next) = reorder_items(&list.items, ticket.source, anchor, before) else { return };
        let request = update_request(list, Some(next));
        submit(move |app| Some(app.dispatch(&request)));
    });
}

fn member_edit(items: &[ItemId], item: ItemId, edit: MemberEdit) -> Option<Vec<ItemId>> {
    let mut next = items.to_vec();
    let at = items.iter().position(|candidate| *candidate == item);
    match edit {
        MemberEdit::Add => {
            if at.is_some() {
                return None;
            }
            next.push(item);
        }
        MemberEdit::Remove => {
            next.remove(at?);
        }
        MemberEdit::Earlier => {
            let at = at?;
            next.swap(at, at.checked_sub(1)?);
        }
        MemberEdit::Later => {
            let at = at?;
            if at + 1 >= next.len() {
                return None;
            }
            next.swap(at, at + 1);
        }
    }
    Some(next)
}

fn imported_ids(data: &serde_json::Value) -> Vec<ItemId> {
    data.get("results")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| row.get("status").and_then(serde_json::Value::as_str) == Some("imported"))
        .filter_map(|row| row.get("id")?.as_str()?.parse().ok())
        .collect()
}

// An import can take minutes. What changed in the playlist meanwhile stays, and the files join it as it is now.
pub(super) fn append_imported(id: PlaylistId, data: &serde_json::Value) {
    let imported = imported_ids(data);
    if imported.is_empty() {
        return;
    }
    submit(move |app| {
        let model = app.library();
        let Some(list) = model.playlist(id).filter(|_| !model.playlist_private(id)) else {
            return Some(Response::err(ErrorCode::Invalid, "Files were added to the library. The playlist changed."));
        };
        let mut items = list.items.clone();
        let mut seen: std::collections::HashSet<_> = items.iter().copied().collect();
        items.extend(imported.into_iter().filter(|item| seen.insert(*item)));
        let request = update_request(list, Some(items));
        Some(app.dispatch(&request))
    });
}

fn update_request(list: &Playlist, items: Option<Vec<ItemId>>) -> Request {
    Request::PlaylistUpdate {
        id: list.id.to_string(),
        name: None,
        items: items.map(|ids| ids.iter().map(ToString::to_string).collect()),
        interval_minutes: None,
        shuffle: None,
        auto_rotate: None,
        schedule: None,
        wait_video_end: None,
        change_while_paused: None,
        start_first: None,
        transition: None,
        clear_transition: false,
        hotkey: None,
        clear_hotkey: false,
        expected_revision: Some(list.revision),
    }
}

pub(super) fn submit_schedule(list: &Playlist, items: Option<Vec<ItemId>>, next: proto::PlaylistSchedule) {
    let mut request = update_request(list, items);
    if let Request::PlaylistUpdate { schedule, .. } = &mut request {
        *schedule = Some(next);
    }
    submit(move |app| Some(app.dispatch(&request)));
}

fn submit_member(list: &Playlist, item: ItemId, edit: MemberEdit) {
    let Some(items) = member_edit(&list.items, item, edit) else { return };
    let request = update_request(list, Some(items));
    submit(move |app| Some(app.dispatch(&request)));
}

pub fn drop_item(ui: &Ui, id: PlaylistId, item: ItemId) {
    if ui.library.position(item).is_none() {
        return;
    }
    if let Some(list) = ui.library.playlist(id) {
        submit_member(list, item, MemberEdit::Add);
    }
}

pub fn remove_selected(index: Option<usize>) -> bool {
    let selection = UI.with_borrow(|slot| {
        let ui = slot.as_ref()?;
        let list = ui.library.playlist(ui.filter.playlist?)?.clone();
        let item = ui.visible_selection(index.or(ui.selected)).and_then(|index| ui.library.items.get(index))?.id;
        Some((list, item))
    });
    if let Some((list, item)) = selection {
        submit_member(&list, item, MemberEdit::Remove);
        return true;
    }
    active()
}

pub fn active() -> bool {
    UI.with(|slot| slot.try_borrow().ok().is_some_and(|slot| slot.as_ref().is_some_and(Ui::playlist_page)))
}

fn item(mtm: MainThreadMarker, title: &str, choice: &Choice, target: &AnyObject) -> Retained<NSMenuItem> {
    let menu = widgets::menu_item(mtm, "", sel!(playlistAction:), Some(target), 0, None);
    menu.setTitle(&widgets::raw(title));
    if let Ok(value) = serde_json::to_string(choice) {
        unsafe { menu.setRepresentedObject(Some(&widgets::raw(&value))) };
    }
    menu
}

fn choice(sender: &NSMenuItem) -> Option<Choice> {
    let payload = sender.representedObject()?.downcast::<NSString>().ok()?;
    serde_json::from_str(&payload.to_string()).ok()
}

fn assign_item(
    mtm: MainThreadMarker,
    list: &Playlist,
    title: &str,
    ticket: ScopeTicket,
    everywhere: bool,
    assign: bool,
    actions: &AnyObject,
) -> Retained<NSMenuItem> {
    item(mtm, title, &Choice::Assign { id: list.id, revision: list.revision, ticket, everywhere, assign }, actions)
}

fn assignment_scope(target: ApplyTarget, all: bool, everywhere: bool) -> Option<(ApplyTarget, bool)> {
    // Everywhere is an explicit choice on Default, never a Space mutation.
    if everywhere && !all {
        return None;
    }
    Some((target, everywhere))
}

#[cfg(test)]
fn assignment_destination(ticket: &ScopeTicket, everywhere: bool, spaces: &[String]) -> Option<(ApplyTarget, bool)> {
    let (target, all) = ticket.destination(spaces)?;
    assignment_scope(target, all, everywhere)
}

fn assignment_menu(mtm: MainThreadMarker, library: &Library, list: &Playlist, actions: &AnyObject) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let members: std::collections::HashSet<_> = list.items.iter().copied().collect();
    let assignable = library.items.iter().any(|entry| entry.playable && members.contains(&entry.id));
    let Some(ticket) = library.scope_ticket(Scope::All) else { return menu };
    let all = assign_item(mtm, list, &tr("All Desktops"), ticket.clone(), true, true, actions);
    all.setEnabled(assignable);
    all.setToolTip(Some(&widgets::ns(
        "Separate wallpapers and playlists of the desktops are removed. Displays with a wallpaper of their own keep it.",
    )));
    menu.addItem(&all);
    let current = library.playlist_for(Target::All) == PlaylistBinding::Visible(list.id);
    let title = if current { "Unassign from Default" } else { "Default Wallpaper" };
    let default = assign_item(mtm, list, &tr(title), ticket, false, !current, actions);
    default.setEnabled(current || assignable);
    menu.addItem(&default);
    for index in 0..library.spaces.len() {
        // No empty, wildcard or duplicate raw Space identity represents a
        // separately assignable desktop.
        let Some(ticket) = library.scope_ticket(Scope::Space(index)) else { continue };
        let current = library.playlist_for(Target::Desktop(index)) == PlaylistBinding::Visible(list.id);
        let name = desktop_name(index);
        let title = if current { trf("Unassign from %@", &[text(name)]) } else { name };
        let choice = assign_item(mtm, list, &title, ticket, false, !current, actions);
        choice.setEnabled(current || assignable);
        menu.addItem(&choice);
    }
    menu
}

pub fn list_menu(
    mtm: MainThreadMarker,
    library: &Library,
    id: PlaylistId,
    actions: &AnyObject,
) -> Vec<Retained<NSMenuItem>> {
    let Some(list) = library.playlist(id) else { return Vec::new() };
    let edit = item(mtm, &tr("Edit Playlist…"), &Choice::Edit { id, revision: list.revision }, actions);
    let assign = NSMenuItem::new(mtm);
    assign.setTitle(&widgets::ns("Assign Playlist"));
    assign.setSubmenu(Some(&assignment_menu(mtm, library, list, actions)));
    let delete = item(mtm, &tr("Delete Playlist…"), &Choice::Delete { id, revision: list.revision }, actions);
    vec![edit, assign, NSMenuItem::separatorItem(mtm), delete]
}

pub fn show_menu(button: &NSButton) {
    let mtm = button.mtm();
    let items = UI.with_borrow(|slot| {
        let Some(ui) = slot.as_ref() else { return Vec::new() };
        let Some(id) = ui.filter.playlist.filter(|_| ui.playlist_page()) else { return Vec::new() };
        list_menu(mtm, &ui.library, id, &ui.actions)
    });
    if items.is_empty() {
        return;
    }
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for item in &items {
        menu.addItem(item);
    }
    toolbar::drop_down(button, &menu);
}

fn selected_list() -> Option<Playlist> {
    UI.with_borrow(|slot| {
        let ui = slot.as_ref()?;
        let id = ui.filter.playlist.filter(|_| ui.playlist_page())?;
        ui.library.playlist(id).cloned()
    })
}

pub fn show_assignments(button: &NSButton) {
    let Some(list) = selected_list() else { return };
    let menu = UI.with_borrow(|slot| {
        let ui = slot.as_ref()?;
        Some(assignment_menu(button.mtm(), &ui.library, &list, &ui.actions))
    });
    if let Some(menu) = menu {
        toolbar::drop_down(button, &menu);
    }
}

pub fn stop_selected() {
    if super::staging_denied() {
        return;
    }
    if let Some(list) = selected_list() {
        let id = list.id;
        submit(move |app| Some(app.stop_playlist(id)));
    }
}

pub fn edit_selected(mtm: MainThreadMarker) {
    if let Some(list) = selected_list() {
        settings_sheet(mtm, Some(list), None);
    }
}

pub fn add_wallpaper(mtm: MainThreadMarker) {
    let Some(list) = selected_list() else { return };
    let available: Vec<_> = UI.with_borrow(|slot| {
        let Some(ui) = slot.as_ref() else { return Vec::new() };
        let members: std::collections::HashSet<_> = list.items.iter().copied().collect();
        ui.library
            .items
            .iter()
            .filter(|item| !members.contains(&item.id))
            .map(|item| (item.id, item.title.clone()))
            .collect()
    });
    if available.is_empty() {
        dialogs::notice("There are no other visible wallpapers to add.");
        return;
    }
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&widgets::ns("Add Wallpaper to Playlist"));
    alert.setInformativeText(&widgets::ns("Choose an existing wallpaper from your library."));
    let popup = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for (id, name) in available {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&widgets::raw(&name));
        widgets::bind_menu_id(&item, id);
        menu.addItem(&item);
    }
    popup.setMenu(Some(&menu));
    popup.selectItemAtIndex(0);
    popup.setFrameSize(objc2_core_foundation::CGSize::new(340.0, 30.0));
    alert.setAccessoryView(Some(&popup));
    alert.addButtonWithTitle(&widgets::ns("Add"));
    widgets::add_cancel(&alert);
    sheet(&alert, move |response| {
        if response == NSAlertFirstButtonReturn
            && let Some(id) = popup.selectedItem().and_then(|item| widgets::menu_id(&item))
        {
            submit_member(&list, id, MemberEdit::Add);
        }
    });
}

pub fn member_menu(mtm: MainThreadMarker, ui: &Ui, wallpaper: ItemId) -> Vec<Retained<NSMenuItem>> {
    let actions: &AnyObject = &ui.actions;
    let mut items = Vec::new();
    if let Some(list) = ui.filter.playlist.and_then(|id| ui.library.playlist(id))
        && let Some(at) = list.items.iter().position(|id| *id == wallpaper)
    {
        for (edit, title, allowed) in [
            (MemberEdit::Earlier, "Move Earlier in Playlist", at > 0),
            (MemberEdit::Later, "Move Later in Playlist", at + 1 < list.items.len()),
            (MemberEdit::Remove, "Remove from Playlist", true),
        ] {
            let menu = item(
                mtm,
                &tr(title),
                &Choice::Member { id: list.id, revision: list.revision, item: wallpaper, edit },
                actions,
            );
            menu.setEnabled(allowed);
            items.push(menu);
        }
        items.push(NSMenuItem::separatorItem(mtm));
    }
    let choices = NSMenu::new(mtm);
    choices.setAutoenablesItems(false);
    for list in &ui.library.playlists {
        let menu = item(
            mtm,
            &list.name,
            &Choice::Member { id: list.id, revision: list.revision, item: wallpaper, edit: MemberEdit::Add },
            actions,
        );
        let contains = list.items.contains(&wallpaper);
        menu.setEnabled(!contains);
        menu.setState(isize::from(contains));
        choices.addItem(&menu);
    }
    let new = widgets::menu_item(mtm, "New Playlist…", sel!(newPlaylistWithItem:), Some(actions), 0, None);
    widgets::bind_menu_id(&new, wallpaper);
    if choices.numberOfItems() != 0 {
        choices.addItem(&NSMenuItem::separatorItem(mtm));
    }
    choices.addItem(&new);
    let add = NSMenuItem::new(mtm);
    add.setTitle(&widgets::ns("Add to Playlist"));
    add.setSubmenu(Some(&choices));
    items.push(add);
    items
}

pub fn handle(mtm: MainThreadMarker, sender: &NSMenuItem) {
    match choice(sender) {
        Some(Choice::Edit { id, revision }) => {
            if let Some(list) = snapshot(id, revision) {
                settings_sheet(mtm, Some(list), None);
            }
        }
        Some(Choice::Delete { id, revision }) => {
            if let Some(list) = snapshot(id, revision) {
                delete_sheet(mtm, &list);
            }
        }
        Some(Choice::Member { id, revision, item, edit }) => {
            if let Some(list) = snapshot(id, revision) {
                submit_member(&list, item, edit);
            }
        }
        Some(Choice::Assign { id, revision, ticket, everywhere, assign }) => {
            if super::staging_denied() {
                return;
            }
            submit(move |app| {
                let Some((target, all)) = app.validate_scope_ticket(&ticket) else {
                    return Some(super::navigation::desktop_changed());
                };
                let Some((target, everywhere)) = assignment_scope(target, all, everywhere) else {
                    return Some(super::navigation::desktop_changed());
                };
                let model = app.library();
                if model.playlist(id).is_none_or(|list| list.revision != revision)
                    || (!app.is_unlocked() && model.playlist_private(id))
                {
                    return Some(changed());
                }
                if !assign {
                    let active = match &target {
                        ApplyTarget::Default => model.placement.default.playlist,
                        ApplyTarget::Space { space } => {
                            model.placement.spaces.get(space).and_then(|entry| entry.playlist)
                        }
                    };
                    if active != Some(id) {
                        return Some(changed());
                    }
                }
                Some(app.dispatch(&Request::PlaylistAssign {
                    playlist: assign.then(|| id.to_string()),
                    target,
                    everywhere,
                }))
            });
        }
        None => dialogs::notice(CHANGED),
    }
}

pub fn create(mtm: MainThreadMarker, wallpaper: Option<ItemId>) {
    if wallpaper
        .is_some_and(|id| !UI.with_borrow(|slot| slot.as_ref().is_some_and(|ui| ui.library.position(id).is_some())))
    {
        dialogs::notice(CHANGED);
        return;
    }
    settings_sheet(mtm, None, wallpaper);
}

type ValidateSave = Box<dyn Fn(&NSButton)>;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ValidateSave]
    struct SaveTarget;

    unsafe impl NSObjectProtocol for SaveTarget {}

    impl SaveTarget {
        #[unsafe(method(validateSave:))]
        fn validate_save(&self, sender: &NSButton) { (self.ivars())(sender); }
    }
);

fn editor_members(ids: &[ItemId]) -> Vec<(ItemId, String)> {
    UI.with_borrow(|slot| {
        let Some(ui) = slot.as_ref() else { return Vec::new() };
        ids.iter().filter_map(|id| ui.library.position(*id).map(|i| (*id, ui.library.items[i].title.clone()))).collect()
    })
}

fn saved(list: Option<&Playlist>, wallpaper: Option<ItemId>, name: String, values: Values) -> Request {
    if let Some(list) = list {
        return Request::PlaylistUpdate {
            id: list.id.to_string(),
            name: Some(name),
            items: None,
            interval_minutes: Some(values.interval),
            shuffle: Some(values.shuffle),
            auto_rotate: Some(values.auto_rotate),
            schedule: Some(values.schedule),
            wait_video_end: Some(values.wait_video_end),
            change_while_paused: Some(values.change_while_paused),
            start_first: Some(values.start_first),
            clear_transition: values.transition.is_none(),
            transition: values.transition,
            clear_hotkey: values.hotkey.is_none(),
            hotkey: values.hotkey,
            expected_revision: Some(list.revision),
        };
    }
    return Request::PlaylistCreate {
        name,
        items: wallpaper.map(|id| id.to_string()).into_iter().collect(),
        interval_minutes: values.interval,
        shuffle: values.shuffle,
        auto_rotate: values.auto_rotate,
        schedule: values.schedule,
        wait_video_end: values.wait_video_end,
        change_while_paused: values.change_while_paused,
        start_first: values.start_first,
        transition: values.transition,
        hotkey: values.hotkey,
    };
}

/// Saves while the dialog is still open, so that refused settings are not lost. The error is the reason.
fn save_settings(
    list: &RefCell<Option<Playlist>>,
    wallpaper: Option<ItemId>,
    name: String,
    values: Values,
) -> Result<(), String> {
    let request = saved(list.borrow().as_ref(), wallpaper, name, values);
    let answer = app::with(|app| {
        let epoch = app.persistence_epoch();
        let response = app.dispatch(&request);
        let ResponseBody::Ok { data } = &response.body else {
            // Changed by something else in the meantime: saving once more puts these settings over it.
            let mut list = list.borrow_mut();
            if let Some(current) = list.as_ref().and_then(|list| app.library().playlist(list.id)).cloned() {
                *list = Some(current);
            }
            return Err(response);
        };
        let created = data.get("id").and_then(serde_json::Value::as_str).and_then(|id| id.parse().ok());
        return Ok((created, app.persistence_reply_since(epoch, response)));
    });
    return match answer {
        Some(Ok((created, response))) => {
            report(&response);
            if list.borrow().is_none()
                && let Some(id) = created
            {
                later(move |ui, mtm| ui.go(mtm, super::sidebar::Place::Playlist(id)));
            }
            Ok(())
        }
        Some(Err(Response { body: ResponseBody::Err(refused), .. })) => Err(refused.message),
        _ => Err(CHANGED.to_string()),
    };
}

fn settings_sheet(mtm: MainThreadMarker, list: Option<Playlist>, wallpaper: Option<ItemId>) {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&widgets::ns(if list.is_some() { "Edit Playlist" } else { "New Playlist" }));
    let name = widgets::input(mtm, "Playlist name", 400.0);
    if let Some(list) = &list {
        name.setStringValue(&widgets::raw(&list.name));
    }
    let ids = list.as_ref().map_or_else(|| wallpaper.into_iter().collect(), |list| list.items.clone());
    let members = editor_members(&ids);
    let editor = super::playlist_editor::Editor::new(mtm, list.as_ref(), members);
    let shortcut = editor.shortcut();
    let error = widgets::label(mtm, "", 12.0, &Weight::Regular, &NSColor::systemRedColor());
    let box_view = widgets::stack(mtm, &[&name, &editor.view, &error], true, 10.0);
    box_view.setAlignment(NSLayoutAttribute::Leading);
    box_view.setFrameSize(box_view.fittingSize());
    alert.setAccessoryView(Some(&box_view));
    let save = alert.addButtonWithTitle(&widgets::ns(if list.is_some() { "Save" } else { "Create" }));
    widgets::add_cancel(&alert);
    alert.window().setInitialFirstResponder(Some(&name));
    let list = RefCell::new(list);
    let recorder = shortcut.clone();
    let validator: ValidateSave = Box::new(move |button| {
        let Some(window) = button.window() else { return };
        let Some(parent) = window.sheetParent() else { return };
        if !window.makeFirstResponder(None) {
            return;
        }
        recorder.end();
        let title = name.stringValue().to_string().trim().to_owned();
        let result = if title.is_empty() || title.chars().count() > 128 {
            Err((widgets::view(&name), "Enter a playlist name of 1 to 128 characters."))
        } else {
            editor.values()
        };
        let message = match result {
            Ok(values) => match save_settings(&list, wallpaper, title, values) {
                Ok(()) => return parent.endSheet_returnCode(&window, NSAlertFirstButtonReturn),
                Err(message) => dialogs::sentence(&tr_error(&message)),
            },
            Err((field, message)) => {
                field.scrollRectToVisible(field.bounds());
                window.makeFirstResponder(Some(&field));
                tr(message)
            }
        };
        error.setStringValue(&widgets::raw(&message));
        error.setToolTip(Some(&widgets::raw(&message)));
    });
    let validator = SaveTarget::alloc(mtm).set_ivars(validator);
    let validator: Retained<SaveTarget> = unsafe { msg_send![super(validator), init] };
    unsafe {
        save.setTarget(Some(&validator));
        save.setAction(Some(sel!(validateSave:)));
    }
    sheet(&alert, move |_| {
        let _keep_target = &validator;
        shortcut.end();
    });
}

fn delete_sheet(mtm: MainThreadMarker, list: &Playlist) {
    let (id, revision) = (list.id, list.revision);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&widgets::raw(&trf("Delete the playlist “%@”?", &[text(list.name.clone())])));
    alert.setInformativeText(&widgets::ns("The wallpapers stay in your library."));
    widgets::add_removal(&alert, "Delete");
    widgets::add_cancel(&alert);
    sheet(&alert, move |response| {
        if response != NSAlertFirstButtonReturn {
            return;
        }
        let request = Request::PlaylistDelete { id: id.to_string(), expected_revision: Some(revision) };
        submit(move |app| Some(app.dispatch(&request)));
    });
}

pub struct Header {
    pub view: Retained<NSView>,
    title: Retained<NSTextField>,
    subtitle: Retained<NSTextField>,
    art: [Retained<NSImageView>; 4],
    stop: Retained<NSButton>,
    key: RefCell<Option<(PlaylistId, u64, bool)>>,
}

fn summary(list: &Playlist, assigned: bool) -> String {
    use crate::model::PlaylistSchedule;
    let count = Arg::Int(i64::try_from(list.items.len()).unwrap_or(i64::MAX));
    let mut facts = vec![trf("Wallpapers: %ld", &[count])];
    facts.push(match &list.schedule {
        PlaylistSchedule::Timer if list.interval_minutes == 1 => tr("Every Minute"),
        PlaylistSchedule::Timer => trf("Every %ld Minutes", &[Arg::Int(i64::from(list.interval_minutes))]),
        PlaylistSchedule::Daily { .. } => tr("Time of Day"),
        PlaylistSchedule::Weekly { .. } => tr("Days of Week"),
        PlaylistSchedule::Manual => tr("Manual"),
    });
    if matches!(list.schedule, PlaylistSchedule::Timer) && list.shuffle {
        facts.push(tr("Shuffled"));
    }
    if !matches!(list.schedule, PlaylistSchedule::Manual) && !list.auto_rotate {
        facts.push(tr("Automatic Rotation Paused"));
    }
    facts.push(tr(if assigned { "In Use" } else { "Not in Use" }));
    return facts.join(" · ");
}

impl Header {
    pub fn new(mtm: MainThreadMarker, actions: &AnyObject) -> Self {
        let title = widgets::raw_label(mtm, "", 21.0, &Weight::Semibold, &NSColor::labelColor());
        let subtitle = widgets::raw_label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let labels = widgets::stack(mtm, &[&title, &subtitle], true, 3.0);
        labels.setAlignment(NSLayoutAttribute::Leading);
        let art: [Retained<NSImageView>; 4] = std::array::from_fn(|_| {
            let image = NSImageView::new(mtm);
            image.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            image.widthAnchor().constraintEqualToConstant(38.0).setActive(true);
            image.heightAnchor().constraintEqualToConstant(25.0).setActive(true);
            image
        });
        let top = widgets::stack(mtm, &[&art[0], &art[1]], false, 1.0);
        let bottom = widgets::stack(mtm, &[&art[2], &art[3]], false, 1.0);
        let mosaic = widgets::stack(mtm, &[&top, &bottom], true, 1.0);
        let head = widgets::stack(mtm, &[&mosaic, &labels, &widgets::spacer(mtm)], false, 12.0);
        let button = |label, action| widgets::compact(mtm, label, Some(action), Some(actions));
        let add = button("Add Wallpapers…", sel!(addPlaylistMember:));
        let assign = button("Assign…", sel!(assignPlaylistMenu:));
        let stop = button("Stop Playlist", sel!(stopPlaylist:));
        let edit = button("Edit Playlist…", sel!(editPlaylist:));
        let more = widgets::icon_button(mtm, "ellipsis", sel!(showPlaylistActions:), actions);
        let tools = widgets::stack(mtm, &[&add, &assign, &stop, &edit, &widgets::spacer(mtm), &more], false, 6.0);
        let row = widgets::stack(mtm, &[&head, &tools], true, 8.0);
        row.setAlignment(NSLayoutAttribute::Leading);
        row.setEdgeInsets(widgets::insets(8.0, 12.0, 8.0, 12.0));
        let view = widgets::glass(mtm, &row, 16.0, None);
        view.setHidden(true);
        view.setToolTip(Some(&widgets::ns("Drop files here to add them to the library and this playlist.")));
        Self { view, title, subtitle, art, stop, key: RefCell::new(None) }
    }

    pub fn release_artwork(&self) {
        for view in &self.art {
            view.setImage(None);
        }
    }

    pub fn clear(&self) -> bool {
        let visible = !self.view.isHidden();
        self.view.setHidden(true);
        self.key.borrow_mut().take();
        self.title.setStringValue(&widgets::raw(""));
        self.subtitle.setStringValue(&widgets::raw(""));
        self.release_artwork();
        visible
    }

    pub fn sync(&self, library: &Library, list: Option<&Playlist>, assigned: bool) -> bool {
        let Some(list) = list else { return self.clear() };
        let key = Some((list.id, list.revision, assigned));
        let changed = self.view.isHidden();
        if *self.key.borrow() != key {
            *self.key.borrow_mut() = key;
            self.view.setHidden(false);
            self.title.setStringValue(&widgets::raw(&list.name));
            self.subtitle.setStringValue(&widgets::raw(&summary(list, assigned)));
            self.stop.setEnabled(assigned);
        }
        for (index, view) in self.art.iter().enumerate() {
            let image = list
                .items
                .get(index)
                .and_then(|id| library.position(*id))
                .and_then(|index| library.items[index].image.as_deref());
            view.setImage(image);
        }
        self.subtitle.setToolTip(
            library.playlist_hotkey_failures.get(&list.id).map(|failure| widgets::raw(&tr(failure))).as_deref(),
        );
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn import_reply_uses_only_valid_successful_rows_from_this_request() {
        let first = ItemId::new_v4();
        let skipped = ItemId::new_v4();
        let data = serde_json::json!({"results": [
            {"id": first.to_string(), "status": "imported"},
            {"id": skipped.to_string(), "status": "skipped"},
            {"id": "invalid", "status": "imported"},
            {"status": "imported"}]});
        assert_eq!(imported_ids(&data), [first]);
    }

    #[test]
    fn anchor_reorder_moves_only_source_and_preserves_every_other_uuid() {
        let [a, b, c, d] = [1, 2, 3, 4].map(ItemId::from_u128);
        assert_eq!(reorder_items(&[a, b, c, d], d, b, true), Some(vec![a, d, b, c]));
        assert_eq!(reorder_items(&[a, b, c, d], a, c, false), Some(vec![b, c, a, d]));
        assert_eq!(reorder_items(&[a, b, c, d], b, c, true), None);
        assert_eq!(reorder_items(&[a, b, c, d], a, a, true), None);
        assert_eq!(reorder_items(&[a, b, c, d], d, ItemId::nil(), true), None);
    }

    #[test]
    fn playlist_member_actions_are_stable_and_never_duplicate_or_wrap() {
        let [a, b, c, other] = std::array::from_fn(|_| Uuid::new_v4());
        let items = [a, b, c];
        assert_eq!(member_edit(&items, b, MemberEdit::Add), None);
        assert_eq!(member_edit(&items, other, MemberEdit::Add), Some(vec![a, b, c, other]));
        assert_eq!(member_edit(&items, a, MemberEdit::Earlier), None);
        assert_eq!(member_edit(&items, c, MemberEdit::Later), None);
        assert_eq!(member_edit(&items, b, MemberEdit::Earlier), Some(vec![b, a, c]));
        assert_eq!(member_edit(&items, b, MemberEdit::Later), Some(vec![a, c, b]));
        assert_eq!(member_edit(&items, other, MemberEdit::Remove), None);
        assert_eq!(member_edit(&items, b, MemberEdit::Remove), Some(vec![a, c]));
    }

    #[test]
    fn deferred_menu_choice_keeps_playlist_revision_item_and_space_identity() {
        let id = Uuid::new_v4();
        let member = Uuid::new_v4();
        let spaces = vec!["specific-space".into(), "other-space".into()];
        let choices = [
            Choice::Member { id, revision: 3, item: member, edit: MemberEdit::Earlier },
            Choice::Assign {
                id,
                revision: 3,
                ticket: ScopeTicket::capture(Scope::Space(0), &spaces).unwrap(),
                everywhere: false,
                assign: false,
            },
        ];
        for choice in choices {
            assert_eq!(serde_json::from_str::<Choice>(&serde_json::to_string(&choice).unwrap()).unwrap(), choice);
        }
        assert!(serde_json::from_str::<Choice>("{}").is_err());
    }

    #[test]
    fn deferred_assignment_rejects_reordered_destinations_and_implicit_everywhere() {
        let spaces = vec!["specific-space".into(), "other-space".into()];
        let per_space = ScopeTicket::capture(Scope::Space(0), &spaces).unwrap();
        let default = ScopeTicket::capture(Scope::All, &spaces).unwrap();
        assert_eq!(
            assignment_destination(&per_space, false, &spaces),
            Some((ApplyTarget::Space { space: "specific-space".into() }, false))
        );
        assert!(assignment_destination(&per_space, true, &spaces).is_none());
        assert_eq!(assignment_destination(&default, false, &spaces), Some((ApplyTarget::Default, false)));
        assert_eq!(assignment_destination(&default, true, &spaces), Some((ApplyTarget::Default, true)));
        let changed = [spaces[1].clone(), spaces[0].clone()];
        assert!(assignment_destination(&per_space, false, &changed).is_none());
        assert!(assignment_destination(&default, true, &changed).is_none());
    }
}
