use std::cell::RefCell;
use std::path::Path;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, Message, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSAlertThirdButtonReturn, NSApplication, NSButton, NSButtonType,
    NSControlStateValueOn, NSLayoutAttribute, NSMenu, NSModalResponse, NSModalResponseCancel, NSModalResponseOK,
    NSOpenPanel, NSPopUpButton, NSSavePanel, NSTextField, NSView, NSWindow,
};
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSArray, NSRunLoop, NSString};
use proto::Request;
use scene::project::{Control, Property};
use uuid::Uuid;

use crate::app;
use crate::i18n::{Arg, text, tr, tr_error, trf};
use crate::model::ItemId;
use crate::ui::widgets::{self, ns, raw};
use crate::ui::{UI, Ui, later, submit};

const NAME_WIDTH: f64 = 260.0;
pub const PRIVATE_HIDE_TAG: isize = 1;
const LINK_WIDTH: f64 = 340.0;
const QUALITIES: [&str; 5] = ["Best Available", "4K", "1440p", "1080p", "720p"];
const DEFAULT_QUALITY: isize = 3;
const STEAM_CONSENT: &str = "LiveWall downloads from Steam with DepotDownloader, a free open-source tool (32 MB, from its GitHub page). You sign in with the Steam app on your phone; LiveWall never sees your password. Your account needs to own Wallpaper Engine.";

pub(super) fn sheet(alert: &NSAlert, done: impl Fn(NSModalResponse) + 'static) {
    present(alert, UI.with_borrow(|ui| ui.as_ref().and_then(Ui::front)), done);
}

fn present(alert: &NSAlert, window: Option<Retained<NSWindow>>, done: impl Fn(NSModalResponse) + 'static) {
    alert.window().setPreventsApplicationTerminationWhenModal(false);
    let Some(window) = window else {
        // Not from a block of the main queue: the whole queue, wallpapers included, would wait for the answer.
        let alert = alert.retain();
        let ask = RcBlock::new(move || done(widgets::ask(&alert)));
        unsafe { NSRunLoop::mainRunLoop().performBlock(&ask) };
        return;
    };
    let block = RcBlock::new(done);
    alert.beginSheetModalForWindow_completionHandler(&window, Some(&block));
}

/// What a dialog names. When the private folders lock, a dialog that names something private has to go.
#[derive(Clone, Copy)]
pub(super) enum Subject {
    Item(ItemId),
    Folder(Uuid),
}

impl Subject {
    fn shown(self, library: &super::view::Library) -> bool {
        return match self {
            Self::Item(id) => library.position(id).is_some(),
            Self::Folder(id) => {
                library.folder_ids.iter().position(|other| *other == id).is_some_and(|index| !library.sealed(index))
            }
        };
    }
}

thread_local! {
    static NAMING: RefCell<Vec<(Subject, Retained<NSWindow>)>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn present_about(
    subject: Subject,
    alert: &NSAlert,
    parent: Option<Retained<NSWindow>>,
    done: impl Fn(NSModalResponse) + 'static,
) {
    let window = alert.window();
    NAMING.with_borrow_mut(|open| open.push((subject, window.clone())));
    present(alert, parent, move |response| {
        NAMING.with_borrow_mut(|open| open.retain(|(_, other)| *other != window));
        done(response);
    });
}

fn sheet_about(subject: Subject, alert: &NSAlert, done: impl Fn(NSModalResponse) + 'static) {
    present_about(subject, alert, UI.with_borrow(|ui| ui.as_ref().and_then(Ui::front)), done);
}

pub(super) fn cancel_hidden(library: &super::view::Library) {
    let hidden: Vec<Retained<NSWindow>> = NAMING.with_borrow(|open| {
        open.iter().filter(|(subject, _)| !subject.shown(library)).map(|(_, window)| window.clone()).collect()
    });
    for window in hidden {
        if let Some(parent) = window.sheetParent() {
            parent.endSheet_returnCode(&window, NSModalResponseCancel);
        } else {
            let app = NSApplication::sharedApplication(window.mtm());
            if app.modalWindow().is_some_and(|open| open == window) {
                app.stopModalWithCode(NSModalResponseCancel);
                window.orderOut(None);
            }
        }
    }
}

// Errors are worded for the command line, where they follow a colon.
pub(super) fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    return letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
}

