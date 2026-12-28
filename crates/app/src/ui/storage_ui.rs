//! Explicit storage migration and external-reference actions. The native UI
//! only presents a plan; the backend owns filesystem authorisation and writes.
use std::cell::RefCell;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::sel;
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSButton, NSColor, NSLayoutAttribute, NSLineBreakMode, NSModalResponse,
    NSModalResponseCancel, NSModalResponseOK, NSOpenPanel, NSProgressIndicator, NSProgressIndicatorStyle, NSTextField,
    NSUserInterfaceItemIdentification, NSView, NSWindow,
};
use proto::{Request, ResponseBody};
use serde::Deserialize;

use super::{UI, dialogs, view, widgets};
use crate::app::{self, App};
use crate::i18n::{text, tr, trf};
use crate::model::{Availability, ItemId, MediaStorage};

const CHANGED: &str = "Storage state changed. Review the current plan again.";
const REFERENCE_CHANGED: &str = "The wallpaper changed or is no longer available. Try again.";
const PRIVATE_LOCKED: &str = "Unlock private folders before moving storage.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Phase {
    Idle,
    Planning,
    Ready,
    Copying,
    Cancelled,
    Failed,
    RestartRequired,
    RecoveryRequired,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Plan {
    id: String,
    parent: String,
    target: String,
    old_root: String,
    files: u64,
    bytes: u64,
    free_bytes: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Progress {
    bytes: u64,
    bytes_total: u64,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Status {
    phase: Phase,
    media_base: Option<String>,
    plan: Option<Plan>,
    progress: Option<Progress>,
    error: Option<String>,
    cancel_id: Option<String>,
}

fn details_allowed(app: &App) -> bool {
    app.is_unlocked() || !app.library().items.iter().any(|item| app.library().is_private(item))
}

fn status() -> (Status, bool) {
    app::with(|app| {
        let allowed = details_allowed(app);
        let response = app.storage_status();
        let ResponseBody::Ok { data } = response.body else { return (Status::default(), allowed) };
        let mut status: Status = serde_json::from_value(data).unwrap_or_default();
        if !allowed {
            status.plan = None;
            status.progress = None;
            status.error = None;
        }
        (status, allowed)
    })
    .unwrap_or_default()
}

fn ready(status: &Status, allowed: bool) -> Option<&Plan> {
    (status.phase == Phase::Ready && allowed).then_some(status.plan.as_ref()).flatten()
}

fn cancellable(status: &Status) -> Option<&str> {
    (matches!(status.phase, Phase::Ready | Phase::Copying))
        .then(|| status.cancel_id.as_deref().or_else(|| status.plan.as_ref().map(|plan| plan.id.as_str())))
        .flatten()
}

fn bytes(value: u64) -> String {
    trf("%@ bytes", &[text(value.to_string())])
}

fn plan_summary(plan: &Plan) -> String {
    [
        trf("New storage: %@", &[text(&plan.target)]),
        trf("Managed data: %@", &[text(bytes(plan.bytes))]),
        trf("Available space: %@", &[text(bytes(plan.free_bytes))]),
        trf("Old storage retained as a backup: %@", &[text(&plan.old_root)]),
    ]
    .join("\n")
}

fn status_text(state: &Status, allowed: bool) -> String {
    match state.phase {
        Phase::Idle => tr(if allowed {
            "Choose a destination to review the move. No files change until confirmation."
        } else {
            PRIVATE_LOCKED
        }),
        Phase::Planning => tr("Checking storage and available space…"),
        Phase::Ready => {
            ready(state, allowed).map_or_else(|| tr(if allowed { CHANGED } else { PRIVATE_LOCKED }), plan_summary)
        }
        Phase::Copying => state.progress.as_ref().filter(|_| allowed).map_or_else(
            || tr("Moving managed files…"),
            |progress| {
                trf("Moving managed files: %@ of %@", &[text(bytes(progress.bytes)), text(bytes(progress.bytes_total))])
            },
        ),
        Phase::Cancelled => tr("Storage move cancelled. Original storage is unchanged."),
        Phase::Failed => state.error.as_deref().filter(|_| allowed).map_or_else(
            || tr("Storage move failed. Original storage is retained."),
            |error| trf("Storage move failed: %@", &[text(tr(error))]),
        ),
        Phase::RestartRequired => {
            tr("Storage move completed. Quit and reopen LiveWall to finish. Old storage is retained as a backup.")
        }
        Phase::RecoveryRequired => tr(
            "Storage needs recovery. Reconnect the storage volume if disconnected and reopen LiveWall. Do not delete the old storage.",
        ),
        Phase::Unknown => tr("Storage status is unavailable."),
    }
}

pub struct Rows {
    location: Retained<NSTextField>,
    choose: Retained<NSButton>,
    message: Retained<NSTextField>,
    progress: Retained<NSProgressIndicator>,
    review: Retained<NSButton>,
    cancel: Retained<NSButton>,
    quit: Retained<NSButton>,
}

impl Rows {
    pub fn new(mtm: MainThreadMarker, location: &str, target: &AnyObject) -> Self {
        let location =
            widgets::raw_label(mtm, location, 11.0, &widgets::Weight::Regular, &NSColor::secondaryLabelColor());
        location.widthAnchor().constraintLessThanOrEqualToConstant(220.0).setActive(true);
        let message = widgets::label(mtm, "", 11.0, &widgets::Weight::Regular, &NSColor::secondaryLabelColor());
        message.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        message.setMaximumNumberOfLines(0);
        message.setPreferredMaxLayoutWidth(460.0);
        let progress = NSProgressIndicator::new(mtm);
        progress.setStyle(NSProgressIndicatorStyle::Bar);
        progress.setIndeterminate(false);
        progress.setMinValue(0.0);
        progress.setMaxValue(1.0);
        let button = |title, selector| widgets::compact(mtm, title, Some(selector), Some(target));
        Self {
            location,
            message,
            progress,
            choose: button("Change…", sel!(chooseStorage:)),
            review: button("Review & Move…", sel!(reviewStorage:)),
            cancel: button("Cancel Move", sel!(cancelStorage:)),
            quit: button("Quit LiveWall", sel!(finishStorage:)),
        }
    }

    pub fn location_control(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        widgets::view(&widgets::stack(mtm, &[&self.location, &self.choose], false, 8.0))
    }

    pub fn status_view(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        let controls = widgets::stack(mtm, &[&self.review, &self.cancel, &self.quit], false, 8.0);
        let stack = widgets::stack(mtm, &[&self.message, &self.progress, &controls], true, 6.0);
        stack.setAlignment(NSLayoutAttribute::Leading);
        stack.setEdgeInsets(widgets::insets(10.0, 12.0, 10.0, 12.0));
        self.message.trailingAnchor().constraintEqualToAnchor_constant(&stack.trailingAnchor(), -12.0).setActive(true);
        self.progress.widthAnchor().constraintEqualToConstant(180.0).setActive(true);
        stack.heightAnchor().constraintGreaterThanOrEqualToConstant(44.0).setActive(true);
        widgets::view(&stack)
    }

    #[allow(clippy::cast_precision_loss)]
    pub fn sync(&self) {
        let (state, allowed) = status();
        let location = state.media_base.as_deref().unwrap_or("—");
        self.location.setStringValue(&widgets::raw(location));
        self.location.setToolTip(Some(&widgets::raw(location)));
        let message = status_text(&state, allowed);
        self.message.setStringValue(&widgets::raw(&message));
        self.message.setToolTip(Some(&widgets::raw(&message)));
        let review = ready(&state, allowed).is_some();
        let cancel = cancellable(&state).is_some();
        let quit = matches!(state.phase, Phase::RestartRequired | Phase::RecoveryRequired);
        self.choose.setEnabled(
            allowed && matches!(state.phase, Phase::Idle | Phase::Ready | Phase::Cancelled | Phase::Failed),
        );
        self.review.setHidden(!review);
        self.review.setEnabled(review);
        self.cancel.setHidden(!cancel);
        self.cancel.setEnabled(cancel);
        self.quit.setHidden(!quit);
        self.quit.setEnabled(quit);
        let value = state
            .progress
            .as_ref()
            .filter(|progress| progress.bytes_total > 0 && state.phase == Phase::Copying)
            .map(|progress| (progress.bytes as f64 / progress.bytes_total as f64).clamp(0.0, 1.0));
        self.progress.setHidden(value.is_none());
        self.progress.setDoubleValue(value.unwrap_or_default());
    }
}

#[derive(Clone)]
struct Sheet {
    parent: Retained<NSWindow>,
    window: Retained<NSWindow>,
    reference: Option<ItemId>,
}

thread_local! {
    static SHEET: RefCell<Option<Sheet>> = const { RefCell::new(None) };
}

fn remember(parent: &NSWindow, window: &NSWindow, reference: Option<ItemId>) -> bool {
    if !parent.isVisible() || parent.isMiniaturized() || parent.attachedSheet().is_some() {
        return false;
    }
    SHEET.with_borrow_mut(|slot| {
        if slot.is_some() {
            return false;
        }
        *slot = Some(Sheet { parent: parent.retain(), window: window.retain(), reference });
        true
    })
}

fn forget(window: &NSWindow) {
    SHEET.with_borrow_mut(|slot| {
        if slot.as_ref().is_some_and(|sheet| *sheet.window == *window) {
            slot.take();
        }
    });
}

pub fn cancel_for_parent(parent: &NSWindow) {
    let sheet = SHEET.with_borrow_mut(|slot| {
        if slot.as_ref().is_some_and(|sheet| *sheet.parent == *parent) { slot.take() } else { None }
    });
    if let Some(sheet) = sheet
        && sheet.parent.attachedSheet().is_some_and(|open| open == sheet.window)
    {
        sheet.parent.endSheet_returnCode(&sheet.window, NSModalResponseCancel);
    }
}

pub fn cancel_hidden_sheets(library: &view::Library) {
    let sheet = SHEET.with_borrow_mut(|slot| {
        let hidden = slot.as_ref().is_some_and(|sheet| match sheet.reference {
            Some(id) => library.position(id).is_none(),
            None => !library.unlocked && library.has_locked,
        });
        if hidden { slot.take() } else { None }
    });
    if let Some(sheet) = sheet
        && sheet.parent.attachedSheet().is_some_and(|open| open == sheet.window)
    {
        sheet.parent.endSheet_returnCode(&sheet.window, NSModalResponseCancel);
    }
}

fn settings_window() -> Option<Retained<NSWindow>> {
    UI.with_borrow(|slot| slot.as_ref()?.settings.as_ref().map(|settings| settings.window.clone()))
}

fn library_window() -> Option<Retained<NSWindow>> {
    UI.with_borrow(|slot| slot.as_ref().map(|ui| ui.window.clone()))
}

fn same_visible_settings(parent: &NSWindow) -> bool {
    settings_window().is_some_and(|window| *window == *parent && window.isVisible())
}

fn ask(alert: &NSAlert, parent: &NSWindow, reference: Option<ItemId>, done: impl Fn(NSModalResponse) + 'static) {
    let window = alert.window();
    if !remember(parent, &window, reference) {
        return;
    }
    window.setPreventsApplicationTerminationWhenModal(false);
    let callback = RcBlock::new(move |response| {
        forget(&window);
        done(response);
    });
    alert.beginSheetModalForWindow_completionHandler(parent, Some(&callback));
}

fn choose(
    mtm: MainThreadMarker,
    parent: &NSWindow,
    reference: Option<ItemId>,
    directory: bool,
    message: &str,
    done: impl Fn(String) + 'static,
) {
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseDirectories(directory);
    panel.setCanChooseFiles(!directory);
    panel.setAllowsMultipleSelection(false);
    panel.setCanCreateDirectories(false);
    panel.setResolvesAliases(false);
    panel.setMessage(Some(&widgets::ns(message)));
    panel.setPrompt(Some(&widgets::ns("Choose")));
    if !remember(parent, &panel, reference) {
        return;
    }
    let selected = panel.clone();
    let callback = RcBlock::new(move |response: NSModalResponse| {
        forget(&selected);
        if response == NSModalResponseOK
            && let Some(path) = selected.URL().and_then(|url| url.path())
        {
            done(path.to_string());
        }
    });
    panel.beginSheetModalForWindow_completionHandler(parent, &callback);
}

fn send(request: Request) {
    app::with(|app| app.submit(request));
}

pub fn choose_storage(mtm: MainThreadMarker) {
    let (state, allowed) = status();
    let Some(parent) = settings_window() else { return };
    if !allowed || !matches!(state.phase, Phase::Idle | Phase::Ready | Phase::Cancelled | Phase::Failed) {
        return;
    }
    let original = parent.clone();
    choose(
        mtm,
        &parent,
        None,
        true,
        "Choose the parent folder. LiveWall creates a new dedicated storage folder only after confirmation.",
        move |parent| {
            let (current, allowed) = status();
            if same_visible_settings(&original)
                && allowed
                && matches!(current.phase, Phase::Idle | Phase::Ready | Phase::Cancelled | Phase::Failed)
            {
                send(Request::StoragePlan { parent });
            }
        },
    );
}

pub fn review_storage(mtm: MainThreadMarker) {
    let (state, allowed) = status();
    let Some(plan) = ready(&state, allowed).cloned() else {
        dialogs::notice(CHANGED);
        return;
    };
    let Some(parent) = settings_window() else { return };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&widgets::ns("Move LiveWall Library?"));
    let explanation = format!(
        "{}\n\n{}",
        plan_summary(&plan),
        tr("Keep the old storage as a backup. LiveWall must be reopened after the move.")
    );
    alert.setInformativeText(&widgets::raw(&explanation));
    alert.addButtonWithTitle(&widgets::ns("Move Library"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    let original = parent.clone();
    ask(&alert, &parent, None, move |response| {
        if response != NSAlertFirstButtonReturn || !same_visible_settings(&original) {
            return;
        }
        let (current, allowed) = status();
        if ready(&current, allowed) != Some(&plan) {
            dialogs::notice(CHANGED);
            return;
        }
        send(Request::StorageMigrate { plan: plan.id.clone(), consent: true });
    });
}

pub fn cancel_storage() {
    let (state, _) = status();
    if let Some(plan) = cancellable(&state) {
        send(Request::StorageCancel { plan: plan.to_owned() });
    }
}

pub fn finish_storage(mtm: MainThreadMarker) {
    let phase = status().0.phase;
    if !matches!(phase, Phase::RestartRequired | Phase::RecoveryRequired) {
        return;
    }
    let Some(parent) = settings_window() else { return };
    let original = parent.clone();
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&widgets::ns("Quit and reopen LiveWall?"));
    alert.setInformativeText(&widgets::ns(if phase == Phase::RecoveryRequired {
        "Storage needs recovery. Reconnect the storage volume if disconnected and reopen LiveWall. Do not delete the old storage."
    } else {
        "Open LiveWall again to finish moving storage. Keep the old storage as a backup."
    }));
    alert.addButtonWithTitle(&widgets::ns("Quit LiveWall"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    ask(&alert, &parent, None, move |response| {
        if response == NSAlertFirstButtonReturn && same_visible_settings(&original) && status().0.phase == phase {
            app::post(app::Event::Quit);
        }
    });
}

pub fn handle_reply(request: &Request, response: &proto::Response) -> bool {
    if !matches!(request, Request::StoragePlan { .. } | Request::StorageMigrate { .. } | Request::StorageCancel { .. })
    {
        return false;
    }
    let (_, allowed) = status();
    if let ResponseBody::Err(body) = &response.body {
        dialogs::notice(if allowed { &body.message } else { PRIVATE_LOCKED });
    }
    super::update(|ui, _| {
        if let Some(settings) = &ui.settings
            && settings.window.isVisible()
        {
            settings.sync_storage();
        }
    });
    true
}

pub fn storage_badge(item: &view::Item) -> Option<&'static str> {
    if !item.reference {
        return None;
    }
    Some(match item.availability {
        Availability::Available => "External reference",
        Availability::Unknown => "Checking original…",
        Availability::Unavailable => "Original unavailable",
    })
}

pub fn storage_buttons(mtm: MainThreadMarker, item: &view::Item, target: &AnyObject) -> Option<Retained<NSView>> {
    let badge = storage_badge(item)?;
    let label = widgets::label(mtm, badge, 11.0, &widgets::Weight::Medium, &NSColor::secondaryLabelColor());
    let make = |title, tag| {
        let button = widgets::compact(mtm, title, Some(sel!(storageReferenceAction:)), Some(target));
        button.setIdentifier(Some(&widgets::raw(&item.id.to_string())));
        button.setTag(tag);
        button
    };
    let relink = make("Relink…", 0);
    let copy = make("Make Managed Copy…", 1);
    copy.setEnabled(item.availability == Availability::Available);
    let actions = widgets::stack(mtm, &[&relink, &copy], false, 6.0);
    let stack = widgets::stack(mtm, &[&label, &actions], true, 4.0);
    stack.setAlignment(NSLayoutAttribute::Leading);
    Some(widgets::view(&stack))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Reference {
    path: String,
    storage: MediaStorage,
    availability: Availability,
}

fn reference(id: ItemId) -> Option<Reference> {
    app::with(|app| {
        app::visible_items(app.library(), app.is_unlocked())
            .into_iter()
            .find(|item| item.id == id && item.is_external())
            .map(|item| Reference { path: item.path.clone(), storage: item.storage, availability: item.availability })
    })
    .flatten()
}

pub fn reference_button(mtm: MainThreadMarker, sender: &NSButton) {
    let Some(id) = sender.identifier().and_then(|id| id.to_string().parse::<ItemId>().ok()) else { return };
    if super::library_actions::visible_index(id).is_none() {
        return;
    }
    match sender.tag() {
        0 => relink(mtm, id),
        1 => managed_copy(mtm, id, false),
        _ => {}
    }
}

pub fn relink(mtm: MainThreadMarker, id: ItemId) {
    let Some(expected) = reference(id) else {
        dialogs::notice(REFERENCE_CHANGED);
        return;
    };
    let Some(parent) = library_window() else { return };
    choose(
        mtm,
        &parent,
        Some(id),
        false,
        "Choose the original or replacement file. LiveWall never writes to the original.",
        move |path| {
            if reference(id).as_ref() != Some(&expected) {
                dialogs::notice(REFERENCE_CHANGED);
                return;
            }
            send(Request::LibraryRelink { id: id.to_string(), path });
        },
    );
}

pub fn managed_copy(mtm: MainThreadMarker, id: ItemId, private_move: bool) {
    let Some(expected) = reference(id).filter(|item| item.availability == Availability::Available) else {
        dialogs::notice(REFERENCE_CHANGED);
        return;
    };
    let Some(parent) = library_window() else { return };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&widgets::ns("Make a managed copy?"));
    let message = if private_move {
        "Make a managed copy before moving a reference into a private folder. The original remains outside LiveWall. Move the copy after it is created."
    } else {
        "Creates a managed copy in LiveWall. The original file stays where it is. This is required before editing the file or moving it into a private folder."
    };
    alert.setInformativeText(&widgets::ns(message));
    alert.addButtonWithTitle(&widgets::ns("Make Managed Copy"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    ask(&alert, &parent, Some(id), move |response| {
        if response != NSAlertFirstButtonReturn {
            return;
        }
        if reference(id).as_ref() != Some(&expected) {
            dialogs::notice(REFERENCE_CHANGED);
            return;
        }
        send(Request::LibraryMakeManaged { id: id.to_string(), consent: true });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_current_authorized_ready_plan_can_be_confirmed() {
        let status: Status = serde_json::from_value(serde_json::json!({"phase":"ready","plan":{"id":"a","parent":"/parent","target":"/parent/next","old-root":"/old","files":4,"bytes":1024,"free-bytes":2048}})).unwrap();
        assert_eq!(ready(&status, true).unwrap().id, "a");
        assert!(ready(&status, false).is_none());
        let copying = Status { phase: Phase::Copying, cancel_id: Some("opaque".into()), ..status };
        assert!(ready(&copying, true).is_none());
        assert_eq!(cancellable(&copying), Some("opaque"));
        assert!(ready(&Status::default(), true).is_none());
        assert!(cancellable(&Status::default()).is_none());
    }

    #[test]
    fn locked_storage_does_not_render_plan_progress_or_error_details() {
        let state: Status = serde_json::from_value(serde_json::json!({"phase":"ready","plan":{"id":"a","parent":"/hidden-parent","target":"/hidden-target","old-root":"/hidden-old","files":4,"bytes":654_321,"free-bytes":765_432},"progress":{"bytes":654_321,"bytes-total":765_432},"error":"hidden error detail","cancel-id":"opaque"})).unwrap();
        let visible = status_text(&state, true);
        assert!(visible.contains("/hidden-target") && visible.contains("654321"));
        assert!(!status_text(&state, false).contains("/hidden-target"));
        let copying = Status { phase: Phase::Copying, ..state };
        assert!(!status_text(&copying, false).contains("654321"));
        assert_eq!(cancellable(&copying), Some("opaque"));
        let failed = Status { phase: Phase::Failed, ..copying };
        assert!(!status_text(&failed, false).contains("hidden error detail"));
    }
}
