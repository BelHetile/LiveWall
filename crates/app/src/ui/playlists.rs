//! Playlist controls share the library's visible projection. Every deferred action
//! binds the original playlist UUID, member UUID, and revision, never a row index.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSButton, NSColor, NSControlStateValueOff,
    NSControlStateValueOn, NSLayoutAttribute, NSLineBreakMode, NSMenu, NSMenuItem, NSModalResponse,
    NSModalResponseCancel, NSSwitch, NSTextField, NSView, NSWindow,
};
use objc2_foundation::NSString;
use proto::{ApplyTarget, ErrorCode, Request, Response, ResponseBody};
use serde::{Deserialize, Serialize};

use crate::i18n::{Arg, text, tr, trf};
use crate::model::{ItemId, Playlist, PlaylistId};
use crate::ui::state::desktop_name;
use crate::ui::view::{Library, PlaylistBinding, Target};
use crate::ui::widgets::Weight;
use crate::ui::{UI, Ui, dialogs, later, submit, toolbar, widgets};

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
    Assign { id: PlaylistId, target: ApplyTarget, everywhere: bool, assign: bool },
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

fn update_request(list: &Playlist, items: Option<Vec<ItemId>>) -> Request {
    Request::PlaylistUpdate {
        id: list.id.to_string(),
        name: None,
        items: items.map(|ids| ids.iter().map(ToString::to_string).collect()),
        interval_minutes: None,
        shuffle: None,
        auto_rotate: None,
        expected_revision: Some(list.revision),
    }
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
    target: ApplyTarget,
    everywhere: bool,
    assign: bool,
    actions: &AnyObject,
) -> Retained<NSMenuItem> {
    item(mtm, title, &Choice::Assign { id: list.id, target, everywhere, assign }, actions)
}