fn warning(mtm: MainThreadMarker, message: &str) -> Retained<NSAlert> {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&raw(&sentence(&tr_error(message))));
    let ok = alert.addButtonWithTitle(&ns("OK"));
    if let Some(view) = alert.window().contentView() {
        view.addSubview(&widgets::escape_for(&ok));
    }
    return alert;
}

pub fn notice(message: &str) {
    super::queue_notice(message.to_owned());
}

pub(super) fn present_notice(message: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    sheet(&warning(mtm, message), |_| {});
}

pub(super) fn tell(words: &crate::Words) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let alert = warning(mtm, &words.title);
    alert.setInformativeText(&raw(&words.text));
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    sheet(&alert, |_| {});
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateParent {
    Settings,
    Library,
}

// Some(key) means a visible, non-minimized window that can accept a sheet.
fn preferred_update_parent(settings: Option<bool>, library: Option<bool>) -> Option<UpdateParent> {
    match (settings, library) {
        (Some(true), _) => Some(UpdateParent::Settings),
        (_, Some(true)) => Some(UpdateParent::Library),
        (Some(false), _) => Some(UpdateParent::Settings),
        (_, Some(false)) => Some(UpdateParent::Library),
        (None, None) => None,
    }
}

fn update_candidate(window: &NSWindow) -> Option<bool> {
    (window.isVisible() && !window.isMiniaturized() && window.attachedSheet().is_none()).then(|| window.isKeyWindow())
}

// This action can come from the separate Settings window or the menu-bar-only app.
pub(super) fn updater_notice(message: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let parent = active_dialog_parent();
    present(&warning(mtm, message), parent, |_| {});
}

fn active_dialog_parent() -> Option<Retained<NSWindow>> {
    UI.with_borrow(|ui| {
        let ui = ui.as_ref()?;
        let settings = ui.settings.as_ref().map(|settings| &*settings.window);
        let library = &*ui.window;
        match preferred_update_parent(settings.and_then(update_candidate), update_candidate(library))? {
            UpdateParent::Settings => ui.settings.as_ref().map(|settings| settings.window.clone()),
            UpdateParent::Library => Some(ui.window.clone()),
        }
    })
}

/// A delayed explicit action must not open a stale standalone confirmation
/// after the user has left the library or Settings.
pub(super) fn contextual_sheet(alert: &NSAlert, done: impl Fn(NSModalResponse) + 'static) {
    if let Some(parent) = active_dialog_parent() {
        present(alert, Some(parent), done);
    }
}

pub(super) fn confirm_lock_follow(
    expected: (Option<crate::model::LockAssignment>, u64, Option<crate::model::MediaRoot>),
) {
    if super::staging_denied() {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else { return };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&ns("Show the Desktop Wallpaper on the Lock Screen?"));
    alert.setInformativeText(&ns("The wallpaper chosen for the Lock Screen stays in your library."));
    alert.addButtonWithTitle(&ns("Follow Desktop"));
    widgets::add_cancel(&alert);
    present(&alert, active_dialog_parent(), move |response| {
        if response != NSAlertFirstButtonReturn {
            return;
        }
        let expected = expected.clone();
        submit(move |app| {
            if app.lock_image_revision() != expected {
                return Some(proto::Response::err(
                    proto::ErrorCode::Invalid,
                    "Lock screen selection changed; try again.",
                ));
            }
            Some(app.set_lock_screen(None, None, None, None))
        });
    });
}

pub(super) const KEPT_WALLPAPER: &str = "The Lock Screen keeps the macOS wallpaper: macOS does not say which one it is, so LiveWall could not bring it back. If you replace it, the desktop gets the standard macOS picture when LiveWall quits.";

/// Asked when a wallpaper is chosen for the Lock Screen while that keeps one of macOS.
pub(super) fn offer_replacement() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&ns("Replace macOS Wallpaper?"));
    alert.setInformativeText(&ns(KEPT_WALLPAPER));
    alert.addButtonWithTitle(&ns("Replace macOS Wallpaper"));
    widgets::add_cancel(&alert);
    contextual_sheet(&alert, |response| {
        if response == NSAlertFirstButtonReturn {
            crate::app::with(crate::app::App::replace_macos_wallpaper);
        }
    });
}

fn agreed_request(request: &Request) -> Option<Request> {
    return match request.clone() {
        Request::WorkshopDownload { item, folder, again, .. } => {
            Some(Request::WorkshopDownload { item, consent: true, again, folder })
        }
        Request::WorkshopFiles { folder, .. } => Some(Request::WorkshopFiles { folder, consent: true }),
        Request::Download { url, .. } => Some(Request::Download { url, consent: true }),
        _ => None,
    };
}

