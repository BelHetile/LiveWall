//! The displays on the page of desktops: what each of them shows, and what is saved for it.
use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::sel;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSButton, NSColor, NSLayoutAttribute, NSLineBreakMode, NSStackView, NSTextField, NSView};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};

use crate::app::{PublicLiveTargetStatus, ScopedDestination};
use crate::engine::LiveTargetState;
use crate::i18n::{Arg, text, tr, trf};
use crate::platform::multi_display::DisplayObservation;
use crate::ui::direct_assignment;
use crate::ui::palette::Theme;
use crate::ui::widgets::{self, Weight};

#[derive(Clone, Debug, PartialEq)]
struct Monitor {
    display: String,
    primary: bool,
    pixels: Option<(u32, u32)>,
    /// None at all while the system does not tell them.
    desktops: usize,
    live: Option<LiveTargetState>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Inventory {
    monitors: Vec<Monitor>,
    scoped: Vec<ScopedDestination>,
}

fn state_label(state: LiveTargetState) -> &'static str {
    match state {
        LiveTargetState::Empty => "No wallpaper is chosen.",
        LiveTargetState::UnsupportedMaterial => "Only the primary display shows videos, scenes and web pages.",
        LiveTargetState::Waiting => "The wallpaper is loading…",
        LiveTargetState::Attached => "The wallpaper is shown.",
        LiveTargetState::Unavailable => "The wallpaper cannot be loaded.",
        LiveTargetState::Protected => "The wallpaper is private.",
    }
}

fn count(number: usize) -> Arg {
    Arg::Int(i64::try_from(number).unwrap_or(0))
}

impl Inventory {
    /// The displays are numbered as in the menus: the primary one first, the others in their fixed order.
    pub(super) fn new(
        displays: &[DisplayObservation],
        reports: &[PublicLiveTargetStatus],
        rows: Vec<ScopedDestination>,
    ) -> Self {
        let mut monitors: Vec<_> = displays
            .iter()
            .map(|display| {
                let name = display.physical_uuid.as_str();
                Monitor {
                    display: name.to_owned(),
                    primary: display.primary,
                    pixels: display.geometry.pixels(),
                    desktops: display.desktops().count(),
                    live: reports.iter().find(|report| report.display == name).map(|report| report.state),
                }
            })
            .collect();
        monitors.sort_by_key(|monitor| !monitor.primary);
        let of_a_display = |row: &ScopedDestination| {
            direct_assignment::display_key(row).is_some() && direct_assignment::valid_destination(row)
        };
        Self { monitors, scoped: rows.into_iter().filter(of_a_display).collect() }
    }

    fn can_reset(&self) -> bool {
        self.scoped.iter().any(|row| direct_assignment::reset_choice(row).is_some())
    }

    pub(super) fn summary(&self) -> String {
        if self.monitors.is_empty() {
            return String::new();
        }
        let desktops = self.monitors.iter().map(|monitor| monitor.desktops).sum();
        trf("Displays: %ld · Desktops: %ld", &[count(self.monitors.len()), count(desktops)])
    }

    /// Text and whether it is a heading.
    fn lines(&self) -> Vec<(String, bool)> {
        if self.monitors.is_empty() {
            return Vec::new();
        }
        let mut lines = vec![(tr("Displays"), true)];
        if !self.scoped.is_empty() {
            let hint = "To give a display or one of its desktops an image or a GIF of its own, open the menu of a wallpaper in the Library.";
            lines.push((tr(hint), false));
        }
        for (index, monitor) in self.monitors.iter().enumerate() {
            let name = if monitor.primary { tr("Primary display") } else { trf("Display %ld", &[count(index + 1)]) };
            lines.push((name, true));
            let mut details = Vec::new();
            if let Some((width, height)) = monitor.pixels {
                details.push(trf("%ld × %ld pixels", &[Arg::Int(i64::from(width)), Arg::Int(i64::from(height))]));
            }
            if monitor.desktops > 0 {
                details.push(trf("Desktops: %ld", &[count(monitor.desktops)]));
            }
            details.extend(monitor.live.map(|state| tr(state_label(state))));
            lines.push((details.join(" · "), false));
            for row in self
                .scoped
                .iter()
                .filter(|row| row.has_override && direct_assignment::display_key(row) == Some(monitor.display.as_str()))
            {
                lines.push((trf("Own wallpaper: %@", &[text(direct_assignment::scope_name(row))]), false));
            }
        }
        if self.scoped.iter().any(|row| row.has_override) {
            lines.push((tr("Own wallpapers are shown instead of the ones on the cards below."), false));
        }
        lines
    }
}
const INSET: CGFloat = 12.0;
const SPACING: CGFloat = 5.0;

