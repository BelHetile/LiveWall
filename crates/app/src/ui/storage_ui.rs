//! Explicit storage migration and external-reference actions. The native UI
//! only presents a plan; the backend owns filesystem authorisation and writes.
use std::cell::{Cell, RefCell};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::sel;
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn,
    NSLayoutAttribute, NSLayoutConstraintOrientation, NSLineBreakMode, NSModalResponse, NSModalResponseCancel,
    NSModalResponseOK, NSOpenPanel, NSProgressIndicator, NSProgressIndicatorStyle, NSStackView, NSSwitch, NSTextField,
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
const DOWNGRADE: &str = "Older LiveWall versions do not understand external references or a relocated library. Do not open this upgraded library with an older version; it could modify original files. Keep a backup of the current library and media. Before downgrading, use this version to make managed copies and restore a verified compatible library.";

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
    #[serde(default)]
    missing: Vec<String>,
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
    let mut lines = vec![
        trf("New storage: %@", &[text(&plan.target)]),
        trf("Managed data: %@", &[text(bytes(plan.bytes))]),
        trf("Available space: %@", &[text(bytes(plan.free_bytes))]),
        trf("Old storage retained as a backup: %@", &[text(&plan.old_root)]),
    ];
    if !plan.missing.is_empty() {
        lines.push(trf(
            "Missing files will not be copied. Their library entries will be kept: %@",
            &[text(super::few(&plan.missing))],
        ));
    }
    lines.join("\n")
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ActionsLayout {
    None,
    ReviewCancel,
    Cancel,
    Quit,
}

fn action_layout(state: &Status, allowed: bool) -> ActionsLayout {
    if matches!(state.phase, Phase::RestartRequired | Phase::RecoveryRequired) {
        ActionsLayout::Quit
    } else if ready(state, allowed).is_some() {
        ActionsLayout::ReviewCancel
    } else if cancellable(state).is_some() {
        ActionsLayout::Cancel
    } else {
        ActionsLayout::None
    }
}

fn detach(stack: &NSStackView, view: &NSView) {
    stack.removeArrangedSubview(view);
    view.removeFromSuperview();
}

pub struct Rows {
    location: Retained<NSTextField>,
    choose: Retained<NSButton>,
    message: Retained<NSTextField>,
    progress: Retained<NSProgressIndicator>,
    review: Retained<NSButton>,
    cancel: Retained<NSButton>,
    quit: Retained<NSButton>,
    controls: Retained<NSStackView>,
    status: Retained<NSStackView>,
    layout: Cell<(ActionsLayout, bool)>,
}

impl Rows {
    pub fn new(mtm: MainThreadMarker, location: &str, target: &AnyObject) -> Self {
        let location =
            widgets::raw_label(mtm, location, 11.0, &widgets::Weight::Regular, &NSColor::secondaryLabelColor());
        location.widthAnchor().constraintLessThanOrEqualToConstant(220.0).setActive(true);
        let message = widgets::label(
            mtm,
            "Choose a destination to review the move. No files change until confirmation.",
            11.0,
            &widgets::Weight::Regular,
            &NSColor::secondaryLabelColor(),
        );
        message.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        message.setMaximumNumberOfLines(0);
        message.setPreferredMaxLayoutWidth(460.0);
        message.setContentCompressionResistancePriority_forOrientation(999.0, NSLayoutConstraintOrientation::Vertical);
        message.heightAnchor().constraintGreaterThanOrEqualToConstant(14.0).setActive(true);
        let progress = NSProgressIndicator::new(mtm);
        progress.setStyle(NSProgressIndicatorStyle::Bar);
        progress.setIndeterminate(false);
        progress.setMinValue(0.0);
        progress.setMaxValue(1.0);
        let button = |title, selector| widgets::compact(mtm, title, Some(selector), Some(target));
        let choose = button("Change…", sel!(chooseStorage:));
        let review = button("Review & Move…", sel!(reviewStorage:));
        let cancel = button("Cancel Move", sel!(cancelStorage:));
        let quit = button("Quit LiveWall", sel!(finishStorage:));
        // A live, all-hidden horizontal stack can transiently acquire negative
        // geometry as AppKit removes its spacing. Keep it detached when empty.
        let controls = widgets::stack(mtm, &[&review], false, 8.0);
        controls.heightAnchor().constraintGreaterThanOrEqualToConstant(24.0).setActive(true);
        let status = widgets::stack(mtm, &[&message], true, 6.0);
        status.setAlignment(NSLayoutAttribute::Leading);
        status.setEdgeInsets(widgets::insets(10.0, 12.0, 10.0, 12.0));
        status.setHuggingPriority_forOrientation(999.0, NSLayoutConstraintOrientation::Vertical);
        message.trailingAnchor().constraintEqualToAnchor_constant(&status.trailingAnchor(), -12.0).setActive(true);
        progress.widthAnchor().constraintEqualToConstant(180.0).setActive(true);
        progress.heightAnchor().constraintGreaterThanOrEqualToConstant(12.0).setActive(true);
        status.heightAnchor().constraintGreaterThanOrEqualToConstant(44.0).setActive(true);
        Self {
            location,
            message,
            progress,
            choose,
            review,
            cancel,
            quit,
            controls,
            status,
            layout: Cell::new((ActionsLayout::None, false)),
        }
    }

