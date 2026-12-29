//! Deferred context commands use the original visible wallpaper UUID and real
//! Space key. They do not consume the selection or a reused tile's row index.

use std::cell::RefCell;

use block2::RcBlock;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::sel;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSMenu, NSMenuItem, NSModalResponse, NSModalResponseCancel,
    NSWindow, NSWorkspace,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use proto::{ErrorCode, Request, Response};
use serde::{Deserialize, Serialize};

use crate::app::{self, App};
use crate::i18n::{text, tr, trf};
use crate::model::ItemId;
use crate::ui::state::{Scope, ScopeTicket};
use crate::ui::{UI, Ui, dialogs, direct_assignment, submit, update, widgets};

const CHANGED: &str = "The wallpaper changed or is no longer available. Try again.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Apply { ticket: ScopeTicket },
    Direct { choice: direct_assignment::ApplyChoice },
    ApplyBoth { ticket: ScopeTicket },
    StaticBaselineApply,
    Preview,
    LockPreview,
    Rotate { turns: u8 },
    Optimize,
    Rename,
    Finder,
    Relink,
    MakeManagedCopy,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Choice {
    id: ItemId,
    action: Action,
}

thread_local! {
    static SHEET: RefCell<Option<(ItemId, Retained<NSWindow>)>> = const { RefCell::new(None) };
}

fn visible(app: &App, id: ItemId) -> Option<&crate::model::Item> {
    app::visible_items(app.library(), app.is_unlocked()).into_iter().find(|item| item.id == id)
}

fn changed() -> Response {
    Response::err(ErrorCode::Invalid, CHANGED)
}

pub fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    id: ItemId,
    action: Action,
    target: &AnyObject,
) -> Retained<NSMenuItem> {
    let item = widgets::menu_item(mtm, "", sel!(libraryItemAction:), Some(target), 0, None);
    item.setTitle(&widgets::raw(title));
    if let Ok(payload) = serde_json::to_string(&Choice { id, action }) {
        unsafe { item.setRepresentedObject(Some(&widgets::raw(&payload))) };
    }
    item
}

pub fn destinations(mtm: MainThreadMarker, ui: &Ui, id: ItemId) -> Retained<NSMenu> {
    destination_menu(mtm, ui, id, false)
}

pub fn both_destinations(mtm: MainThreadMarker, ui: &Ui, id: ItemId) -> Retained<NSMenu> {
    destination_menu(mtm, ui, id, true)
}

fn destination_menu(mtm: MainThreadMarker, ui: &Ui, id: ItemId, both: bool) -> Retained<NSMenu> {
    let action = |ticket| {
        if both { Action::ApplyBoth { ticket } } else { Action::Apply { ticket } }
    };
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let actions: &AnyObject = &ui.actions;
    let choices = if both {
        None
    } else {
        ui.library.position(id).map(|index| direct_assignment::Choices::capture(id, ui.library.items[index].kind))
    };
    if let Some(ticket) = ui.library.scope_ticket(Scope::All) {
        let default = choices
            .as_ref()
            .and_then(direct_assignment::Choices::default_choice)
            .map_or_else(|| action(ticket), |choice| Action::Direct { choice });
        let label = if both { "All Primary Desktops" } else { "Set Default Wallpaper (preserve individual overrides)" };
        let all = menu_item(mtm, &tr(label), id, default, actions);
        all.setEnabled(!both || super::state::native_lock_supported());
        menu.addItem(&all);
    }
    for (index, space) in ui.library.spaces.iter().enumerate() {
        if choices.as_ref().is_some_and(|choices| choices.covers_primary_space(space)) {
            continue;
        }
        let Some(ticket) = ui.library.scope_ticket(Scope::Space(index)) else { continue };
        let entry = menu_item(mtm, &super::state::desktop_name(index), id, action(ticket), actions);
        entry.setToolTip(Some(&widgets::ns(
            "Saves the legacy primary desktop assignment; a direct display override takes precedence.",
        )));
        entry.setEnabled(!both || super::state::native_lock_supported());
        menu.addItem(&entry);
    }
    if let Some(choices) = choices {
        choices.append(mtm, &menu, id, actions);
    }
    menu
}

pub fn visible_index(id: ItemId) -> Option<usize> {
    UI.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        let ui = slot.as_ref()?;
        ui.visible_selection(ui.library.position(id))
    })
}