fn assignment_menu(mtm: MainThreadMarker, library: &Library, list: &Playlist, actions: &AnyObject) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let members: std::collections::HashSet<_> = list.items.iter().copied().collect();
    let assignable = library.items.iter().any(|entry| entry.playable && members.contains(&entry.id));
    let all =
        assign_item(mtm, list, &tr("All Desktops (replace overrides)"), ApplyTarget::Default, true, true, actions);
    all.setEnabled(assignable);
    menu.addItem(&all);
    let current = library.playlist_for(Target::All) == PlaylistBinding::Visible(list.id);
    let title = if current { "Unassign from Default" } else { "Default for Unassigned Desktops" };
    let default = assign_item(mtm, list, &tr(title), ApplyTarget::Default, false, !current, actions);
    default.setEnabled(current || assignable);
    menu.addItem(&default);
    for (index, space) in library.spaces.iter().enumerate() {
        // CGS unavailable: the synthetic '*' illustrates the default, not an assignable Space UUID.
        if space == crate::platform::spaces::ALL_SPACES {
            continue;
        }
        let current = library.playlist_for(Target::Desktop(index)) == PlaylistBinding::Visible(list.id);
        let name = desktop_name(index);
        let title = if current { trf("Unassign from %@", &[text(name)]) } else { name };
        let choice =
            assign_item(mtm, list, &title, ApplyTarget::Space { space: space.clone() }, false, !current, actions);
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
        Some(Choice::Assign { id, target, everywhere, assign }) => {
            submit(move |app| {
                let model = app.library();
                if model.playlist(id).is_none() || (!app.is_unlocked() && model.playlist_private(id)) {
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

fn toggle(mtm: MainThreadMarker, on: bool) -> Retained<NSSwitch> {
    let toggle = NSSwitch::new(mtm);
    toggle.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    toggle
}

fn settings_sheet(mtm: MainThreadMarker, list: Option<Playlist>, wallpaper: Option<ItemId>) {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&widgets::ns(if list.is_some() { "Edit Playlist" } else { "New Playlist" }));
    let name = widgets::input(mtm, "Playlist name", 260.0);
    if let Some(list) = &list {
        name.setStringValue(&widgets::raw(&list.name));
    }
    let interval = widgets::input(mtm, "Minutes", 90.0);
    interval.setStringValue(&widgets::raw(&list.as_ref().map_or(30, |list| list.interval_minutes).to_string()));
    let automatic = toggle(mtm, list.as_ref().is_none_or(|list| list.auto_rotate));
    let shuffle = toggle(mtm, list.as_ref().is_some_and(|list| list.shuffle));
    let label = |title| widgets::label(mtm, title, 13.0, &Weight::Regular, &NSColor::labelColor());
    let interval_row = widgets::stack(mtm, &[&label("Rotation Interval (minutes)"), &interval], false, 8.0);
    let auto_row = widgets::stack(mtm, &[&label("Rotate Automatically"), &automatic], false, 8.0);
    let shuffle_row = widgets::stack(mtm, &[&label("Shuffle"), &shuffle], false, 8.0);
    let box_view = widgets::stack(mtm, &[&name, &interval_row, &auto_row, &shuffle_row], true, 10.0);
    box_view.setAlignment(NSLayoutAttribute::Leading);
    box_view.setFrameSize(box_view.fittingSize());
    alert.setAccessoryView(Some(&box_view));
    alert.addButtonWithTitle(&widgets::ns(if list.is_some() { "Save" } else { "Create" }));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    alert.window().setInitialFirstResponder(Some(&name));
    sheet(&alert, move |response| {
        if response != NSAlertFirstButtonReturn {
            return;
        }
        let name = name.stringValue().to_string().trim().to_string();
        let interval_minutes = interval.stringValue().to_string().trim().parse::<u32>().ok();
        let Some(interval_minutes) = interval_minutes.filter(|n| (1..=1440).contains(n)) else {
            dialogs::notice("Choose an interval from 1 to 1440 minutes.");
            return;
        };
        if name.is_empty() || name.chars().count() > 128 {
            dialogs::notice("Enter a playlist name of 1 to 128 characters.");
            return;
        }
        let auto_rotate = automatic.state() == NSControlStateValueOn;
        let shuffle = shuffle.state() == NSControlStateValueOn;
        let request = if let Some(list) = &list {
            Request::PlaylistUpdate {
                id: list.id.to_string(),
                name: Some(name),
                items: None,
                interval_minutes: Some(interval_minutes),
                shuffle: Some(shuffle),
                auto_rotate: Some(auto_rotate),
                expected_revision: Some(list.revision),
            }
        } else {
            Request::PlaylistCreate {
                name,
                items: wallpaper.map(|id| id.to_string()).into_iter().collect(),
                interval_minutes,
                shuffle,
                auto_rotate,
            }
        };
        let creating = list.is_none();
        submit(move |app| {
            let response = app.dispatch(&request);
            if creating
                && let ResponseBody::Ok { data } = &response.body
                && let Some(id) = data.get("id").and_then(serde_json::Value::as_str).and_then(|id| id.parse().ok())
            {
                later(move |ui, mtm| ui.go(mtm, super::sidebar::Place::Playlist(id)));
            }
            Some(response)
        });
    });
}

fn delete_sheet(mtm: MainThreadMarker, list: &Playlist) {
    let (id, revision) = (list.id, list.revision);
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&widgets::raw(&trf("Delete the playlist “%@”?", &[text(list.name.clone())])));
    alert.setInformativeText(&widgets::ns("The wallpapers stay in your library."));
    alert.addButtonWithTitle(&widgets::ns("Delete"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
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
    key: RefCell<Option<(PlaylistId, u64, bool)>>,
}

impl Header {
    pub fn new(mtm: MainThreadMarker, actions: &AnyObject) -> Self {
        let title = widgets::raw_label(mtm, "", 17.0, &Weight::Semibold, &NSColor::labelColor());
        let subtitle = widgets::raw_label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let labels = widgets::stack(mtm, &[&title, &subtitle], true, 3.0);
        labels.setAlignment(NSLayoutAttribute::Leading);
        let button = widgets::compact(mtm, "Playlist Actions…", Some(sel!(showPlaylistActions:)), Some(actions));
        let row = widgets::stack(mtm, &[&labels, &widgets::spacer(mtm), &button], false, 8.0);
        row.setEdgeInsets(widgets::insets(8.0, 12.0, 8.0, 12.0));
        let view = widgets::glass(mtm, &row, 12.0, None);
        view.setToolTip(Some(&widgets::ns(IMPORT_FIRST)));
        view.setHidden(true);
        Self { view, title, subtitle, key: RefCell::new(None) }
    }

    pub fn sync(&self, list: Option<&Playlist>, assigned: bool) -> bool {
        let key = list.map(|list| (list.id, list.revision, assigned));
        if *self.key.borrow() == key {
            return false;
        }
        *self.key.borrow_mut() = key;
        let changed = self.view.isHidden() == list.is_some();
        self.view.setHidden(list.is_none());
        if let Some(list) = list {
            let label = trf(
                "%ld wallpapers · %@ · %@ · %@",
                &[
                    Arg::Int(i64::try_from(list.items.len()).unwrap_or(i64::MAX)),
                    text(if list.auto_rotate {
                        trf("Every %ld Minutes", &[Arg::Int(i64::from(list.interval_minutes))])
                    } else {
                        tr("Manual")
                    }),
                    text(if list.shuffle { tr("Shuffle") } else { tr("In Order") }),
                    text(if assigned { tr("Assigned") } else { tr("Not Assigned") }),
                ],
            );
            self.title.setStringValue(&widgets::raw(&list.name));
            self.subtitle.setStringValue(&widgets::raw(&label));
        } else {
            self.title.setStringValue(&widgets::raw(""));
            self.subtitle.setStringValue(&widgets::raw(""));
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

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
        let choices = [
            Choice::Member { id, revision: 3, item: member, edit: MemberEdit::Earlier },
            Choice::Assign {
                id,
                target: ApplyTarget::Space { space: "specific-space".into() },
                everywhere: false,
                assign: false,
            },
        ];
        for choice in choices {
            assert_eq!(serde_json::from_str::<Choice>(&serde_json::to_string(&choice).unwrap()).unwrap(), choice);
        }
        assert!(serde_json::from_str::<Choice>("{}").is_err());
    }
}
