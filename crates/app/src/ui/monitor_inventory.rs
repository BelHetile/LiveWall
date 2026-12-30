//! Read-only projection of the cached native display observation. No UI
//! native queries, assignment targets, renderer admission or wallpaper reads.
use std::cell::RefCell;
use std::collections::HashSet;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::sel;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSButton, NSColor, NSLayoutAttribute, NSLineBreakMode, NSStackView, NSTextField, NSView};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};

use crate::app::{PublicLiveTargetStatus, ScopedDestination};
use crate::engine::LiveTargetState;
use crate::i18n::{Arg, text, tr, trf};
use crate::platform::multi_display::{Capture, NativeRefusal};
use crate::platform::multi_display_planner::{
    self as planner, DisplayKey, DisplayObservation, Geometry, Refusal, SpaceKey, VerifiedSpaceKey,
};
use crate::ui::direct_assignment;
use crate::ui::palette::Theme;
use crate::ui::widgets::{self, Weight};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Observation {
    #[default]
    Unknown,
    Complete,
    Partial,
    PhysicalOnly(NativeRefusal),
    Refused(NativeRefusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpaceStatus {
    VerifiedCurrent,
    RuntimeDefaultOnly,
    NoActiveUserSpace,
    Unverified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Support {
    PrimaryDetected,
    SecondaryDetected,
    Refused(Refusal),
    PhysicalOnly,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Backing {
    width: u32,
    height: u32,
    scale: f64,
}

impl Backing {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn from_geometry(geometry: Geometry) -> Option<Self> {
        // The planner already verifies finite positive geometry, scale and
        // physical-pixel bounds. These are backing pixels, not EDID mode.
        geometry.pixel_count()?;
        Some(Self {
            width: (geometry.width * geometry.scale).ceil() as u32,
            height: (geometry.height * geometry.scale).ceil() as u32,
            scale: geometry.scale,
        })
    }

    fn caption(self) -> String {
        trf(
            "Backing pixels: %ld × %ld · Scale %@",
            &[Arg::Int(i64::from(self.width)), Arg::Int(i64::from(self.height)), text(format!("{:.2}×", self.scale))],
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ExpectedSpace {
    Verified(String),
    RuntimeDefaultOnly,
}

impl ExpectedSpace {
    fn matches(&self, reported: Option<&str>) -> bool {
        match self {
            Self::Verified(raw) => reported == Some(raw.as_str()),
            Self::RuntimeDefaultOnly => reported.is_none(),
        }
    }
}

// Generic revision equality allows independent deterministic tests without
// exposing or fabricating an adapter-owned TopologyRevision constructor.
#[derive(Clone, Copy)]
struct LiveReport<'a, R> {
    display: &'a str,
    space: Option<&'a str>,
    primary: bool,
    state: LiveTargetState,
    revision: Option<R>,
}

#[derive(Clone, Debug, PartialEq)]
struct Monitor {
    // Internal display identity distinguishes observations; never a label,
    // serialized UI payload, assignment ticket or native setter authority.
    key: DisplayKey,
    primary: bool,
    backing: Option<Backing>,
    desktops: Option<usize>,
    space: SpaceStatus,
    current: Option<ExpectedSpace>,
    support: Support,
    live: Option<LiveTargetState>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Inventory {
    observation: Observation,
    connected: Option<usize>,
    monitors: Vec<Monitor>,
    scoped: Vec<ScopedDestination>,
}

fn native_reason(reason: NativeRefusal) -> &'static str {
    match reason {
        NativeRefusal::DisplayUnverified => "Display identity could not be verified.",
        NativeRefusal::DisplayLimit => "Display inventory exceeds the observation limit.",
        NativeRefusal::MirroredDisplay => "Mirrored displays cannot be verified independently.",
        NativeRefusal::AsleepDisplay => "A display is asleep; inventory is unavailable.",
        NativeRefusal::InactiveDisplay => "An inactive display prevents a complete inventory.",
        NativeRefusal::LockUnverified => "Screen lock state could not be verified.",
        NativeRefusal::LockedSession => "Display inventory is unavailable while the screen is locked.",
        NativeRefusal::AuthorityUnverified => "Display session authority could not be verified.",
        NativeRefusal::TopologyUnverified => "Space topology could not be verified.",
        NativeRefusal::SnapshotChanged => "Display topology changed during observation.",
        NativeRefusal::WireInvalid | NativeRefusal::PlanInvalid => "Display inventory could not be verified.",
        NativeRefusal::EpochExhausted => "Display observation authority is unavailable.",
        NativeRefusal::Unavailable => "Display inventory is unavailable.",
    }
}

fn planner_reason(reason: Refusal) -> &'static str {
    match reason {
        Refusal::MirroredDisplay => "Mirrored displays cannot be verified independently.",
        Refusal::UnknownTopology => "Space topology could not be verified.",
        Refusal::InvalidGeometry => "Display geometry is unavailable.",
        Refusal::SpaceLimit => "Space inventory exceeds the observation limit.",
        Refusal::InvalidSpace => "Space metadata could not be verified.",
        Refusal::AmbiguousSpace => "Space identity is ambiguous.",
        Refusal::UnverifiedUserSpace => "User Space identity could not be verified.",
        Refusal::SharedSpace => "A Space identity is shared across displays.",
        Refusal::NoUserSpace => "No user desktops detected.",
    }
}

fn support_label(support: Support) -> &'static str {
    match support {
        Support::PrimaryDetected => "Primary display detected",
        Support::SecondaryDetected => "Secondary display detected",
        Support::Refused(reason) => planner_reason(reason),
        Support::PhysicalOnly => "Physical display observed; Space topology unavailable.",
    }
}

fn live_state_label(state: Option<LiveTargetState>) -> &'static str {
    match state {
        None => "Live overlay status unavailable.",
        Some(LiveTargetState::Empty) => "No playable live wallpaper.",
        Some(LiveTargetState::UnsupportedMaterial) => "Wallpaper type unsupported on this display.",
        Some(LiveTargetState::UnsupportedAssignment) => {
            "Independent playlist assignment on this display is unavailable."
        }
        Some(LiveTargetState::Waiting) => "Preparing live overlay…",
        Some(LiveTargetState::Attached) => "Live overlay attached.",
        Some(LiveTargetState::Unavailable) => "Requested live overlay unavailable.",
        Some(LiveTargetState::Protected) => "Protected wallpaper status hidden.",
    }
}

fn space_label(status: SpaceStatus) -> &'static str {
    match status {
        SpaceStatus::VerifiedCurrent => "Current user desktop verified",
        SpaceStatus::RuntimeDefaultOnly => "Current Space identity unavailable (default only)",
        SpaceStatus::NoActiveUserSpace => "No active user desktop",
        SpaceStatus::Unverified => "Space topology could not be verified.",
    }
}

impl Inventory {
    fn refused(reason: NativeRefusal) -> Self {
        Self { observation: Observation::Refused(reason), ..Self::default() }
    }

    /// Consume the cached adapter outcome. An unverified/inconsistent
    /// capture never exposes a guessed total, stale row, or attached status.
    pub(super) fn project(capture: Option<&Capture>) -> Self {
        let Some(capture) = capture else { return Self::default() };
        if let Some(reason) = capture.refusal {
            if capture.epoch.is_some() || capture.revision.is_some() || !capture.displays.is_empty() {
                return Self::refused(NativeRefusal::WireInvalid);
            }
            if reason == NativeRefusal::LockUnverified
                && let Some(single) = &capture.single_physical_display
                && single.display_number > 0
                && let Some(backing) = Backing::from_geometry(single.geometry)
            {
                return Self {
                    observation: Observation::PhysicalOnly(reason),
                    connected: Some(1),
                    monitors: vec![Monitor {
                        key: single.display.clone(),
                        primary: true,
                        backing: Some(backing),
                        desktops: None,
                        space: SpaceStatus::Unverified,
                        current: None,
                        support: Support::PhysicalOnly,
                        live: None,
                    }],
                    scoped: Vec::new(),
                };
            }
            return Self::refused(reason);
        }
        if capture.epoch.is_none() || capture.revision.is_none() {
            return Self::refused(NativeRefusal::WireInvalid);
        }
        Self::verified(&capture.displays)
    }

    /// The App supplies an atomic, privacy-redacted snapshot. Defensively
    /// join the reports again against this exact accepted topology revision,
    /// physical key, raw current Space, and primary role. No report can
    /// create a monitor, target, render claim or individual control.
    pub(super) fn project_live(capture: Option<&Capture>, reports: Option<&[PublicLiveTargetStatus]>) -> Self {
        let mut inventory = Self::project(capture);
        if let (Some(capture), Some(reports)) = (capture, reports) {
            inventory.apply_reports(
                capture.revision,
                reports.iter().map(|report| LiveReport {
                    display: &report.display,
                    space: report.space.as_deref(),
                    primary: report.primary,
                    state: report.state,
                    revision: Some(report.revision),
                }),
            );
        }
        inventory
    }

    fn apply_reports<'a, R: Copy + Eq>(
        &mut self,
        revision: Option<R>,
        reports: impl IntoIterator<Item = LiveReport<'a, R>>,
    ) {
        // Missing/stale output is unknown, never inherited from a previous
        // physical identity or rendered item. Validate all reports first.
        for monitor in &mut self.monitors {
            monitor.live = None;
        }
        let Some(revision) = revision else { return };
        if !matches!(self.observation, Observation::Complete | Observation::Partial) {
            return;
        }
        let mut matched = Vec::with_capacity(self.monitors.len());
        for report in reports {
            if report.revision != Some(revision) || matched.len() >= self.monitors.len() {
                return;
            }
            let Some(index) = self.monitors.iter().position(|monitor| monitor.key.as_str() == report.display) else {
                return;
            };
            let monitor = &self.monitors[index];
            if monitor.primary != report.primary
                || monitor.current.as_ref().is_none_or(|space| !space.matches(report.space))
                || matched.iter().any(|(previous, _)| *previous == index)
            {
                return;
            }
            matched.push((index, report.state));
        }
        for (index, state) in matched {
            self.monitors[index].live = Some(state);
        }
    }

    fn verified(displays: &[DisplayObservation]) -> Self {
        let Ok(plan) = planner::plan(displays) else { return Self::refused(NativeRefusal::PlanInvalid) };
        if displays.is_empty() || plan.primary.is_none() {
            return Self::refused(NativeRefusal::DisplayUnverified);
        }
        let mut monitors = Vec::with_capacity(displays.len());
        for display in displays {
            let Some(key) = DisplayKey::parse(&display.physical_uuid) else {
                return Self::refused(NativeRefusal::PlanInvalid);
            };
            let (support, desktops, space, current) = if let Some(reason) = plan.refusals.get(&key) {
                (Support::Refused(*reason), None, SpaceStatus::Unverified, None)
            } else {
                let surfaces: Vec<_> = plan.surfaces.values().filter(|spec| spec.key.display == key).collect();
                let active = surfaces.iter().find(|spec| spec.active).map(|spec| &spec.key.space);
                let raw = display.topology.as_ref().and_then(|topology| topology.current.raw_uuid.as_deref());
                let (space, current) = observed_current(active, raw);
                let support = if display.primary { Support::PrimaryDetected } else { Support::SecondaryDetected };
                (support, Some(surfaces.len()), space, current)
            };
            monitors.push(Monitor {
                key,
                primary: display.primary,
                backing: Backing::from_geometry(display.geometry),
                desktops,
                space,
                current,
                support,
                live: None,
            });
        }
        // Primary first, then stable physical identity; ordinals are only
        // descriptive, not target keys. Input permutation has no UI effect.
        monitors.sort_by(|a, b| (!a.primary, &a.key).cmp(&(!b.primary, &b.key)));
        Self {
            observation: if plan.refusals.is_empty() { Observation::Complete } else { Observation::Partial },
            connected: Some(monitors.len()),
            monitors,
            scoped: Vec::new(),
        }
    }

    /// Display only checked logical destinations from the same cached App
    /// observation. Never infer a saved assignment or an action from a live
    /// renderer state. A partial/refused inventory exposes no typed controls.
    pub(super) fn with_scoped(mut self, rows: Vec<ScopedDestination>) -> Self {
        if self.observation != Observation::Complete {
            return self;
        }
        let typed: Vec<_> = rows.into_iter().filter(|row| direct_assignment::display_key(row).is_some()).collect();
        let Some(first) = typed.first() else { return self };
        let mut keys = HashSet::new();
        for row in &typed {
            let Some(display) = direct_assignment::display_key(row) else { return self };
            if !direct_assignment::valid_destination(row)
                || row.ticket.observation != first.ticket.observation
                || row.ticket.assignment_revision != first.ticket.assignment_revision
                || !self
                    .monitors
                    .iter()
                    .any(|monitor| monitor.key.as_str() == display && monitor.primary == row.primary)
                || !keys.insert((display, row.space_number))
            {
                return self;
            }
        }
        self.scoped = typed;
        self
    }

    fn can_reset(&self) -> bool {
        self.scoped.iter().any(|row| direct_assignment::reset_choice(row).is_some())
    }

    pub(super) fn summary(&self) -> String {
        let count = self.connected.map_or_else(
            || tr("Display count unavailable"),
            |count| trf("Connected displays: %ld", &[Arg::Int(i64::try_from(count).unwrap_or(0))]),
        );
        trf("%@ · Live overlay status · Local Lock Preview", &[text(count)])
    }

    fn notice(&self) -> &'static str {
        match self.observation {
            Observation::Unknown => "Display inventory has not been verified.",
            Observation::Complete if !self.scoped.is_empty() => {
                "Saved direct assignments are separate from current live overlays. Choose public images or GIFs in the Library."
            }
            Observation::Complete => {
                "Detected displays and current live overlays are shown separately. Individual monitor assignments are not available."
            }
            Observation::Partial => {
                "Some display topologies could not be verified. Individual monitor assignments are not available."
            }
            Observation::PhysicalOnly(_) => "One physical display observed; Space topology unavailable.",
            Observation::Refused(reason) => native_reason(reason),
        }
    }

    fn lines(&self) -> Vec<(String, bool)> {
        let mut lines = vec![(tr("Display Inventory"), true), (tr(self.notice()), false)];
        if let Observation::PhysicalOnly(reason) = self.observation {
            lines.push((tr(native_reason(reason)), false));
        }
        if self.connected.is_some_and(|count| count > 1) && self.monitors.iter().any(|monitor| monitor.live.is_some()) {
            lines.push((tr("The multi-display live-rendering policy limits the longest artwork backing edge to 1448 pixels and disables transitions. Check each display's live overlay status below. Single-display rendering is unchanged."), false));
        }
        if !self.scoped.is_empty() {
            lines
                .push((tr("Saved legacy desktop cards below may be overridden by direct display assignments."), false));
        }
        for (index, monitor) in self.monitors.iter().enumerate() {
            let scopes: Vec<_> = self
                .scoped
                .iter()
                .filter(|row| direct_assignment::display_key(row) == Some(monitor.key.as_str()))
                .collect();
            let label = scopes.first().map_or_else(
                || {
                    if monitor.primary {
                        tr("Primary display")
                    } else {
                        trf("Display %ld", &[Arg::Int(i64::try_from(index + 1).unwrap_or(0))])
                    }
                },
                |row| direct_assignment::display_name(row),
            );
            let mut details = Vec::new();
            if let Some(backing) = monitor.backing {
                details.push(backing.caption());
            }
            if let Some(count) = monitor.desktops {
                details.push(trf("Observed user desktops: %ld", &[Arg::Int(i64::try_from(count).unwrap_or(0))]));
            }
            if monitor.space != SpaceStatus::Unverified {
                details.push(tr(space_label(monitor.space)));
            }
            details.push(tr(support_label(monitor.support)));
            if monitor.current.is_some() {
                details.push(tr(live_state_label(monitor.live)));
                if monitor.support == Support::SecondaryDetected && monitor.live.is_some() {
                    details.push(tr("Secondary live overlays support images and GIFs only."));
                }
            }
            lines.push((label, true));
            lines.push((details.join(" · "), false));
            // Bound native labels to the current desktop and display default.
            // The explicit reset menu can enumerate other visible saved overrides.
            for row in scopes.into_iter().filter(|row| row.space_number.is_none() || row.active) {
                let binding = if row.has_override { "Saved direct override" } else { "No visible direct override" };
                lines.push((trf("%@ · %@", &[text(direct_assignment::scope_name(row)), text(tr(binding))]), false));
            }
        }
        lines
    }
}