pub fn handle(mtm: MainThreadMarker, sender: &NSMenuItem) {
    let choice = sender
        .representedObject()
        .and_then(|object| object.downcast::<NSString>().ok())
        .and_then(|value| serde_json::from_str::<Choice>(&value.to_string()).ok());
    let Some(Choice { id, action }) = choice else { return };
    if matches!(
        action,
        Action::Apply { .. }
            | Action::Direct { .. }
            | Action::ApplyBoth { .. }
            | Action::StaticBaselineApply
            | Action::LockPreview
            | Action::Finder
            | Action::Relink
    ) && super::staging_denied()
    {
        return;
    }
    if matches!(action, Action::ApplyBoth { .. }) && !super::state::native_lock_supported() {
        dialogs::notice(super::state::NATIVE_LOCK_UNAVAILABLE);
        return;
    }
    if visible_index(id).is_none() {
        dialogs::notice(CHANGED);
        return;
    }
    match action {
        Action::Preview => update(|ui, mtm| {
            if let Some(index) = ui.visible_selection(ui.library.position(id)) {
                ui.stage(mtm, index);
            }
        }),
        Action::Direct { choice } => {
            if !choice.valid() {
                dialogs::notice(CHANGED);
            } else if direct_assignment::requires_confirmation(&choice.ticket) {
                confirm_replace_all(mtm, id, choice);
            } else {
                direct_assignment::apply(id, choice, false);
            }
        }
        Action::StaticBaselineApply => super::screen_integration::plan(id),
        Action::Rename => rename(mtm, id),
        Action::Finder => reveal(id),
        Action::Relink => super::storage_ui::relink(mtm, id),
        Action::MakeManagedCopy => super::storage_ui::managed_copy(mtm, id, false),
        Action::Delete => confirm_remove(mtm, id),
        Action::ApplyBoth { ticket } => {
            let expected = UI.with(|slot| {
                let slot = slot.try_borrow().ok()?;
                let ui = slot.as_ref()?;
                let source = ui.library.position(id).and_then(|index| ui.library.items.get(index))?;
                Some((source.path.clone(), source.modified))
            });
            let Some((path, modified)) = expected else { return };
            let Some(expected_lock) = app::with(|app| app.lock_image_revision()) else { return };
            submit(move |app| {
                if app.lock_image_revision() != expected_lock {
                    return Some(changed());
                }
                let Some((target, everywhere)) = app.validate_scope_ticket(&ticket) else {
                    return Some(super::navigation::desktop_changed());
                };
                Some(app.apply_both_checked(id, &target, everywhere, None, path.to_str(), modified, None))
            });
        }
        Action::LockPreview => {
            let expected = UI.with(|slot| {
                let slot = slot.try_borrow().ok()?;
                let ui = slot.as_ref()?;
                let source = ui.library.position(id).and_then(|index| ui.library.items.get(index))?;
                Some((source.path.clone(), source.modified))
            });
            let Some((path, modified)) = expected else {
                return;
            };
            submit(move |app| Some(app.set_local_lock_preview_checked(Some(id), None, path.to_str(), modified)));
        }
        action => submit(move |app| {
            if visible(app, id).is_none() {
                return Some(changed());
            }
            let response = match action {
                Action::Apply { ticket } => {
                    let Some((target, _)) = app.validate_scope_ticket(&ticket) else {
                        return Some(super::navigation::desktop_changed());
                    };
                    // Ordinary Default never silently replaces individual or disconnected assignments.
                    app.apply(Some(&id.to_string()), &target, false, None)
                }
                Action::Optimize => app.dispatch(&Request::Optimize { id: id.to_string() }),
                Action::Rotate { turns } => {
                    app.submit(Request::Rotate { id: id.to_string(), turns });
                    return None;
                }
                _ => return None,
            };
            Some(response)
        }),
    }
}