pub fn consent_sheet(request: &Request) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(agreed) = agreed_request(request) else { return };
    let alert = NSAlert::new(mtm);
    if matches!(agreed, Request::Download { .. }) {
        alert.setMessageText(&ns("Install download tools?"));
        alert.setInformativeText(&ns(
            "Video links need yt-dlp, ffmpeg and deno. LiveWall installs the missing ones with Homebrew.",
        ));
    } else {
        alert.setMessageText(&ns("Install DepotDownloader?"));
        alert.setInformativeText(&ns(STEAM_CONSENT));
    }
    alert.addButtonWithTitle(&ns("Install and Download"));
    widgets::add_cancel(&alert);
    sheet(&alert, move |response| {
        if response == NSAlertFirstButtonReturn {
            let request = agreed.clone();
            submit(move |app| {
                app.submit(request);
                return None;
            });
        } else if let Request::WorkshopDownload { item, .. } = &agreed {
            let item = item.clone();
            later(move |ui, _| {
                if let Some(workshop) = &mut ui.workshop {
                    workshop.settle(&item, None, &ui.library.steam);
                }
            });
        }
    });
}

pub fn confirm_delete(mtm: MainThreadMarker, index: Option<usize>) {
    let id = UI.with_borrow(|slot| {
        let ui = slot.as_ref()?;
        let index = ui.visible_selection(index.or(ui.selected))?;
        ui.library.items.get(index).map(|item| item.id)
    });
    if let Some(id) = id {
        super::library_actions::confirm_remove(mtm, id);
    }
}

pub fn rename_folder(mtm: MainThreadMarker, id: Uuid) {
    let Some(name) =
        app::with(|app| app.library().folders.iter().find(|folder| folder.id == id).map(|folder| folder.name.clone()))
            .flatten()
    else {
        return;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&ns("Rename Folder"));
    let field = widgets::input(mtm, "Folder name", NAME_WIDTH);
    field.setStringValue(&raw(&name));
    alert.setAccessoryView(Some(&field));
    alert.addButtonWithTitle(&ns("Rename"));
    widgets::add_cancel(&alert);
    alert.window().setInitialFirstResponder(Some(&field));
    sheet_about(Subject::Folder(id), &alert, move |response| {
        let name = field.stringValue().to_string().trim().to_string();
        if response != NSAlertFirstButtonReturn || name.is_empty() {
            return;
        }
        let request = Request::FolderRename { id: id.to_string(), name };
        submit(move |app| Some(app.dispatch(&request)));
    });
}

#[derive(Debug, PartialEq, Eq)]
struct FolderDeletion {
    name: String,
    locked: bool,
    members: Vec<ItemId>,
}

fn folder_deletion(library: &crate::model::Library, id: Uuid) -> Option<FolderDeletion> {
    let folder = library.folders.iter().find(|folder| folder.id == id)?;
    let mut members = library.folder_items(id);
    members.sort_unstable();
    return Some(FolderDeletion { name: folder.name.clone(), locked: folder.locked, members });
}

pub fn delete_folder(mtm: MainThreadMarker, id: Uuid) {
    let Some(snapshot) = app::with(|app| folder_deletion(app.library(), id)).flatten() else { return };
    let name = snapshot.name.clone();
    let count = snapshot.members.len();
    let locked = snapshot.locked;
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&raw(&trf("Delete the folder “%@”?", &[text(name)])));
    let moved = match count {
        0 => tr("The folder is empty."),
        1 => tr("The wallpaper inside moves to Unfiled."),
        count => trf("The %ld wallpapers inside move to Unfiled.", &[Arg::Int(i64::try_from(count).unwrap_or(0))]),
    };
    let public = if count == 1 { "It becomes public." } else { "They become public." };
    let info = if locked && count > 0 { format!("{moved} {}", tr(public)) } else { moved };
    alert.setInformativeText(&raw(&info));
    widgets::add_removal(&alert, "Delete");
    widgets::add_cancel(&alert);
    sheet_about(Subject::Folder(id), &alert, move |response| {
        if response == NSAlertFirstButtonReturn {
            let request = Request::FolderDelete { id: id.to_string() };
            let snapshot = FolderDeletion {
                name: snapshot.name.clone(),
                locked: snapshot.locked,
                members: snapshot.members.clone(),
            };
            submit(move |app| {
                // The user approved the shown members and privacy consequence, not later arrivals.
                if folder_deletion(app.library(), id).as_ref() != Some(&snapshot) {
                    return Some(proto::Response::err(
                        proto::ErrorCode::Invalid,
                        "The folder changed while the dialog was open. Try again.",
                    ));
                }
                return Some(app.dispatch(&request));
            });
        }
    });
}

