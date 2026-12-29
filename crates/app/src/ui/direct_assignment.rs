//! Explicit direct wallpaper choices. The App owns authority/source proof;
//! ordinals are labels only, and the original represented ticket is never
//! replaced with a fresh one after a delayed click or confirmation.
use std::collections::BTreeMap;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSButton, NSMenu, NSMenuItem};
use objc2_foundation::NSString;
use proto::{DirectAssignmentTarget, DirectAssignmentTicket};
use serde::{Deserialize, Serialize};

use super::{UI, dialogs, library_actions, submit, toolbar, widgets};
use crate::app::{self, ScopedDestination};
use crate::i18n::{Arg, text, tr, trf};
use crate::model::{ItemId, ItemKind};

const CHANGED: &str = "Display or assignment changed. Open the selection and try again.";
const UNAVAILABLE: &str =
    "Direct display assignments require a public playable image or GIF and verified display identity.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApplyChoice {
    pub ticket: DirectAssignmentTicket,
    pub source_revision: String,
}

impl ApplyChoice {
    pub(super) fn valid(&self) -> bool {
        self.ticket.valid_shape() && proto::direct_digest(&self.source_revision)
    }
}

fn supported_source(kind: ItemKind) -> bool {
    matches!(kind, ItemKind::Image | ItemKind::Gif)
}

pub(super) fn typed_ticket(ticket: &DirectAssignmentTicket) -> bool {
    ticket.valid_shape()
        && matches!(ticket.target, DirectAssignmentTarget::Display { .. } | DirectAssignmentTarget::DisplaySpace { .. })
}

pub(super) fn valid_destination(row: &ScopedDestination) -> bool {
    let display = row.display_number.is_some_and(|number| number > 0);
    let space = row.space_number.is_some_and(|number| number > 0);
    row.ticket.valid_shape()
        && match row.ticket.target {
            DirectAssignmentTarget::GlobalDefault | DirectAssignmentTarget::ReplaceAll => {
                row.display_number.is_none() && row.space_number.is_none()
            }
            DirectAssignmentTarget::Display { .. } => display && row.space_number.is_none(),
            DirectAssignmentTarget::DisplaySpace { .. } => display && space,
        }
}

pub(super) fn captured_choice(row: &ScopedDestination, source: Option<&str>, kind: ItemKind) -> Option<ApplyChoice> {
    let source = source.filter(|source| proto::direct_digest(source))?;
    if !supported_source(kind) || !valid_destination(row) {
        return None;
    }
    Some(ApplyChoice { ticket: row.ticket.clone(), source_revision: source.to_owned() })
}

pub(super) fn reset_choice(row: &ScopedDestination) -> Option<DirectAssignmentTicket> {
    (row.has_override && valid_destination(row) && typed_ticket(&row.ticket)).then(|| row.ticket.clone())
}

pub(super) fn requires_confirmation(ticket: &DirectAssignmentTicket) -> bool {
    matches!(ticket.target, DirectAssignmentTarget::ReplaceAll)
}

fn ordinal(number: usize) -> Arg {
    Arg::Int(i64::try_from(number).unwrap_or_default())
}

pub(super) fn display_name(row: &ScopedDestination) -> String {
    if row.primary {
        tr("Primary display")
    } else {
        trf("Display %ld", &[ordinal(row.display_number.unwrap_or_default())])
    }
}

pub(super) fn scope_name(row: &ScopedDestination) -> String {
    match row.ticket.target {
        DirectAssignmentTarget::Display { .. } => tr("Default for This Display"),
        DirectAssignmentTarget::DisplaySpace { .. } => {
            let name = trf("Desktop %ld", &[ordinal(row.space_number.unwrap_or_default())]);
            if row.active { trf("%@ · Current desktop", &[text(name)]) } else { name }
        }
        DirectAssignmentTarget::GlobalDefault => tr("Set Default Wallpaper (preserve individual overrides)"),
        DirectAssignmentTarget::ReplaceAll => tr("Replace All Saved Assignments…"),
    }
}

pub(super) fn display_key(row: &ScopedDestination) -> Option<&str> {
    match &row.ticket.target {
        DirectAssignmentTarget::Display { display } | DirectAssignmentTarget::DisplaySpace { display, .. } => {
            Some(display)
        }
        DirectAssignmentTarget::GlobalDefault | DirectAssignmentTarget::ReplaceAll => None,
    }
}

pub(super) fn destination_label(row: &ScopedDestination) -> String {
    trf("%@ · %@", &[text(display_name(row)), text(scope_name(row))])
}

