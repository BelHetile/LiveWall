//! Explicit one-shot single-screen static integration. Ordinary wallpaper,
//! playlist and Lock Screen actions never enter this lane.
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSButton, NSColor, NSControlSize, NSControlStateValueOff,
    NSControlStateValueOn, NSLayoutConstraintOrientation, NSLineBreakMode, NSSwitch, NSTextField, NSView,
};
use proto::{ErrorCode, Request, Response, ResponseBody};
use serde_json::json;

use crate::app::{self, App};
use crate::engine::{StaticBaselinePhase as Phase, StaticBaselineStatus};
use crate::i18n::tr;
use crate::model::ItemId;

use super::{dialogs, library_actions, submit, widgets};
use widgets::Weight;

const CHANGED: &str = "The Default Screen selection changed. Try again.";
const UNAVAILABLE: &str = "Default Screen integration is unavailable.";
const OPT_IN_NOTE: &str = "Allow explicit single-screen static wallpaper changes only. Enabling this preference does not change the desktop. Choose a plain static background in macOS first. LiveWall will verify the current original before applying a public static wallpaper. No automatic playlist, private wallpaper, per-Space or Lock Screen integration is enabled.";
const APPLY_NOTE: &str = "Confirm that the current macOS desktop picture is your chosen plain static background. LiveWall will temporarily replace it with this public static wallpaper on the single current display. The system picture remains after quitting LiveWall until an explicit verified Restore. If identity or restoration cannot be verified, LiveWall stops changing the system picture and retains recovery information. This does not set a separate Lock Screen or other Space.";
const RESTORE_NOTE: &str = "LiveWall will restore the original only if the same screen, original source and current applied wallpaper can still be verified. If verification fails, it will retain recovery information rather than overwrite a different wallpaper.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Controls {
    toggle: bool,
    apply: bool,
    restore: bool,
}

fn controls(enabled: bool, phase: Phase, busy: bool, has_revision: bool) -> Controls {
    let no_change = matches!(phase, Phase::Idle | Phase::Prepared | Phase::Unsupported);
    Controls {
        toggle: !busy && no_change && (enabled || phase != Phase::Unsupported),
        apply: !busy && enabled && matches!(phase, Phase::Idle | Phase::Prepared),
        restore: !busy && has_revision && matches!(phase, Phase::Active | Phase::Unresolved),
    }
}

fn phase_label(enabled: bool, phase: Phase) -> &'static str {
    match phase {
        Phase::Unsupported => UNAVAILABLE,
        Phase::Idle if enabled => "Enabled. The original desktop picture still needs verification.",
        Phase::Idle => "Default Screen integration is off.",
        Phase::Prepared => "Confirmation required; LiveWall will revalidate the original before applying.",
        Phase::Requested => "Screen change requested. Awaiting system verification.",
        Phase::Active => "Default Screen change verified.",
        Phase::Restoring => "Restoring the original. Awaiting system verification.",
        Phase::Unresolved => "Original desktop restoration is not verified. Recovery required.",
    }
}

fn busy(app: &App) -> bool {
    app.mutation_busy() || crate::staging_active()
}

fn projected(app: &App) -> (bool, StaticBaselineStatus, Controls) {
    let enabled = app.settings().default_screen_static_opt_in;
    let status = app.static_baseline_status();
    let controls = controls(enabled, status.phase, busy(app), app.static_baseline_revision().is_some());
    (enabled, status, controls)
}

fn set_switch(sender: &NSSwitch, enabled: bool, actionable: bool) {
    sender.setState(if enabled { NSControlStateValueOn } else { NSControlStateValueOff });
    sender.setTag(isize::from(enabled));
    sender.setEnabled(actionable);
}

pub(super) struct Rows {
    pub opt_in: Retained<NSSwitch>,
    status: Retained<NSTextField>,
    restore: Retained<NSButton>,
}

