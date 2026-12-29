//! Independent exhaustive truthful presentation policy. No native UI object,
//! App, desktop read or setter is used.
use super::{Controls, Phase, controls, phase_label};

#[allow(clippy::struct_excessive_bools, reason = "independent synthetic presentation truth-table fields")]
struct Case {
    phase: Phase,
    off_toggle: bool,
    on_toggle: bool,
    apply_if_enabled: bool,
    restore_if_revision: bool,
    off_label: &'static str,
    on_label: &'static str,
}

const UNAVAILABLE: &str = "Default Screen integration is unavailable.";
const PREPARED: &str = "Confirmation required; LiveWall will revalidate the original before applying.";
const REQUESTED: &str = "Screen change requested. Awaiting system verification.";
const ACTIVE: &str = "Default Screen change verified.";
const RESTORING: &str = "Restoring the original. Awaiting system verification.";
const UNRESOLVED: &str = "Original desktop restoration is not verified. Recovery required.";

// Truth table describes independently what a person can safely do and what
// the view may claim. In particular a pending/requested state is not verified.
const CASES: [Case; 7] = [
    Case {
        phase: Phase::Unsupported,
        off_toggle: false,
        on_toggle: true,
        apply_if_enabled: false,
        restore_if_revision: false,
        off_label: UNAVAILABLE,
        on_label: UNAVAILABLE,
    },
    Case {
        phase: Phase::Idle,
        off_toggle: true,
        on_toggle: true,
        apply_if_enabled: true,
        restore_if_revision: false,
        off_label: "Default Screen integration is off.",
        on_label: "Enabled. The original desktop picture still needs verification.",
    },
    Case {
        phase: Phase::Prepared,
        off_toggle: true,
        on_toggle: true,
        apply_if_enabled: true,
        restore_if_revision: false,
        off_label: PREPARED,
        on_label: PREPARED,
    },
    Case {
        phase: Phase::Requested,
        off_toggle: false,
        on_toggle: false,
        apply_if_enabled: false,
        restore_if_revision: false,
        off_label: REQUESTED,
        on_label: REQUESTED,
    },
    Case {
        phase: Phase::Active,
        off_toggle: false,
        on_toggle: false,
        apply_if_enabled: false,
        restore_if_revision: true,
        off_label: ACTIVE,
        on_label: ACTIVE,
    },
    Case {
        phase: Phase::Restoring,
        off_toggle: false,
        on_toggle: false,
        apply_if_enabled: false,
        restore_if_revision: false,
        off_label: RESTORING,
        on_label: RESTORING,
    },
    Case {
        phase: Phase::Unresolved,
        off_toggle: false,
        on_toggle: false,
        apply_if_enabled: false,
        restore_if_revision: true,
        off_label: UNRESOLVED,
        on_label: UNRESOLVED,
    },
];

#[test]
fn every_phase_opt_in_busy_revision_projection_is_truthful_and_fail_closed() {
    for case in &CASES {
        for enabled in [false, true] {
            for busy in [false, true] {
                for revision in [false, true] {
                    let expected = Controls {
                        toggle: !busy && if enabled { case.on_toggle } else { case.off_toggle },
                        apply: !busy && enabled && case.apply_if_enabled,
                        restore: !busy && revision && case.restore_if_revision,
                    };
                    assert_eq!(controls(enabled, case.phase, busy, revision), expected);
                    assert_eq!(phase_label(enabled, case.phase), if enabled { case.on_label } else { case.off_label });
                }
            }
        }
    }
}