pub fn new_folder(mtm: MainThreadMarker, item: Option<ItemId>) {
    let title = item.and_then(|id| {
        UI.with_borrow(|slot| {
            let ui = slot.as_ref()?;
            let index = ui.visible_selection(ui.library.position(id))?;
            Some(ui.library.items.get(index)?.title.clone())
        })
    });
    if item.is_some() && title.is_none() {
        return;
    }
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&ns("New Folder"));
    let privacy = tr("Locked folders keep their wallpapers hidden until you unlock them with Touch ID.");
    let guidance = title.map_or_else(
        || privacy.clone(),
        |title| format!("{}\n{privacy}", trf("Move “%@” into the new folder.", &[text(title)])),
    );
    alert.setInformativeText(&raw(&guidance));
    let field = widgets::input(mtm, "Folder name", NAME_WIDTH);
    let target = UI.with_borrow(|ui| ui.as_ref().map(|ui| ui.actions.clone()));
    let private = unsafe {
        NSButton::checkboxWithTitle_target_action(
            &ns("Private"),
            target.as_deref().map(|target| target as &AnyObject),
            Some(sel!(newFolderPrivate:)),
            mtm,
        )
    };
    let hidden = unsafe { NSButton::checkboxWithTitle_target_action(&ns("Hide while locked"), None, None, mtm) };
    hidden.setEnabled(false);
    hidden.setTag(PRIVATE_HIDE_TAG);
    if item.is_some() && !app::with(|app| app.is_unlocked()).unwrap_or(false) {
        private.setEnabled(false);
        private.setToolTip(Some(&ns("Unlock private folders to move a wallpaper into a private folder")));
    }
    let flags = widgets::stack(mtm, &[&private, &hidden], false, 16.0);
    let accessory = widgets::stack(mtm, &[&field, &flags], true, 10.0);
    accessory.setAlignment(NSLayoutAttribute::Leading);
    accessory.setFrameSize(accessory.fittingSize());
    alert.setAccessoryView(Some(&accessory));
    alert.addButtonWithTitle(&ns("Create"));
    widgets::add_cancel(&alert);
    alert.window().setInitialFirstResponder(Some(&field));
    let create = move |response| {
        let name = field.stringValue().to_string().trim().to_string();
        if response != NSAlertFirstButtonReturn || name.is_empty() {
            return;
        }
        let flags = (private.state() == NSControlStateValueOn).then(|| hidden.state() == NSControlStateValueOn);
        later(move |ui, mtm| {
            // Keep the original UUID across the modal, even if the library was reordered by an IPC event.
            let folder = match app::with(|app| app.create_folder(name, item, flags)) {
                Some(Ok(folder)) => folder,
                Some(Err(response)) => {
                    super::report(&response);
                    return;
                }
                None => return,
            };
            ui.reload(mtm);
            if item.is_none() {
                ui.filter.folder = ui
                    .library
                    .folder_ids
                    .iter()
                    .position(|other| *other == folder)
                    .filter(|index| !ui.library.sealed(*index));
                ui.refresh(mtm);
            }
        });
    };
    match item {
        Some(item) => sheet_about(Subject::Item(item), &alert, create),
        None => sheet(&alert, create),
    }
}

pub const STYLE_EXTENSION: &str = "livewall-style";

const SYMBOLS: [&str; 32] = [
    "folder.fill",
    "star.fill",
    "heart.fill",
    "flame.fill",
    "leaf.fill",
    "moon.fill",
    "sun.max.fill",
    "cloud.fill",
    "sparkles",
    "bolt.fill",
    "drop.fill",
    "snowflake",
    "mountain.2.fill",
    "tree.fill",
    "pawprint.fill",
    "fish.fill",
    "gamecontroller.fill",
    "film.fill",
    "music.note",
    "photo.fill",
    "paintpalette.fill",
    "camera.fill",
    "globe.europe.africa.fill",
    "car.fill",
    "airplane",
    "house.fill",
    "person.fill",
    "eye.fill",
    "lock.fill",
    "crown.fill",
    "theatermasks.fill",
    "atom",
];
const ICONS_PER_ROW: usize = 8;
const ICON_BUTTON: f64 = 34.0;
pub const PICK_TAG: isize = 1000;
pub const PICK_RESPONSE: isize = 5000;
pub const REOPEN_RESPONSE: isize = 4000;

