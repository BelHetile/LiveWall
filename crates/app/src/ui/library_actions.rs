//! Deferred context commands use the original visible wallpaper UUID and real
//! Space key. They do not consume the selection or a reused tile's row index.

use std::cell::RefCell;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::sel;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSMenu, NSMenuItem, NSModalResponse, NSModalResponseCancel,
    NSWindow, NSWorkspace,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use proto::{ApplyTarget, ErrorCode, Request, Response};
use serde::{Deserialize, Serialize};

use crate::app::{self, App};
use crate::i18n::{text, tr, trf};
use crate::model::ItemId;
use crate::ui::{UI, Ui, dialogs, submit, update, widgets};

const CHANGED: &str = "The wallpaper changed or is no longer available. Try again.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Apply { target: ApplyTarget, everywhere: bool },
    Preview,
    LockScreen,
    Rotate { turns: u8 },
    Optimize,
    Rename,
    Finder,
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
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let actions: &AnyObject = &ui.actions;
    menu.addItem(&menu_item(
        mtm,
        &tr("All Desktops"),
        id,
        Action::Apply { target: ApplyTarget::Default, everywhere: true },
        actions,
    ));
    for (index, space) in ui.library.spaces.iter().enumerate() {
        if space == crate::platform::spaces::ALL_SPACES {
            continue;
        }
        menu.addItem(&menu_item(
            mtm,
            &super::state::desktop_name(index),
            id,
            Action::Apply { target: ApplyTarget::Space { space: space.clone() }, everywhere: false },
            actions,
        ));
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
        Action::Rename => rename(mtm, id),
        Action::Finder => reveal(id),
        Action::Delete => confirm_remove(mtm, id),
        action => submit(move |app| {
            if visible(app, id).is_none() {
                return Some(changed());
            }
            let response = match action {
                Action::Apply { target, everywhere } => app.apply(Some(&id.to_string()), &target, everywhere, None),
                Action::LockScreen => app.set_lock(Some((id, None))),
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

fn sheet(alert: &NSAlert, id: ItemId, done: impl Fn(NSModalResponse) + 'static) {
    let can_present = UI.with_borrow(|slot| {
        slot.as_ref().is_some_and(|ui| {
            ui.window.isVisible() && !ui.window.isMiniaturized() && ui.window.attachedSheet().is_none()
        })
    });
    if !can_present {
        return;
    }
    let window = alert.window();
    SHEET.with_borrow_mut(|slot| *slot = Some((id, window.clone())));
    dialogs::sheet(alert, move |response| {
        SHEET.with_borrow_mut(|slot| {
            if slot.as_ref().is_some_and(|(_, open)| *open == window) {
                slot.take();
            }
        });
        done(response);
    });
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

fn confirm_remove(mtm: MainThreadMarker, id: ItemId) {
    let Some(title) = app::with(|app| visible(app, id).map(|item| item.title.clone())).flatten() else { return };
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&widgets::raw(&trf("Remove “%@” from the library?", &[text(title.clone())])));
    alert.setInformativeText(&widgets::ns("LiveWall deletes its copy. Your original file isn’t affected."));
    alert.addButtonWithTitle(&widgets::ns("Remove")).setHasDestructiveAction(true);
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    sheet(&alert, id, move |response| {
        if response != NSAlertFirstButtonReturn {
            return;
        }
        let original = title.clone();
        submit(move |app| {
            if visible(app, id).is_none_or(|item| item.title != original) {
                return Some(changed());
            }
            Some(app.dispatch(&Request::LibraryRemove { ids: vec![id.to_string()] }))
        });
    });
}

fn reveal(id: ItemId) {
    // Read the current path only after proving current visibility; never trust a
    // path captured before a private-folder move or lock.
    let path = app::with(|app| visible(app, id).map(|item| item.path.clone())).flatten();
    let Some(path) = path.filter(|path| std::path::Path::new(path).exists()) else {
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
    fn context_choice_preserves_wallpaper_and_space_uuid() {
        let choice = Choice {
            id: uuid::Uuid::from_u128(17),
            action: Action::Apply { target: ApplyTarget::Space { space: "specific-space".into() }, everywhere: false },
        };
        assert_eq!(serde_json::from_str::<Choice>(&serde_json::to_string(&choice).unwrap()).unwrap(), choice);
        assert!(serde_json::from_str::<Choice>("{}").is_err());
    }
}