/// The list above the cards of the desktops. Its button opens a menu to take saved wallpapers back.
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
        if lines.is_empty() {
            let shown = !self.view.isHidden();
            self.clear();
            return shown;
        }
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
            let button =
                widgets::compact(mtm, "Remove a Separate Wallpaper…", Some(sel!(showScopedReset:)), Some(actions));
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
    use crate::platform::multi_display::tests::screen;
    use proto::{DirectAssignmentTarget, DirectAssignmentTicket};

    fn row(display: &DisplayObservation, number: usize, space: Option<usize>, own: bool) -> ScopedDestination {
        let name = display.physical_uuid.as_str().to_owned();
        ScopedDestination {
            ticket: DirectAssignmentTicket {
                target: match space {
                    Some(_) => DirectAssignmentTarget::DisplaySpace {
                        display: name,
                        space: "00000000-0000-4000-8000-00000000000b".into(),
                    },
                    None => DirectAssignmentTarget::Display { display: name },
                },
                observation: Some("a".repeat(64)),
                assignment_revision: "00000000-0000-4000-8000-000000000001".into(),
            },
            display_number: Some(number),
            space_number: space,
            primary: display.primary,
            active: true,
            has_override: own,
        }
    }

    #[test]
    fn the_primary_display_comes_first_with_what_it_shows() {
        let displays = [screen(100, 1, false, &[11]), screen(200, 2, true, &[21, 22])];
        let report = |display: &DisplayObservation, state| PublicLiveTargetStatus {
            display: display.physical_uuid.as_str().into(),
            space: None,
            primary: display.primary,
            state,
            revision: serde_json::from_value(serde_json::json!(1)).unwrap(),
        };
        let reports = [
            report(&displays[0], LiveTargetState::UnsupportedMaterial),
            report(&displays[1], LiveTargetState::Attached),
        ];
        let inventory = Inventory::new(&displays, &reports, Vec::new());
        assert_eq!(inventory.summary(), "Displays: 2 · Desktops: 3");
        assert_eq!(
            inventory.lines(),
            [
                ("Displays", true),
                ("Primary display", true),
                ("3840 × 2160 pixels · Desktops: 2 · The wallpaper is shown.", false),
                ("Display 2", true),
                (
                    "1920 × 1080 pixels · Desktops: 1 · Only the primary display shows videos, scenes and web pages.",
                    false
                ),
            ]
            .map(|(line, heading)| (line.to_owned(), heading))
        );
        assert!(!inventory.can_reset());
        let unknown = Inventory::new(&displays, &[], Vec::new());
        assert_eq!(unknown.lines()[2].0, "3840 × 2160 pixels · Desktops: 2");
        assert!(Inventory::default().lines().is_empty() && Inventory::default().summary().is_empty());
    }

    #[test]
    fn only_wallpapers_that_were_chosen_for_a_display_are_listed() {
        let displays = [screen(100, 1, true, &[11]), screen(200, 2, false, &[21])];
        let rows = vec![
            row(&displays[0], 1, None, false),
            row(&displays[0], 1, Some(1), true),
            row(&displays[1], 2, None, true),
        ];
        let inventory = Inventory::new(&displays, &[], rows);
        let own: Vec<_> =
            inventory.lines().into_iter().filter(|(line, _)| line.starts_with("Own wallpaper:")).collect();
        assert_eq!(own.len(), 2);
        assert!(own[0].0.contains("Desktop 1") && own[1].0.contains("Default for This Display"));
        assert!(inventory.can_reset());
    }
}