thread_local! {
    static PICKING: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub fn picked(tag: isize) -> Option<String> {
    let index = usize::try_from(tag.checked_sub(PICK_TAG)?).ok()?;
    return PICKING.with_borrow(|icons| icons.get(index).cloned());
}

fn icon_grid(
    mtm: MainThreadMarker,
    icons: &[String],
    first: usize,
    current: Option<&str>,
    icons_dir: &Path,
    removable: bool,
) -> Retained<NSView> {
    let target = UI.with_borrow(|ui| ui.as_ref().map(|ui| ui.actions.clone()));
    let buttons: Vec<Retained<NSButton>> = icons
        .iter()
        .enumerate()
        .filter_map(|(offset, icon)| {
            let image = crate::ui::view::icon_image(icon, icons_dir, 20.0)?;
            let button = unsafe {
                NSButton::buttonWithImage_target_action(
                    &image,
                    target.as_deref().map(|target| target as &AnyObject),
                    Some(sel!(pickIcon:)),
                    mtm,
                )
            };
            button.setTag(PICK_TAG + isize::try_from(first + offset).unwrap_or(0));
            button.setButtonType(NSButtonType::PushOnPushOff);
            button.setState(isize::from(current == Some(icon.as_str())));
            button.widthAnchor().constraintEqualToConstant(ICON_BUTTON).setActive(true);
            button.heightAnchor().constraintEqualToConstant(ICON_BUTTON).setActive(true);
            if removable {
                let menu = NSMenu::new(mtm);
                let remove = widgets::menu_item(
                    mtm,
                    "Remove Icon",
                    sel!(removeIcon:),
                    target.as_deref().map(|target| target as &AnyObject),
                    button.tag(),
                    None,
                );
                menu.addItem(&remove);
                unsafe { button.setMenu(Some(&menu)) };
            }
            return Some(button);
        })
        .collect();
    let rows: Vec<Retained<objc2_app_kit::NSStackView>> = buttons
        .chunks(ICONS_PER_ROW)
        .map(|chunk| {
            let refs: Vec<&NSView> = chunk.iter().map(|button| &****button).collect();
            return widgets::stack(mtm, &refs, false, 6.0);
        })
        .collect();
    let refs: Vec<&NSView> = rows.iter().map(|row| &***row).collect();
    let grid = widgets::stack(mtm, &refs, true, 6.0);
    grid.setAlignment(NSLayoutAttribute::Leading);
    return widgets::view(&grid);
}

pub fn icon_picker(mtm: MainThreadMarker, folder: Uuid) {
    let Some((current, mine, icons_dir)) = app::with(|app| {
        let current =
            app.library().folders.iter().find(|entry| entry.id == folder).and_then(|entry| entry.icon.clone());
        return (current, app.custom_icons(), app.paths().icons_dir());
    }) else {
        return;
    };
    let symbols: Vec<String> = SYMBOLS.iter().map(|name| format!("{}{name}", crate::model::SYMBOL_PREFIX)).collect();
    let candidates: Vec<String> = symbols.iter().chain(&mine).cloned().collect();
    PICKING.with_borrow_mut(|icons| icons.clone_from(&candidates));

    let alert = NSAlert::new(mtm);
    alert.setMessageText(&ns("Folder Icon"));
    let symbols_label = widgets::label(
        mtm,
        "Symbols",
        11.0,
        &widgets::Weight::Semibold,
        &objc2_app_kit::NSColor::secondaryLabelColor(),
    );
    let symbol_grid = icon_grid(mtm, &symbols, 0, current.as_deref(), &icons_dir, false);
    let mine_label = widgets::label(
        mtm,
        "My Icons",
        11.0,
        &widgets::Weight::Semibold,
        &objc2_app_kit::NSColor::secondaryLabelColor(),
    );
    let mine_view: Retained<NSView> = if mine.is_empty() {
        widgets::view(&widgets::label(
            mtm,
            "Add your own PNG, JPEG or HEIC images with Choose Image….",
            11.0,
            &widgets::Weight::Regular,
            &objc2_app_kit::NSColor::tertiaryLabelColor(),
        ))
    } else {
        icon_grid(mtm, &mine, symbols.len(), current.as_deref(), &icons_dir, true)
    };
    let hint = (!mine.is_empty()).then(|| {
        let count = i64::try_from(mine.len()).unwrap_or(0);
        return widgets::raw_label(
            mtm,
            &crate::i18n::trp("%ld icon(s) · right-click to remove", count, &[]),
            11.0,
            &widgets::Weight::Regular,
            &objc2_app_kit::NSColor::tertiaryLabelColor(),
        );
    });
    let mut views: Vec<&NSView> = vec![&symbols_label, &symbol_grid, &mine_label, &mine_view];
    if let Some(hint) = &hint {
        views.push(hint);
    }
    let accessory = widgets::stack(mtm, &views, true, 8.0);
    accessory.setAlignment(NSLayoutAttribute::Leading);
    accessory.setCustomSpacing_afterView(14.0, &symbol_grid);
    accessory.setFrameSize(accessory.fittingSize());
    alert.setAccessoryView(Some(&accessory));
    alert.addButtonWithTitle(&ns("Choose Image…"));
    widgets::add_cancel(&alert);
    if current.is_some() {
        alert.addButtonWithTitle(&ns("Reset"));
    }
    let response = widgets::ask(&alert);
    let choice = match response {
        code if code >= PICK_RESPONSE => PICKING.with_borrow(|icons| {
            usize::try_from(code - PICK_RESPONSE).ok().and_then(|index| icons.get(index).cloned())
        }),
        REOPEN_RESPONSE => return icon_picker(mtm, folder),
        code if code == NSAlertFirstButtonReturn => match choose_icon_image(mtm) {
            Some(Ok(icon)) => Some(icon),
            Some(Err(message)) => {
                notice(&message);
                return;
            }
            None => return,
        },
        code if code == NSAlertThirdButtonReturn => None,
        _ => return,
    };
    let request = Request::FolderIcon { id: folder.to_string(), icon: choice };
    submit(move |app| Some(app.dispatch(&request)));
}

fn choose_icon_image(mtm: MainThreadMarker) -> Option<Result<String, String>> {
    if super::staging_denied() {
        return None;
    }
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    panel.setPrompt(Some(&ns("Choose")));
    if !widgets::choose(&panel) {
        return None;
    }
    let path = panel.URL().and_then(|url| url.path())?.to_string();
    return app::with(|app| app.import_icon(Path::new(&path)));
}

pub fn save_style(mtm: MainThreadMarker) {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&ns("Save Style"));
    let field = widgets::input(mtm, "Style name", NAME_WIDTH);
    field.setStringValue(&ns("My Style"));
    alert.setAccessoryView(Some(&field));
    alert.addButtonWithTitle(&ns("Save"));
    widgets::add_cancel(&alert);
    alert.window().setInitialFirstResponder(Some(&field));
    let response = widgets::ask(&alert);
    let name = field.stringValue().to_string();
    if response != NSAlertFirstButtonReturn {
        return;
    }
    later(move |ui, _| {
        let palette = ui.look.palette();
        match crate::model::Style::new(&name, &palette.accent.to_hex(), &palette.canvas.to_hex()) {
            Ok(style) => {
                if let Some(response) = app::with(|app| app.save_style(style, &crate::ui::palette::reserved_names())) {
                    super::report(&response);
                }
            }
            // Once the window is free again: a notice looks for it.
            Err(message) => DispatchQueue::main().exec_async(move || notice(&message)),
        }
    });
}