fn observed_current(active: Option<&SpaceKey>, raw: Option<&str>) -> (SpaceStatus, Option<ExpectedSpace>) {
    match active {
        Some(SpaceKey::Verified(key)) => {
            if let Some(raw) = raw.filter(|raw| VerifiedSpaceKey::parse(raw).as_ref() == Some(key)) {
                (SpaceStatus::VerifiedCurrent, Some(ExpectedSpace::Verified(raw.to_owned())))
            } else {
                (SpaceStatus::Unverified, None)
            }
        }
        Some(SpaceKey::RuntimeDefaultOnly) if raw == Some("") => {
            (SpaceStatus::RuntimeDefaultOnly, Some(ExpectedSpace::RuntimeDefaultOnly))
        }
        Some(SpaceKey::RuntimeDefaultOnly) => (SpaceStatus::Unverified, None),
        None => (SpaceStatus::NoActiveUserSpace, None),
    }
}

const INSET: CGFloat = 12.0;
const SPACING: CGFloat = 5.0;

/// Cached inventory and saved logical status inside the existing scroll
/// document. The optional reset button opens a new explicit choice menu;
/// it never stores a raw ordinal, source, native callback or setter.
pub(super) struct Panel {
    pub view: Retained<NSView>,
    stack: Retained<NSStackView>,
    labels: RefCell<Vec<Retained<NSTextField>>>,
    reset: RefCell<Option<Retained<NSButton>>>,
    lines: RefCell<Vec<(String, bool)>>,
}

