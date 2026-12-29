//! Read-only projection of the cached native display observation. No UI
//! native queries, assignment targets, renderer admission or wallpaper reads.
use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSColor, NSLayoutAttribute, NSLineBreakMode, NSStackView, NSTextField, NSView};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};

use crate::i18n::{Arg, text, tr, trf};
use crate::platform::multi_display::{Capture, NativeRefusal};
use crate::platform::multi_display_planner::{
    self as planner, DisplayKey, DisplayObservation, Geometry, Refusal, SpaceKey,
};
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
    PrimaryOnly,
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

#[derive(Clone, Debug, PartialEq)]
struct Monitor {
    // Internal display identity distinguishes observations; never a label,
    // serialized UI payload, assignment ticket or native setter authority.
    key: DisplayKey,
    primary: bool,
    backing: Option<Backing>,
    desktops: Option<usize>,
    space: SpaceStatus,
    support: Support,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Inventory {
    observation: Observation,
    connected: Option<usize>,
    monitors: Vec<Monitor>,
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
        Support::PrimaryOnly => "Primary display renderer only",
        Support::SecondaryDetected => "Detected only · Secondary rendering unavailable",
        Support::Refused(reason) => planner_reason(reason),
        Support::PhysicalOnly => "Physical display observed; Space topology unavailable.",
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
                        support: Support::PhysicalOnly,
                    }],
                };
            }
            return Self::refused(reason);
        }
        if capture.epoch.is_none() || capture.revision.is_none() {
            return Self::refused(NativeRefusal::WireInvalid);
        }
        Self::verified(&capture.displays)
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
            let (support, desktops, space) = if let Some(reason) = plan.refusals.get(&key) {
                (Support::Refused(*reason), None, SpaceStatus::Unverified)
            } else {
                let surfaces: Vec<_> = plan.surfaces.values().filter(|spec| spec.key.display == key).collect();
                let space = match surfaces.iter().find(|spec| spec.active).map(|spec| &spec.key.space) {
                    Some(SpaceKey::Verified(_)) => SpaceStatus::VerifiedCurrent,
                    Some(SpaceKey::RuntimeDefaultOnly) => SpaceStatus::RuntimeDefaultOnly,
                    None => SpaceStatus::NoActiveUserSpace,
                };
                let support = if display.primary { Support::PrimaryOnly } else { Support::SecondaryDetected };
                (support, Some(surfaces.len()), space)
            };
            monitors.push(Monitor {
                key,
                primary: display.primary,
                backing: Backing::from_geometry(display.geometry),
                desktops,
                space,
                support,
            });
        }
        // Primary first, then stable physical identity; ordinals are only
        // descriptive, not target keys. Input permutation has no UI effect.
        monitors.sort_by(|a, b| (!a.primary, &a.key).cmp(&(!b.primary, &b.key)));
        Self {
            observation: if plan.refusals.is_empty() { Observation::Complete } else { Observation::Partial },
            connected: Some(monitors.len()),
            monitors,
        }
    }

    pub(super) fn summary(&self) -> String {
        let count = self.connected.map_or_else(
            || tr("Display count unavailable"),
            |count| trf("Connected displays: %ld", &[Arg::Int(i64::try_from(count).unwrap_or(0))]),
        );
        trf("Primary display only · %@ · Local Lock Preview", &[text(count)])
    }

    fn notice(&self) -> &'static str {
        match self.observation {
            Observation::Unknown => "Display inventory has not been verified.",
            Observation::Complete => {
                "Detected displays are listed for information. Rendering and assignments remain primary-display only."
            }
            Observation::Partial => {
                "Some display topologies could not be verified. No secondary display assignments are enabled."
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
        for (index, monitor) in self.monitors.iter().enumerate() {
            let label = if monitor.primary {
                tr("Primary display")
            } else {
                trf("Display %ld", &[Arg::Int(i64::try_from(index + 1).unwrap_or(0))])
            };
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
            lines.push((label, true));
            lines.push((details.join(" · "), false));
        }
        lines
    }
}

const INSET: CGFloat = 12.0;
const SPACING: CGFloat = 5.0;

/// One noninteractive text panel inside the existing scroll document. It
/// retains no thumbnail, display callback, or destination action.
pub(super) struct Panel {
    pub view: Retained<NSView>,
    stack: Retained<NSStackView>,
    labels: RefCell<Vec<Retained<NSTextField>>>,
    lines: RefCell<Vec<(String, bool)>>,
}

impl Panel {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let stack = widgets::stack(mtm, &[], true, SPACING);
        stack.setAlignment(NSLayoutAttribute::Leading);
        stack.setEdgeInsets(widgets::insets(INSET, INSET, INSET, INSET));
        let view = widgets::surface(mtm, &stack, 14.0, &NSColor::controlBackgroundColor(), None);
        view.setHidden(true);
        Self { view, stack, labels: RefCell::new(Vec::new()), lines: RefCell::new(Vec::new()) }
    }

    pub fn clear(&self) {
        for label in self.labels.borrow_mut().drain(..) {
            self.stack.removeArrangedSubview(&label);
            label.removeFromSuperview();
        }
        self.lines.borrow_mut().clear();
        self.view.setHidden(true);
    }

    pub fn sync(&self, inventory: &Inventory, theme: &Theme) -> bool {
        widgets::retint(&self.view, &theme.chrome, None);
        let lines = inventory.lines();
        if self.lines.borrow().as_slice() == lines.as_slice() && !self.view.isHidden() {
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
        assert_eq!(inventory.monitors[0].support, Support::PrimaryOnly);
        assert_eq!(inventory.monitors[1].support, Support::SecondaryDetected);
        assert_eq!(inventory.monitors[0].backing, Some(Backing { width: 2560, height: 1440, scale: 2.0 }));
        assert_eq!(support_label(Support::SecondaryDetected), "Detected only · Secondary rendering unavailable");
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
        assert_eq!(after.monitors[0].support, Support::PrimaryOnly);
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
        for support in [Support::PrimaryOnly, Support::SecondaryDetected, Support::PhysicalOnly] {
            let key = support_label(support);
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