pub fn import_style(mtm: MainThreadMarker) {
    if super::staging_denied() {
        return;
    }
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(true);
    panel.setPrompt(Some(&ns("Import")));
    panel.setMessage(Some(&ns("Choose .livewall-style or .json files")));
    if !widgets::choose(&panel) {
        return;
    }
    let urls = panel.URLs();
    let files: Vec<String> = (0..urls.count())
        .filter_map(|position| urls.objectAtIndex(position).path())
        .map(|path| path.to_string())
        .collect();
    later(move |_, _| {
        for file in files {
            let response = match std::fs::read_to_string(&file) {
                Ok(text) => app::with(|app| app.import_styles(&text, &crate::ui::palette::reserved_names())),
                Err(error) => Some(proto::Response::err(proto::ErrorCode::Invalid, error.to_string())),
            };
            if let Some(response) = response {
                crate::ui::report(&response);
            }
        }
    });
}

pub fn export_style(mtm: MainThreadMarker) {
    if super::staging_denied() {
        return;
    }
    let Some((name, palette)) = UI.with_borrow(|ui| {
        let ui = ui.as_ref()?;
        return ui.look.themes.get(ui.look.theme).map(|(name, palette)| (name.clone(), *palette));
    }) else {
        return;
    };
    let shown = tr(&name);
    let Ok(style) = crate::model::Style::new(&shown, &palette.accent.to_hex(), &palette.canvas.to_hex()) else {
        return;
    };
    let panel = NSSavePanel::savePanel(mtm);
    panel.setNameFieldStringValue(&raw(&format!("{shown}.{STYLE_EXTENSION}")));
    panel.setPrompt(Some(&ns("Export")));
    if !widgets::choose(&panel) {
        return;
    }
    let Some(path) = panel.URL().and_then(|url| url.path()) else {
        return;
    };
    if let Err(error) = std::fs::write(path.to_string(), style.export()) {
        notice(&trf("Could not export the style: %@", &[text(error.to_string())]));
    }
}