impl Panel {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let stack = widgets::stack(mtm, &[], true, SPACING);
        stack.setAlignment(NSLayoutAttribute::Leading);
        stack.setEdgeInsets(widgets::insets(INSET, INSET, INSET, INSET));
        let view = widgets::surface(mtm, &stack, 14.0, &NSColor::controlBackgroundColor(), None);
        view.setHidden(true);
        Self {
            view,
            stack,
            labels: RefCell::new(Vec::new()),
            reset: RefCell::new(None),
            lines: RefCell::new(Vec::new()),
        }
    }

    pub fn clear(&self) {
        for label in self.labels.borrow_mut().drain(..) {
            self.stack.removeArrangedSubview(&label);
            label.removeFromSuperview();
        }
        if let Some(button) = self.reset.take() {
            self.stack.removeArrangedSubview(&button);
            button.removeFromSuperview();
        }
        self.lines.borrow_mut().clear();
        self.view.setHidden(true);
    }

    pub fn sync(&self, inventory: &Inventory, theme: &Theme, actions: &AnyObject) -> bool {
        widgets::retint(&self.view, &theme.chrome, None);
        let lines = inventory.lines();
        let can_reset = inventory.can_reset();
        if self.lines.borrow().as_slice() == lines.as_slice()
            && self.reset.borrow().is_some() == can_reset
            && !self.view.isHidden()
        {
            return false;
        }
        self.clear();
        let mtm = self.stack.mtm();
        for (line, heading) in &lines {
            let (size, weight, color) = if *heading {
                (12.0, Weight::Semibold, NSColor::labelColor())
            } else {
                (11.0, Weight::Regular, NSColor::secondaryLabelColor())
            };
            let label = widgets::raw_label(mtm, line, size, &weight, &color);
            label.setMaximumNumberOfLines(0);
            label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
            if let Some(cell) = label.cell() {
                cell.setWraps(true);
            }
            label.setToolTip(Some(&widgets::raw(line)));
            self.stack.addArrangedSubview(&label);
            label
                .widthAnchor()
                .constraintEqualToAnchor_constant(&self.stack.widthAnchor(), -2.0 * INSET)
                .setActive(true);
            self.labels.borrow_mut().push(label);
        }
        if can_reset {
            let button = widgets::compact(mtm, "Clear Saved Override…", Some(sel!(showScopedReset:)), Some(actions));
            self.stack.addArrangedSubview(&button);
            self.reset.replace(Some(button));
        }
        self.lines.replace(lines);
        self.view.setHidden(false);
        true
    }

    /// Called only on document layout (width or actual projection changes).
    /// Measure native wrapping labels with the available backing width.
    pub fn height(&self, width: CGFloat) -> CGFloat {
        if self.view.isHidden() {
            return 0.0;
        }
        let interior = (width - 2.0 * INSET).max(32.0);
        let labels = self.labels.borrow();
        let mut height = INSET * 2.0;
        for (index, label) in labels.iter().enumerate() {
            label.setPreferredMaxLayoutWidth(interior);
            let line = label.cell().map_or(20.0, |cell| {
                cell.cellSizeForBounds(CGRect::new(CGPoint::ZERO, CGSize::new(interior, 10_000.0))).height
            });
            height += if line.is_finite() { line.ceil().max(16.0) } else { 20.0 };
            if index != 0 {
                height += SPACING;
            }
        }
        if let Some(button) = self.reset.borrow().as_ref() {
            height += SPACING + button.fittingSize().height.max(20.0);
        }
        height
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::multi_display::SinglePhysicalDisplay;
    use crate::platform::multi_display_planner::{
        CurrentSpaceObservation, SpaceKind, SpaceObservation, TopologyObservation,
    };

    fn uuid(n: u64) -> String {
        format!("00000000-0000-4000-8000-{n:012x}")
    }

    fn screen(physical: u64, number: u32, primary: bool, space: u64) -> DisplayObservation {
        DisplayObservation {
            physical_uuid: uuid(physical),
            display_number: number,
            primary,
            mirrored: false,
            geometry: Geometry { x: 0.0, y: 0.0, width: 1280.0, height: 720.0, scale: 2.0 },
            topology: Some(TopologyObservation {
                current: CurrentSpaceObservation { raw_uuid: Some(uuid(space)), space_number: space, kind: None },
                spaces: vec![SpaceObservation {
                    raw_uuid: Some(uuid(space)),
                    space_number: space,
                    kind: SpaceKind::User,
                }],
            }),
        }
    }

    #[test]
    fn complete_inventory_is_primary_only_and_permutation_independent() {
        let first = screen(100, 1, true, 11);
        let second = screen(200, 2, false, 21);
        let inventory = Inventory::verified(&[first.clone(), second.clone()]);
        assert_eq!(inventory, Inventory::verified(&[second, first]));
        assert_eq!(inventory.connected, Some(2));
        assert_eq!(inventory.observation, Observation::Complete);
        assert_eq!(inventory.monitors[0].support, Support::PrimaryDetected);
        assert_eq!(inventory.monitors[1].support, Support::SecondaryDetected);
        assert_eq!(inventory.monitors[0].backing, Some(Backing { width: 2560, height: 1440, scale: 2.0 }));
        assert_eq!(support_label(Support::SecondaryDetected), "Secondary display detected");
    }

    #[test]
    fn primary_role_changes_without_enabling_secondary_controls() {
        let mut first = screen(100, 1, true, 11);
        let mut second = screen(200, 2, false, 21);
        let before = Inventory::verified(&[first.clone(), second.clone()]);
        first.primary = false;
        second.primary = true;
        let after = Inventory::verified(&[first, second]);
        assert_eq!(after.connected, Some(2));
        assert_eq!(before.monitors[0].key, after.monitors[1].key);
        assert_eq!(before.monitors[1].key, after.monitors[0].key);
        assert_eq!(after.monitors[0].support, Support::PrimaryDetected);
        assert_eq!(after.monitors[1].support, Support::SecondaryDetected);
    }

    #[test]
    fn planner_partial_and_fatal_observations_never_invent_supported_rows() {
        let first = screen(100, 1, true, 11);
        let mut second = screen(200, 2, false, 21);
        second.mirrored = true;
        let inventory = Inventory::verified(&[first.clone(), second]);
        assert_eq!(inventory.observation, Observation::Partial);
        assert_eq!(inventory.connected, Some(2));
        assert_eq!(inventory.monitors[1].support, Support::Refused(Refusal::MirroredDisplay));
        assert!(inventory.monitors[1].desktops.is_none());
        let fatal = Inventory::verified(&[first.clone(), first]);
        assert_eq!(fatal.observation, Observation::Refused(NativeRefusal::PlanInvalid));
        assert!(fatal.connected.is_none() && fatal.monitors.is_empty());
    }

    #[test]
    fn unknown_and_mirrored_native_refusal_have_no_guessed_display_count() {
        assert_eq!(Inventory::project(None), Inventory::default());
        let refused = Capture {
            epoch: None,
            revision: None,
            displays: Vec::new(),
            refusal: Some(NativeRefusal::MirroredDisplay),
            single_physical_display: None,
        };
        let inventory = Inventory::project(Some(&refused));
        assert_eq!(inventory.observation, Observation::Refused(NativeRefusal::MirroredDisplay));
        assert!(inventory.connected.is_none() && inventory.monitors.is_empty());
        assert_eq!(inventory.notice(), "Mirrored displays cannot be verified independently.");
    }

    #[test]
    fn exact_single_physical_witness_is_not_a_verified_space_or_renderer() {
        let single = screen(100, 1, true, 11);
        let mut capture = Capture {
            epoch: None,
            revision: None,
            displays: Vec::new(),
            refusal: Some(NativeRefusal::LockUnverified),
            single_physical_display: Some(SinglePhysicalDisplay {
                display: DisplayKey::parse(&single.physical_uuid).unwrap(),
                display_number: single.display_number,
                geometry: single.geometry,
            }),
        };
        let inventory = Inventory::project(Some(&capture));
        assert_eq!(inventory.connected, Some(1));
        assert_eq!(inventory.observation, Observation::PhysicalOnly(NativeRefusal::LockUnverified));
        assert_eq!(inventory.monitors[0].support, Support::PhysicalOnly);
        assert_eq!(inventory.monitors[0].space, SpaceStatus::Unverified);
        for reason in
            [NativeRefusal::MirroredDisplay, NativeRefusal::AuthorityUnverified, NativeRefusal::TopologyUnverified]
        {
            capture.refusal = Some(reason);
            assert!(Inventory::project(Some(&capture)).connected.is_none());
        }
    }

    #[test]
    fn all_inventory_refusal_and_support_labels_have_russian_translations() {
        use NativeRefusal::*;
        let strings = crate::i18n::table(crate::model::Language::Ru);
        for reason in [
            DisplayUnverified,
            DisplayLimit,
            MirroredDisplay,
            AsleepDisplay,
            InactiveDisplay,
            LockUnverified,
            LockedSession,
            AuthorityUnverified,
            TopologyUnverified,
            SnapshotChanged,
            WireInvalid,
            PlanInvalid,
            EpochExhausted,
            Unavailable,
        ] {
            let key = native_reason(reason);
            assert_ne!(strings.get(key), key);
        }
        for reason in [
            Refusal::MirroredDisplay,
            Refusal::UnknownTopology,
            Refusal::InvalidGeometry,
            Refusal::SpaceLimit,
            Refusal::InvalidSpace,
            Refusal::AmbiguousSpace,
            Refusal::UnverifiedUserSpace,
            Refusal::SharedSpace,
            Refusal::NoUserSpace,
        ] {
            let key = support_label(Support::Refused(reason));
            assert_ne!(strings.get(key), key);
        }
        for support in [Support::PrimaryDetected, Support::SecondaryDetected, Support::PhysicalOnly] {
            let key = support_label(support);
            assert_ne!(strings.get(key), key);
        }
        for state in [
            None,
            Some(LiveTargetState::Empty),
            Some(LiveTargetState::UnsupportedMaterial),
            Some(LiveTargetState::UnsupportedAssignment),
            Some(LiveTargetState::Waiting),
            Some(LiveTargetState::Attached),
            Some(LiveTargetState::Unavailable),
            Some(LiveTargetState::Protected),
        ] {
            let key = live_state_label(state);
            assert_ne!(strings.get(key), key);
        }
        for status in [
            SpaceStatus::VerifiedCurrent,
            SpaceStatus::RuntimeDefaultOnly,
            SpaceStatus::NoActiveUserSpace,
            SpaceStatus::Unverified,
        ] {
            let key = space_label(status);
            assert_ne!(strings.get(key), key);
        }
    }

    fn report(display: &DisplayObservation, state: LiveTargetState, revision: u64) -> LiveReport<'_, u64> {
        LiveReport {
            display: &display.physical_uuid,
            space: display.topology.as_ref().and_then(|topology| topology.current.raw_uuid.as_deref()),
            primary: display.primary,
            state,
            revision: Some(revision),
        }
    }

    fn unknown_live(inventory: &Inventory) -> bool {
        inventory.monitors.iter().all(|monitor| monitor.live.is_none())
    }

    #[test]
    fn exact_live_join_distinguishes_actual_attachment_from_secondary_unsupported() {
        let primary = screen(100, 1, true, 11);
        let secondary = screen(200, 2, false, 21);
        let mut inventory = Inventory::verified(&[secondary.clone(), primary.clone()]);
        assert!(unknown_live(&inventory));
        let before = inventory.monitors.clone();
        let first = report(&primary, LiveTargetState::Attached, 7);
        let second = report(&secondary, LiveTargetState::UnsupportedMaterial, 7);
        inventory.apply_reports(Some(7), [second, first]);
        assert_eq!(inventory.connected, Some(2));
        assert_eq!(inventory.monitors[0].live, Some(LiveTargetState::Attached));
        assert_eq!(inventory.monitors[1].live, Some(LiveTargetState::UnsupportedMaterial));
        assert_eq!(live_state_label(inventory.monitors[0].live), "Live overlay attached.");
        assert_eq!(live_state_label(inventory.monitors[1].live), "Wallpaper type unsupported on this display.");
        // Renderer output never modifies the B physical inventory.
        inventory.apply_reports(Some(7), []);
        assert_eq!(inventory.monitors, before);
    }

    #[test]
    fn missing_stale_duplicate_or_malformed_reports_clear_prior_live_status() {
        let primary = screen(100, 1, true, 11);
        // Space UUID has a letter so the case-only raw alias really differs.
        let secondary = screen(200, 2, false, 26);
        let mut inventory = Inventory::verified(&[primary.clone(), secondary.clone()]);
        let first = report(&primary, LiveTargetState::Attached, 7);
        let second = report(&secondary, LiveTargetState::Waiting, 7);
        // Missing second report is unknown, never no assignment.
        inventory.apply_reports(Some(7), [first]);
        assert_eq!(inventory.monitors[0].live, Some(LiveTargetState::Attached));
        assert!(inventory.monitors[1].live.is_none());
        let alias = secondary.topology.as_ref().unwrap().current.raw_uuid.as_ref().unwrap().to_ascii_uppercase();
        assert_ne!(second.space, Some(alias.as_str()));
        let malformed = [
            LiveReport { revision: Some(6), ..second },
            LiveReport { revision: None, ..second },
            LiveReport { display: "not-an-observed-display", ..second },
            LiveReport { space: Some(alias.as_str()), ..second },
            LiveReport { space: None, ..second },
            LiveReport { primary: true, ..second },
            first,
        ];
        for invalid in malformed {
            inventory.apply_reports(Some(7), [first, second]);
            assert_eq!(inventory.monitors[0].live, Some(LiveTargetState::Attached));
            inventory.apply_reports(Some(7), [first, invalid]);
            assert!(unknown_live(&inventory));
        }
        inventory.apply_reports(Some(7), [first, second]);
        inventory.apply_reports(None::<u64>, [first, second]);
        assert!(unknown_live(&inventory));
    }

    #[test]
    fn primary_change_and_refused_display_cannot_receive_old_live_report() {
        let mut primary = screen(100, 1, true, 11);
        let mut secondary = screen(200, 2, false, 21);
        let first = (primary.physical_uuid.clone(), primary.topology.as_ref().unwrap().current.raw_uuid.clone());
        let mut inventory = Inventory::verified(&[primary.clone(), secondary.clone()]);
        inventory.apply_reports(Some(7), [report(&primary, LiveTargetState::Attached, 7)]);
        assert_eq!(inventory.monitors[0].live, Some(LiveTargetState::Attached));
        primary.primary = false;
        secondary.primary = true;
        inventory = Inventory::verified(&[primary.clone(), secondary.clone()]);
        let stale = LiveReport {
            display: &first.0,
            space: first.1.as_deref(),
            primary: true,
            state: LiveTargetState::Attached,
            revision: Some(7),
        };
        inventory.apply_reports(Some(8), [stale]);
        assert!(unknown_live(&inventory));
        inventory.apply_reports(Some(7), [stale]);
        assert!(unknown_live(&inventory)); // even equal revision cannot repair wrong role
        secondary.mirrored = true;
        inventory = Inventory::verified(&[primary.clone(), secondary.clone()]);
        inventory.apply_reports(Some(8), [report(&secondary, LiveTargetState::Attached, 8)]);
        assert!(unknown_live(&inventory));
    }

    #[test]
    fn runtime_default_only_requires_absent_reported_space_and_protected_is_generic() {
        let mut primary = screen(100, 1, true, 11);
        let topology = primary.topology.as_mut().unwrap();
        topology.current.raw_uuid = Some(String::new());
        topology.spaces[0].raw_uuid = Some(String::new());
        let mut inventory = Inventory::verified(&[primary.clone()]);
        let raw_empty = report(&primary, LiveTargetState::Attached, 7);
        inventory.apply_reports(Some(7), [raw_empty]);
        assert!(unknown_live(&inventory));
        let protected = LiveReport { space: None, state: LiveTargetState::Protected, ..raw_empty };
        inventory.apply_reports(Some(7), [protected]);
        assert_eq!(inventory.monitors[0].live, Some(LiveTargetState::Protected));
        assert_eq!(live_state_label(inventory.monitors[0].live), "Protected wallpaper status hidden.");
        assert_eq!(inventory.monitors[0].space, SpaceStatus::RuntimeDefaultOnly);
    }

    #[test]
    fn raw_empty_space_is_explicit_runtime_default_only_not_verified_current() {
        let mut first = screen(100, 1, true, 11);
        let topology = first.topology.as_mut().unwrap();
        topology.current.raw_uuid = Some(String::new());
        topology.spaces[0].raw_uuid = Some(String::new());
        let inventory = Inventory::verified(&[first]);
        assert_eq!(inventory.connected, Some(1));
        assert_eq!(inventory.monitors[0].space, SpaceStatus::RuntimeDefaultOnly);
    }
}