fn disabled(mtm: MainThreadMarker, title: &str, explanation: &str) -> Retained<NSMenuItem> {
    let item = NSMenuItem::new(mtm);
    item.setTitle(&widgets::ns(title));
    item.setEnabled(false);
    item.setToolTip(Some(&widgets::ns(explanation)));
    item
}

/// Constructed only when the user explicitly opens the wallpaper menu;
/// source proof is captured once, not on viewport, hover or refresh.
pub(super) struct Choices {
    rows: Vec<ScopedDestination>,
    source: Option<String>,
    kind: ItemKind,
}

impl Choices {
    pub(super) fn capture(id: ItemId, kind: ItemKind) -> Self {
        let (rows, source) = app::with(|app| {
            let rows = app.direct_assignment_destinations();
            let source = if supported_source(kind) && !rows.is_empty() { app.direct_source_ticket(id) } else { None };
            (rows, source)
        })
        .unwrap_or_default();
        Self { rows, source, kind }
    }

    fn choice(&self, row: &ScopedDestination) -> Option<ApplyChoice> {
        captured_choice(row, self.source.as_deref(), self.kind)
    }

    pub(super) fn default_choice(&self) -> Option<ApplyChoice> {
        self.rows
            .iter()
            .find(|row| matches!(row.ticket.target, DirectAssignmentTarget::GlobalDefault))
            .and_then(|row| self.choice(row))
    }

    /// Do not offer a second legacy action with the same visual desktop
    /// label when the actual checked typed route is available for this item.
    pub(super) fn covers_primary_space(&self, raw: &str) -> bool {
        let Ok(raw) = uuid::Uuid::parse_str(raw) else { return false };
        self.rows.iter().any(|row| {
            row.primary
                && self.choice(row).is_some()
                && matches!(&row.ticket.target, DirectAssignmentTarget::DisplaySpace { space, .. }
                if uuid::Uuid::parse_str(space).ok() == Some(raw))
        })
    }