pub fn delete_style() {
    later(|ui, _| {
        if !ui.look.is_saved(ui.look.theme) {
            return;
        }
        let Some((name, _)) = ui.look.themes.get(ui.look.theme).cloned() else {
            return;
        };
        let fallback = crate::ui::palette::reserved_names()[0];
        if let Some(response) = app::with(|app| app.delete_style(&name, fallback)) {
            super::report(&response);
        }
    });
}

pub fn add_files(mtm: MainThreadMarker, directories: bool) {
    if super::staging_denied() {
        return;
    }
    let Some((window, target)) = UI.with_borrow(|slot| {
        let ui = slot.as_ref()?;
        Some((ui.window.clone(), ui.import_target()?))
    }) else {
        return;
    };
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(!directories);
    panel.setCanChooseDirectories(directories);
    panel.setAllowsMultipleSelection(true);
    panel.setPrompt(Some(&ns("Add")));
    let chosen = panel.clone();
    let block = RcBlock::new(move |response: NSModalResponse| {
        if response != NSModalResponseOK {
            return;
        }
        let urls = chosen.URLs();
        let paths: Vec<String> = (0..urls.count())
            .filter_map(|position| urls.objectAtIndex(position).path())
            .flat_map(|path| crate::import::collect(Path::new(&path.to_string())))
            .collect();
        if paths.is_empty() {
            return;
        }
        later(move |ui, _| ui.add_to(paths, target));
    });
    panel.beginSheetModalForWindow_completionHandler(&window, &block);
}

pub fn choose_file(mtm: MainThreadMarker, item: ItemId, property: &Property) {
    if super::staging_denied() {
        return;
    }
    let folder = property.control == Control::Folder;
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(!folder);
    panel.setCanChooseDirectories(folder);
    panel.setAllowsMultipleSelection(false);
    panel.setPrompt(Some(&ns("Choose")));
    panel.setMessage(Some(&raw(&property.title)));
    if !widgets::choose(&panel) {
        return;
    }
    if let Some(path) = panel.URL().and_then(|url| url.path()).map(|path| path.to_string()) {
        let name = property.name.clone();
        submit(move |app| app.set_property(item, &name, Some(path.into())).err());
    }
}

pub fn choose_scene_files(mtm: MainThreadMarker) {
    if super::staging_denied() {
        return;
    }
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(false);
    panel.setPrompt(Some(&ns("Choose")));
    panel.setMessage(Some(&ns(
        "Choose the “wallpaper_engine” folder of a Steam library, or a copy of its “assets” folder.",
    )));
    if !widgets::choose(&panel) {
        return;
    }
    let Some(folder) = panel.URL().and_then(|url| url.path()).map(|path| path.to_string()) else {
        return;
    };
    submit(move |app| Some(app.choose_scene_files(&folder)));
}

/// Browsers show an address without its beginning, and that is also how people type it.
fn link(text: &str) -> String {
    let text = text.trim();
    let whole = text.contains("://") || !text.contains('.') || text.contains(char::is_whitespace);
    return if whole { text.to_string() } else { format!("https://{text}") };
}