    pub fn location_control(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        widgets::view(&widgets::stack(mtm, &[&self.location, &self.choose], false, 8.0))
    }

    pub fn status_view(&self, _mtm: MainThreadMarker) -> Retained<NSView> {
        widgets::view(&self.status)
    }

    fn layout(&self, actions: ActionsLayout, progress: bool) {
        let old = self.layout.replace((actions, progress));
        if old == (actions, progress) {
            return;
        }
        if old.0 != ActionsLayout::None {
            detach(&self.status, &self.controls);
        }
        if old.1 {
            detach(&self.status, &self.progress);
        }
        for view in self.controls.arrangedSubviews().to_vec() {
            detach(&self.controls, &view);
        }
        if progress {
            self.status.addArrangedSubview(&self.progress);
        }
        let buttons: &[&NSButton] = match actions {
            ActionsLayout::None => &[],
            ActionsLayout::ReviewCancel => &[&self.review, &self.cancel],
            ActionsLayout::Cancel => &[&self.cancel],
            ActionsLayout::Quit => &[&self.quit],
        };
        for button in buttons {
            self.controls.addArrangedSubview(button);
        }
        if actions != ActionsLayout::None {
            self.status.addArrangedSubview(&self.controls);
        }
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
        let actions = action_layout(&state, allowed);
        self.choose.setEnabled(
            allowed && matches!(state.phase, Phase::Idle | Phase::Ready | Phase::Cancelled | Phase::Failed),
        );
        let value = state
            .progress
            .as_ref()
            .filter(|progress| progress.bytes_total > 0 && state.phase == Phase::Copying)
            .map(|progress| (progress.bytes as f64 / progress.bytes_total as f64).clamp(0.0, 1.0));
        self.progress.setDoubleValue(value.unwrap_or_default());
        self.layout(actions, value.is_some());
    }
}

#[derive(Clone, Copy)]
enum SheetScope {
    Plan,
    Reference(ItemId),
    NonSensitive,
}

#[derive(Clone)]
struct Sheet {
    parent: Retained<NSWindow>,
    window: Retained<NSWindow>,
    scope: SheetScope,
}

thread_local! {
    static SHEET: RefCell<Option<Sheet>> = const { RefCell::new(None) };
}