fn confirm_replace_all(mtm: MainThreadMarker, id: ItemId, choice: direct_assignment::ApplyChoice) {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&widgets::ns("Replace All Saved Wallpaper Assignments?"));
    alert.setInformativeText(&widgets::ns("Set this wallpaper as the saved default and remove individual display and desktop overrides, including disconnected displays. Lock Preview is unchanged."));
    alert.addButtonWithTitle(&widgets::ns("Replace All"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    sheet(&alert, id, move |response| {
        if response == NSAlertFirstButtonReturn {
            direct_assignment::apply(id, choice.clone(), true);
        }
    });
}

fn sheet(alert: &NSAlert, id: ItemId, done: impl Fn(NSModalResponse) + 'static) {
    let parent = UI.with_borrow(|slot| {
        let ui = slot.as_ref()?;
        (ui.window.isVisible() && !ui.window.isMiniaturized() && ui.window.attachedSheet().is_none())
            .then(|| ui.window.clone())
    });
    let Some(parent) = parent else { return };
    let window = alert.window();
    window.setPreventsApplicationTerminationWhenModal(false);
    SHEET.with_borrow_mut(|slot| *slot = Some((id, window.clone())));
    // Bind the sheet to the same parent that owns its privacy guard, even
    // when Settings happens to be the active window.
    let block = RcBlock::new(move |response| {
        SHEET.with_borrow_mut(|slot| {
            if slot.as_ref().is_some_and(|(_, open)| *open == window) {
                slot.take();
            }
        });
        done(response);
    });
    alert.beginSheetModalForWindow_completionHandler(&parent, Some(&block));
}

// A retained rename/delete sheet must not show a newly hidden private title.
pub fn cancel_hidden_sheet(ui: &Ui, library: &super::view::Library) {
    let sheet = SHEET.with_borrow_mut(|slot| {
        if slot.as_ref().is_some_and(|(id, _)| library.position(*id).is_none()) { slot.take() } else { None }
    });
    if let Some((_, window)) = sheet
        && ui.window.attachedSheet().is_some_and(|open| open == window)
    {
        ui.window.endSheet_returnCode(&window, NSModalResponseCancel);
    }
}

fn rename(mtm: MainThreadMarker, id: ItemId) {
    let Some(title) = app::with(|app| visible(app, id).map(|item| item.title.clone())).flatten() else { return };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&widgets::ns("Rename Wallpaper"));
    let name = widgets::input(mtm, "Wallpaper name", 300.0);
    name.setStringValue(&widgets::raw(&title));
    alert.setAccessoryView(Some(&name));
    alert.addButtonWithTitle(&widgets::ns("Rename"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    alert.window().setInitialFirstResponder(Some(&name));
    sheet(&alert, id, move |response| {
        if response != NSAlertFirstButtonReturn {
            return;
        }
        let name = name.stringValue().to_string().trim().to_owned();
        if name.is_empty()
            || name.chars().count() > 128
            || name.chars().any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
        {
            dialogs::notice(
                "Enter a wallpaper name of 1 to 128 characters without control characters or path separators.",
            );
            return;
        }
        let original = title.clone();
        submit(move |app| {
            if visible(app, id).is_none_or(|item| item.title != original) {
                return Some(changed());
            }
            Some(app.dispatch(&Request::LibraryRename { id: id.to_string(), title: name }))
        });
    });
}

pub(super) fn confirm_remove(mtm: MainThreadMarker, id: ItemId) {
    let Some((title, path, storage)) =
        app::with(|app| visible(app, id).map(|item| (item.title.clone(), item.path.clone(), item.storage))).flatten()
    else {
        return;
    };
    let reference = matches!(storage, crate::model::MediaStorage::ExternalReference { .. });
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&widgets::raw(&trf("Remove “%@” from the library?", &[text(title.clone())])));
    alert.setInformativeText(&widgets::ns(if reference {
        "Only the reference is removed. Your original file is not deleted."
    } else {
        "LiveWall deletes its copy. Your original file isn’t affected."
    }));
    alert.addButtonWithTitle(&widgets::ns("Remove")).setHasDestructiveAction(true);
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    sheet(&alert, id, move |response| {
        if response != NSAlertFirstButtonReturn {
            return;
        }
        let (original, path) = (title.clone(), path.clone());
        submit(move |app| {
            if visible(app, id)
                .is_none_or(|item| item.title != original || item.path != path || item.storage != storage)
            {
                return Some(changed());
            }
            Some(app.dispatch(&Request::LibraryRemove { ids: vec![id.to_string()] }))
        });
    });
}

fn source_can_reveal(reference: bool, availability: crate::model::Availability, owned_or_valid: bool) -> bool {
    use crate::model::Availability;
    owned_or_valid
        && availability != Availability::Unavailable
        && (!reference || availability == Availability::Available)
}

fn reveal_path(id: ItemId) -> Option<String> {
    // Visibility and source authority are current, not captured from a stale
    // menu or inferred from the serialized managed/reference flag.
    app::with(|app| {
        let item = visible(app, id)?;
        source_can_reveal(item.is_external(), item.availability, app.source_path_available(id))
            .then(|| item.path.clone())
    })
    .flatten()
}

pub(super) fn finder_available(id: ItemId) -> bool {
    !crate::staging_active() && reveal_path(id).is_some()
}

fn reveal(id: ItemId) {
    if super::staging_denied() {
        return;
    }
    let Some(path) = reveal_path(id) else {
        dialogs::notice(CHANGED);
        return;
    };
    let url = NSURL::fileURLWithPath(&widgets::raw(&path));
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finder_denies_unavailable_or_unverified_sources() {
        use crate::model::Availability::{Available, Unavailable, Unknown};
        assert!(!source_can_reveal(false, Available, false));
        assert!(!source_can_reveal(false, Unavailable, true));
        assert!(!source_can_reveal(true, Available, false));
        assert!(!source_can_reveal(true, Unknown, true));
        assert!(source_can_reveal(false, Available, true));
        assert!(source_can_reveal(true, Available, true));
    }

    #[test]
    fn context_choice_preserves_wallpaper_and_space_uuid() {
        let spaces = vec!["specific-space".into(), "other-space".into()];
        let ticket = ScopeTicket::capture(Scope::Space(0), &spaces).unwrap();
        let choice = Choice { id: uuid::Uuid::from_u128(17), action: Action::Apply { ticket } };
        let restored = serde_json::from_str::<Choice>(&serde_json::to_string(&choice).unwrap()).unwrap();
        assert_eq!(restored, choice);
        let Action::Apply { ticket } = restored.action else { panic!("wrong action") };
        assert_eq!(
            ticket.destination(&spaces),
            Some((proto::ApplyTarget::Space { space: "specific-space".into() }, false))
        );
        assert!(ticket.destination(&[spaces[1].clone(), spaces[0].clone()]).is_none());
        assert!(serde_json::from_str::<Choice>("{}").is_err());
    }
}