    pub(super) fn append(&self, mtm: MainThreadMarker, menu: &NSMenu, id: ItemId, actions: &AnyObject) {
        let mut groups = BTreeMap::<usize, (String, Retained<NSMenu>)>::new();
        for row in self.rows.iter().filter(|row| typed_ticket(&row.ticket) && valid_destination(row)) {
            let Some(number) = row.display_number else { continue };
            let Some(choice) = self.choice(row) else { continue };
            let (_, group) = groups.entry(number).or_insert_with(|| {
                let group = NSMenu::new(mtm);
                group.setAutoenablesItems(false);
                (display_name(row), group)
            });
            let entry = library_actions::menu_item(
                mtm,
                &scope_name(row),
                id,
                library_actions::Action::Direct { choice },
                actions,
            );
            let tip = if row.space_number.is_none() {
                "Sets this display's default, preserving its individual desktop overrides."
            } else {
                "Saves an assignment for this verified desktop. Current live status is shown separately."
            };
            entry.setToolTip(Some(&widgets::ns(tip)));
            group.addItem(&entry);
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        if groups.is_empty() {
            menu.addItem(&disabled(mtm, "Individual Display Assignments Unavailable", UNAVAILABLE));
        } else {
            for (_, (name, group)) in groups {
                let entry = NSMenuItem::new(mtm);
                entry.setTitle(&widgets::raw(&name));
                entry.setSubmenu(Some(&group));
                menu.addItem(&entry);
            }
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let replacement =
            self.rows.iter().find(|row| requires_confirmation(&row.ticket)).and_then(|row| self.choice(row));
        if let Some(choice) = replacement {
            let entry = library_actions::menu_item(
                mtm,
                &tr("Replace All Saved Assignments…"),
                id,
                library_actions::Action::Direct { choice },
                actions,
            );
            menu.addItem(&entry);
        } else {
            menu.addItem(&disabled(mtm, "Replace All Saved Assignments…", UNAVAILABLE));
        }
    }
}

/// Dispatch using precisely the captured source and destination revisions.
/// Replace All is never admitted without the caller's separate confirmation.
pub(super) fn apply(id: ItemId, choice: ApplyChoice, confirmed: bool) {
    if !choice.valid() || (requires_confirmation(&choice.ticket) && !confirmed) {
        dialogs::notice(CHANGED);
        return;
    }
    submit(move |app| {
        Some(app.apply_scoped_checked(Some(id), &choice.ticket, Some(&choice.source_revision), confirmed))
    });
}

pub(super) fn show_reset_menu(button: &NSButton) {
    if super::staging_denied() {
        return;
    }
    let Some(actions) = UI.with_borrow(|slot| slot.as_ref().map(|ui| ui.actions.clone())) else { return };
    let rows = app::with(|app| app.direct_assignment_destinations()).unwrap_or_default();
    let mtm = button.mtm();
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for row in &rows {
        let Some(ticket) = reset_choice(row) else { continue };
        let entry = widgets::menu_item(mtm, "", sel!(resetScopedWallpaper:), Some(&*actions), 0, None);
        entry.setTitle(&widgets::raw(&destination_label(row)));
        if let Ok(payload) = serde_json::to_string(&ticket) {
            unsafe { entry.setRepresentedObject(Some(&widgets::raw(&payload))) };
            menu.addItem(&entry);
        }
    }
    if menu.numberOfItems() == 0 {
        dialogs::notice(CHANGED);
        return;
    }
    toolbar::drop_down(button, &menu);
}

pub(super) fn reset(mtm: MainThreadMarker, sender: &NSMenuItem) {
    if super::staging_denied() {
        return;
    }
    let ticket = sender
        .representedObject()
        .and_then(|object| object.downcast::<NSString>().ok())
        .and_then(|payload| serde_json::from_str::<DirectAssignmentTicket>(&payload.to_string()).ok());
    let Some(ticket) = ticket.filter(typed_ticket) else {
        dialogs::notice(CHANGED);
        return;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&widgets::ns("Clear Saved Override?"));
    alert.setInformativeText(&widgets::ns("This display or desktop will inherit the next applicable saved assignment. The wallpaper remains in the library."));
    alert.addButtonWithTitle(&widgets::ns("Clear Override"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    dialogs::contextual_sheet(&alert, move |response| {
        if response == NSAlertFirstButtonReturn {
            let ticket = ticket.clone();
            submit(move |app| Some(app.apply_scoped_checked(None, &ticket, None, false)));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(target: DirectAssignmentTarget, display: Option<usize>, space: Option<usize>) -> ScopedDestination {
        let typed =
            matches!(target, DirectAssignmentTarget::Display { .. } | DirectAssignmentTarget::DisplaySpace { .. });
        ScopedDestination {
            ticket: DirectAssignmentTicket {
                target,
                observation: typed.then(|| "a".repeat(64)),
                assignment_revision: "00000000-0000-4000-8000-000000000001".into(),
            },
            display_number: display,
            space_number: space,
            primary: display == Some(1),
            active: typed,
            has_override: true,
        }
    }

    #[test]
    fn direct_choices_retain_exact_tokens_and_never_admit_dynamic_or_missing_source() {
        let display = "00000000-0000-4000-8000-000000000002".to_owned();
        let space = "00000000-0000-4000-8000-000000000003".to_owned();
        let row = row(DirectAssignmentTarget::DisplaySpace { display, space }, Some(2), Some(1));
        let source = "b".repeat(64);
        let choice = captured_choice(&row, Some(&source), ItemKind::Image).unwrap();
        assert_eq!(choice.ticket, row.ticket);
        assert_eq!(choice.source_revision, source);
        assert_eq!(serde_json::from_str::<ApplyChoice>(&serde_json::to_string(&choice).unwrap()).unwrap(), choice);
        assert!(captured_choice(&row, Some(&source), ItemKind::Gif).is_some());
        for kind in [ItemKind::Video, ItemKind::Scene, ItemKind::Web] {
            assert!(captured_choice(&row, Some(&source), kind).is_none());
        }
        assert!(captured_choice(&row, None, ItemKind::Image).is_none());
        assert!(captured_choice(&row, Some("bad"), ItemKind::Image).is_none());
        let mut missing = row.clone();
        missing.ticket.observation = None;
        assert!(captured_choice(&missing, Some(&source), ItemKind::Gif).is_none());
        assert!(reset_choice(&missing).is_none());
        assert!(reset_choice(&row).is_some());
        let mut hidden = row;
        hidden.has_override = false;
        assert!(reset_choice(&hidden).is_none());
    }

    #[test]
    fn global_default_and_confirmed_replace_all_are_distinct_logical_choices() {
        let default = row(DirectAssignmentTarget::GlobalDefault, None, None);
        let replace = row(DirectAssignmentTarget::ReplaceAll, None, None);
        assert!(!requires_confirmation(&default.ticket));
        assert!(requires_confirmation(&replace.ticket));
        assert!(reset_choice(&default).is_none() && reset_choice(&replace).is_none());
        let source = "c".repeat(64);
        let choice = captured_choice(&replace, Some(&source), ItemKind::Image).unwrap();
        assert_ne!(choice.ticket, captured_choice(&default, Some(&source), ItemKind::Image).unwrap().ticket);
        let mut bad = default;
        bad.ticket.observation = Some("d".repeat(64));
        assert!(captured_choice(&bad, Some(&source), ItemKind::Image).is_none());
    }
}