fn remember(parent: &NSWindow, window: &NSWindow, scope: SheetScope) -> bool {
    if !parent.isVisible() || parent.isMiniaturized() || parent.attachedSheet().is_some() {
        return false;
    }
    SHEET.with_borrow_mut(|slot| {
        if slot.is_some() {
            return false;
        }
        *slot = Some(Sheet { parent: parent.retain(), window: window.retain(), scope });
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
        let hidden = slot.as_ref().is_some_and(|sheet| match sheet.scope {
            SheetScope::Reference(id) => library.position(id).is_none(),
            SheetScope::Plan => !crate::app::with(|app| details_allowed(app)).unwrap_or(false),
            SheetScope::NonSensitive => false,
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

fn ask(alert: &NSAlert, parent: &NSWindow, scope: SheetScope, done: impl Fn(NSModalResponse) + 'static) {
    let window = alert.window();
    if !remember(parent, &window, scope) {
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
    scope: SheetScope,
    directory: bool,
    message: &str,
    done: impl Fn(String) + 'static,
) {
    if super::staging_denied() {
        return;
    }
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseDirectories(directory);
    panel.setCanChooseFiles(!directory);
    panel.setAllowsMultipleSelection(false);
    panel.setCanCreateDirectories(false);
    panel.setResolvesAliases(false);
    panel.setMessage(Some(&widgets::ns(message)));
    panel.setPrompt(Some(&widgets::ns("Choose")));
    if !remember(parent, &panel, scope) {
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

fn copy_warning_required(current: bool, desired: bool) -> bool {
    current && !desired
}

/// Copy mode changes future imports only. Restore the authoritative switch first;
/// opting out requires the compatibility warning and a second explicit click.
pub fn copy_mode(mtm: MainThreadMarker, sender: &NSSwitch) {
    let desired = sender.state() == NSControlStateValueOn;
    let Some((current, busy)) = app::with(|app| (app.settings().copy_added_files, app.storage_busy())) else { return };
    sender.setState(if current { NSControlStateValueOn } else { NSControlStateValueOff });
    if busy || current == desired {
        return;
    }
    let patch = |copy| Request::SettingsSet { patch: serde_json::json!({"copy_added_files":copy}) };
    if !copy_warning_required(current, desired) {
        send(patch(desired));
        return;
    }
    let Some(parent) = settings_window() else { return };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&widgets::ns("Reference files without copying?"));
    alert.setInformativeText(&widgets::ns(DOWNGRADE));
    alert.addButtonWithTitle(&widgets::ns("Enable External References"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    let original = parent.clone();
    ask(&alert, &parent, SheetScope::NonSensitive, move |response| {
        if response == NSAlertFirstButtonReturn
            && same_visible_settings(&original)
            && app::with(|app| app.settings().copy_added_files && !app.storage_busy()).unwrap_or(false)
        {
            send(patch(false));
        }
    });
}

/// Shared visible status; a pending save is not described as an I/O failure.
pub(super) fn persistence_notice(app: &App) -> (Option<&'static str>, bool) {
    persistence_notice_state(app.persistence_status(), app.storage_busy())
}

fn persistence_notice_state(state: crate::app::PersistenceStatus, busy: bool) -> (Option<&'static str>, bool) {
    let dirty = state.library_dirty || state.settings_dirty;
    let text = if let Some(error) = state.error {
        Some(error)
    } else if state.recovery_required {
        Some("Storage ownership or commit could not be verified. Close and reopen LiveWall; media has been retained.")
    } else if dirty {
        Some("Changes waiting to be saved.")
    } else {
        None
    };
    (text, dirty && !state.recovery_required && !busy)
}

pub fn choose_storage(mtm: MainThreadMarker) {
    if super::staging_denied() {
        return;
    }
    let (state, allowed) = status();
    let Some(parent) = settings_window() else { return };
    if !allowed || !matches!(state.phase, Phase::Idle | Phase::Ready | Phase::Cancelled | Phase::Failed) {
        return;
    }
    let original = parent.clone();
    choose(
        mtm,
        &parent,
        SheetScope::Plan,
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
    if super::staging_denied() {
        return;
    }
    let (state, allowed) = status();
    let Some(plan) = ready(&state, allowed).cloned() else {
        dialogs::notice(CHANGED);
        return;
    };
    let Some(parent) = settings_window() else { return };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&widgets::ns("Move LiveWall Library?"));
    let explanation = format!(
        "{}\n\n{}\n\n{}",
        plan_summary(&plan),
        tr("Keep the old storage as a backup. LiveWall must be reopened after the move."),
        tr(DOWNGRADE)
    );
    alert.setInformativeText(&widgets::raw(&explanation));
    alert.addButtonWithTitle(&widgets::ns("Move Library"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    let original = parent.clone();
    ask(&alert, &parent, SheetScope::Plan, move |response| {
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
    if super::staging_denied() {
        return;
    }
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
    ask(&alert, &parent, SheetScope::NonSensitive, move |response| {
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
    if super::staging_denied() {
        return;
    }
    let Some(expected) = reference(id) else {
        dialogs::notice(REFERENCE_CHANGED);
        return;
    };
    let Some(parent) = library_window() else { return };
    choose(
        mtm,
        &parent,
        SheetScope::Reference(id),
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
    ask(&alert, &parent, SheetScope::Reference(id), move |response| {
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
    fn recovery_warning_preserves_authoritative_reason_and_never_offers_retry() {
        let state = crate::app::PersistenceStatus {
            recovery_required: true,
            library_dirty: true,
            error: Some("privacy recovery"),
            ..Default::default()
        };
        assert_eq!(persistence_notice_state(state, false), (Some("privacy recovery"), false));
        assert_eq!(persistence_notice_state(state, true), (Some("privacy recovery"), false));
        let dirty = crate::app::PersistenceStatus { library_dirty: true, ..Default::default() };
        assert!(persistence_notice_state(dirty, false).1);
        assert!(!persistence_notice_state(dirty, true).1);
    }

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
        assert_eq!(action_layout(&Status::default(), true), ActionsLayout::None);
        assert_eq!(action_layout(&copying, false), ActionsLayout::Cancel);
        assert_eq!(
            action_layout(&Status { phase: Phase::RestartRequired, ..Status::default() }, true),
            ActionsLayout::Quit
        );
    }

    #[test]
    fn switching_to_references_requires_compatibility_confirmation() {
        assert!(copy_warning_required(true, false));
        assert!(!copy_warning_required(false, true));
        assert!(!copy_warning_required(true, true));
        assert!(!copy_warning_required(false, false));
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