impl Rows {
    pub fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let opt_in = NSSwitch::new(mtm);
        opt_in.setControlSize(NSControlSize::Small);
        opt_in.setEnabled(false);
        unsafe {
            opt_in.setTarget(Some(target));
            opt_in.setAction(Some(sel!(defaultScreenOptIn:)));
        }
        let status = widgets::label(mtm, UNAVAILABLE, 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        status.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        status.setMaximumNumberOfLines(0);
        status.setPreferredMaxLayoutWidth(300.0);
        status.setContentCompressionResistancePriority_forOrientation(999.0, NSLayoutConstraintOrientation::Vertical);
        let restore = widgets::compact(mtm, "Restore Original…", Some(sel!(restoreDefaultScreen:)), Some(target));
        restore.setEnabled(false);
        let rows = Self { opt_in, status, restore };
        rows.sync();
        rows
    }

    pub fn row(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        let row = widgets::stack(mtm, &[&self.status, &widgets::spacer(mtm), &self.restore], false, 8.0);
        row.setEdgeInsets(widgets::insets(8.0, 12.0, 8.0, 12.0));
        row.heightAnchor().constraintGreaterThanOrEqualToConstant(44.0).setActive(true);
        row.setHuggingPriority_forOrientation(999.0, NSLayoutConstraintOrientation::Vertical);
        widgets::view(&row)
    }

    pub fn sync(&self) {
        let Some((enabled, status, controls)) = app::with(|app| projected(app)) else {
            self.opt_in.setEnabled(false);
            self.restore.setEnabled(false);
            self.status.setStringValue(&widgets::ns(UNAVAILABLE));
            return;
        };
        set_switch(&self.opt_in, enabled, controls.toggle);
        let title = phase_label(enabled, status.phase);
        let message = status
            .reason
            .filter(|reason| *reason != title)
            .map_or_else(|| tr(title), |reason| format!("{}\n{}", tr(title), tr(reason)));
        let message = widgets::raw(&message);
        self.status.setStringValue(&message);
        self.status.setToolTip(Some(&message));
        self.restore.setEnabled(controls.restore);
        self.restore.setHidden(!matches!(status.phase, Phase::Active | Phase::Restoring | Phase::Unresolved));
    }
}

fn changed() -> Response {
    Response::err(ErrorCode::Busy, CHANGED)
}

fn set_opt_in(expected: bool, desired: bool) {
    submit(move |app| {
        let (current, _, allowed) = projected(app);
        if current != expected || !allowed.toggle {
            return Some(changed());
        }
        Some(app.dispatch(&Request::SettingsSet { patch: json!({"default_screen_static_opt_in": desired}) }))
    });
}