pub fn download_sheet(mtm: MainThreadMarker) {
    if super::staging_denied() {
        return;
    }
    if super::playlists::active() {
        notice(super::playlists::IMPORT_FIRST);
        return;
    }
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&ns("Add from Video Link"));
    alert.setInformativeText(&ns(
        "Paste a link from YouTube, Vimeo or any site yt-dlp supports. The video is downloaded into your library.",
    ));
    let field = widgets::input(mtm, "https://youtu.be/…", LINK_WIDTH);
    let quality = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
    let titles: Vec<Retained<NSString>> = QUALITIES.iter().map(|title| ns(title)).collect();
    quality.addItemsWithTitles(&NSArray::from_retained_slice(&titles));
    quality.selectItemAtIndex(DEFAULT_QUALITY);
    quality.setEnabled(false);
    let label = NSTextField::labelWithString(&ns("Quality"), mtm);
    let options = widgets::stack(mtm, &[&label, &quality], false, 8.0);
    let accessory = widgets::stack(mtm, &[&field, &options], true, 10.0);
    accessory.setAlignment(NSLayoutAttribute::Leading);
    accessory.setFrameSize(accessory.fittingSize());
    alert.setAccessoryView(Some(&accessory));
    alert.addButtonWithTitle(&ns("Download"));
    widgets::add_cancel(&alert);
    alert.window().setInitialFirstResponder(Some(&field));
    sheet(&alert, move |response| {
        let url = link(&field.stringValue().to_string());
        if response != NSAlertFirstButtonReturn || url.is_empty() {
            return;
        }
        submit(move |app| {
            app.submit(Request::Download { url, consent: false });
            return None;
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_warning_prefers_the_key_window_and_uses_standalone_when_neither_can_host_a_sheet() {
        use UpdateParent::{Library, Settings};
        assert_eq!(preferred_update_parent(Some(true), Some(false)), Some(Settings));
        assert_eq!(preferred_update_parent(Some(false), Some(true)), Some(Library));
        assert_eq!(preferred_update_parent(Some(false), Some(false)), Some(Settings));
        assert_eq!(preferred_update_parent(Some(false), None), Some(Settings));
        assert_eq!(preferred_update_parent(None, Some(false)), Some(Library));
        assert_eq!(preferred_update_parent(None, None), None);
    }

    #[test]
    fn folder_deletion_confirmation_tracks_members_and_privacy_not_their_order() {
        let mut library = crate::model::Library::default();
        let folder = library.create_folder("test".into());
        let empty = folder_deletion(&library, folder).expect("folder");
        let item = |name: &str| -> crate::model::Item {
            serde_json::from_value(serde_json::json!({"id": Uuid::new_v4(), "kind": "image", "folder": folder,
                "path": name, "title": name, "added_at": "2026-01-01T00:00:00Z"}))
            .expect("item")
        };
        library.items = vec![item("a"), item("b")];
        let populated = folder_deletion(&library, folder).expect("folder");
        assert_ne!(populated, empty);
        library.items.swap(0, 1);
        assert_eq!(folder_deletion(&library, folder), Some(populated));
        let public = folder_deletion(&library, folder).expect("folder");
        assert!(library.set_folder_flags(folder, Some(true), Some(true)));
        assert_ne!(folder_deletion(&library, folder), Some(public));
        library.folders.clear();
        assert!(folder_deletion(&library, folder).is_none());
    }

    #[test]
    fn a_link_may_be_typed_without_its_beginning() {
        assert_eq!(link(" youtu.be/abc \n"), "https://youtu.be/abc");
        assert_eq!(link("http://example.com/a.mp4"), "http://example.com/a.mp4");
        assert_eq!(link("not a link."), "not a link.");
        assert_eq!(link(""), "");
    }

    #[test]
    fn workshop_consent_preserves_the_original_download_destination() {
        let folder = Some(Uuid::nil().to_string());
        let request =
            Request::WorkshopDownload { item: "42".into(), consent: false, again: true, folder: folder.clone() };
        let Some(Request::WorkshopDownload { item, consent, again: true, folder: actual }) = agreed_request(&request)
        else {
            panic!("Workshop retry");
        };
        assert_eq!(item, "42");
        assert!(consent);
        assert_eq!(actual, folder);
    }

    #[test]
    fn errors_become_sentences() {
        assert_eq!(sentence("a style needs a name"), "A style needs a name");
        assert_eq!(sentence("эти обои сейчас конвертируются"), "Эти обои сейчас конвертируются");
        assert_eq!(sentence("“Lake” is taken"), "“Lake” is taken");
        assert_eq!(sentence(""), "");
    }
}