pub(super) fn toggle(mtm: MainThreadMarker, sender: &NSSwitch) {
    let desired = sender.state() == NSControlStateValueOn;
    let displayed = sender.tag();
    let Some((current, _, allowed)) = app::with(|app| projected(app)) else {
        sender.setEnabled(false);
        return;
    };
    set_switch(sender, current, allowed.toggle);
    if displayed != isize::from(current) || !allowed.toggle || desired == current || super::staging_denied() {
        return;
    }
    if !desired {
        set_opt_in(current, false);
        return;
    }
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&widgets::ns("Enable Default Screen Integration?"));
    alert.setInformativeText(&widgets::ns(OPT_IN_NOTE));
    alert.addButtonWithTitle(&widgets::ns("Enable Explicit Changes"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    dialogs::contextual_sheet(&alert, move |response| {
        if response == NSAlertFirstButtonReturn {
            set_opt_in(current, true);
        }
    });
}

fn can_apply_app(app: &App, id: ItemId) -> bool {
    projected(app).2.apply && app.static_baseline_target_allowed(id)
}

pub(super) fn can_apply(id: ItemId) -> bool {
    app::with(|app| can_apply_app(app, id)).unwrap_or(false)
}

pub(super) fn plan(id: ItemId) {
    if super::staging_denied() {
        return;
    }
    DispatchQueue::main().exec_async(move || {
        let response = app::with(|app| {
            if !can_apply_app(app, id) {
                return changed();
            }
            app.dispatch(&Request::StaticBaselinePlan { item: id.to_string() })
        })
        .unwrap_or_else(changed);
        let ResponseBody::Ok { data } = &response.body else {
            super::report(&response);
            return;
        };
        let Some(proof) = data
            .get("proof")
            .and_then(serde_json::Value::as_str)
            .filter(|proof| !proof.is_empty() && proof.len() <= 128)
            .map(ToOwned::to_owned)
        else {
            super::report(&changed());
            return;
        };
        if library_actions::visible_index(id).is_none() {
            super::report(&changed());
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else { return };
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&widgets::ns("Apply This Wallpaper to Default Screen?"));
        alert.setInformativeText(&widgets::ns(APPLY_NOTE));
        alert.addButtonWithTitle(&widgets::ns("Apply to Default Screen"));
        alert.addButtonWithTitle(&widgets::ns("Cancel"));
        dialogs::contextual_sheet(&alert, move |response| {
            if response != NSAlertFirstButtonReturn {
                return;
            }
            if library_actions::visible_index(id).is_none() {
                super::report(&changed());
                return;
            }
            let proof = proof.clone();
            submit(move |app| {
                Some(app.dispatch(&Request::StaticBaselineApply { item: id.to_string(), proof, consent: true }))
            });
        });
    });
}

pub(super) fn restore(mtm: MainThreadMarker) {
    if super::staging_denied() {
        return;
    }
    let Some(((_, status, allowed), Some(revision))) =
        app::with(|app| (projected(app), app.static_baseline_revision()))
    else {
        super::report(&changed());
        return;
    };
    if !allowed.restore {
        super::report(&changed());
        return;
    }
    let expected = status.phase;
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&widgets::ns("Restore Original Desktop Picture?"));
    alert.setInformativeText(&widgets::ns(RESTORE_NOTE));
    alert.addButtonWithTitle(&widgets::ns("Restore Original"));
    alert.addButtonWithTitle(&widgets::ns("Cancel"));
    dialogs::contextual_sheet(&alert, move |response| {
        if response == NSAlertFirstButtonReturn {
            submit(move |app| {
                let (_, status, allowed) = projected(app);
                if status.phase != expected || app.static_baseline_revision() != Some(revision) || !allowed.restore {
                    return Some(changed());
                }
                Some(app.dispatch(&Request::StaticBaselineRestore { consent: true }))
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_status_never_reports_requested_or_unresolved_as_verified() {
        for phase in
            [Phase::Unsupported, Phase::Idle, Phase::Prepared, Phase::Requested, Phase::Restoring, Phase::Unresolved]
        {
            assert_ne!(phase_label(true, phase), phase_label(true, Phase::Active));
        }
        for phase in [Phase::Unsupported, Phase::Requested, Phase::Active, Phase::Restoring, Phase::Unresolved] {
            assert!(!controls(true, phase, false, true).apply);
        }
        for phase in [Phase::Idle, Phase::Prepared] {
            assert!(!controls(false, phase, false, true).apply);
            assert!(controls(true, phase, false, true).apply);
        }
        assert!(controls(true, Phase::Active, false, true).restore);
        assert!(controls(true, Phase::Unresolved, false, true).restore);
        assert!(!controls(true, Phase::Active, false, false).restore);
        assert!(!controls(true, Phase::Unresolved, false, false).restore);
        assert!(!controls(true, Phase::Active, false, true).toggle);
        assert!(!controls(false, Phase::Unsupported, false, true).toggle);
        assert_eq!(controls(true, Phase::Active, true, true), Controls { toggle: false, apply: false, restore: false });
    }
}

#[cfg(test)]
#[path = "screen_integration_stress.rs"]
mod screen_integration_stress;
