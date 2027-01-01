use std::cell::Cell;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{
    NSButton, NSCellImagePosition, NSColor, NSControlSize, NSFont, NSFontWeightSemibold,
    NSLayoutConstraintOrientation, NSLineBreakMode, NSScrollView, NSStackView, NSTextField,
    NSUserInterfaceLayoutOrientation, NSView, NSViewController,
};
use objc2_core_foundation::CGFloat;
use objc2_foundation::NSEdgeInsets;

use crate::i18n::tr;
use crate::ui::workshop::details::flipped;
use crate::ui::workshop::state::{Facet, Filters};
use crate::ui::workshop::target;
use crate::ui::{controls, layout, ns};

const PAD: CGFloat = 14.0;
const SECTION_GAP: CGFloat = 16.0;
const OPTION_GAP: CGFloat = 5.0;
const OPTION_INDENT: CGFloat = 4.0;
const TAG_STEP: isize = 100;
const ORDER: [Facet; 5] = [
    Facet::Type,
    Facet::Rating,
    Facet::Features,
    Facet::Genre,
    Facet::Resolution,
];

struct Group {
    facet: Facet,
    toggle: Retained<NSButton>,
    reset: Retained<NSButton>,
    options: Retained<NSStackView>,
    checks: Vec<(&'static str, Retained<NSButton>)>,
    open: Cell<bool>,
}

impl Group {
    fn show_open(&self) {
        let open = self.open.get();
        let icon = if open {
            "chevron.down"
        } else {
            "chevron.right"
        };
        self.toggle.setImage(controls::symbol(icon).as_deref());
        self.options.setHidden(!open);
    }
}

pub struct FilterSidebar {
    pub controller: Retained<NSViewController>,
    groups: Vec<Group>,
}

pub fn choice(tag: isize) -> Option<(Facet, &'static str)> {
    let facet = usize::try_from(tag / TAG_STEP)
        .ok()
        .and_then(|index| ORDER.get(index))
        .copied()?;
    let option = usize::try_from(tag % TAG_STEP).ok()?;
    let value = facet
        .sections()
        .iter()
        .flat_map(|section| section.options)
        .nth(option)?;
    return Some((facet, value));
}

pub fn facet(tag: isize) -> Option<Facet> {
    return usize::try_from(tag)
        .ok()
        .and_then(|index| ORDER.get(index))
        .copied();
}

fn vertical(mtm: MainThreadMarker, spacing: CGFloat) -> Retained<NSStackView> {
    let stack = controls::stack(mtm, &[], NSUserInterfaceLayoutOrientation::Vertical);
    stack.setSpacing(spacing);
    return stack;
}

fn caption(mtm: MainThreadMarker, text: &str) -> Retained<NSTextField> {
    let label = controls::label(mtm, text);
    label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    label.setTextColor(Some(&NSColor::secondaryLabelColor()));
    return label;
}

fn heading(mtm: MainThreadMarker, title: &str, tag: isize) -> Retained<NSButton> {
    let button = crate::ui::workshop::button(
        &ns(title),
        Some(&target(mtm)),
        Some(sel!(sectionToggled:)),
        mtm,
    );
    button.setBordered(false);
    button.setImagePosition(NSCellImagePosition::ImageLeading);
    button.setImageHugsTitle(true);
    button.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, unsafe {
        NSFontWeightSemibold
    })));
    button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    button.setTag(tag);
    return button;
}

fn group(mtm: MainThreadMarker, index: usize, facet: Facet) -> (Group, Retained<NSStackView>) {
    let tag = isize::try_from(index).unwrap_or(0);
    let toggle = heading(mtm, &tr(facet.title()), tag);
    let reset = crate::ui::workshop::button(
        &ns(&tr("Reset")),
        Some(&target(mtm)),
        Some(sel!(facetReset:)),
        mtm,
    );
    reset.setBordered(false);
    reset.setControlSize(NSControlSize::Small);
    reset.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    reset.setContentTintColor(Some(&NSColor::controlAccentColor()));
    reset.setTag(tag);
    reset.setHidden(true);
    let spacer = NSView::new(mtm);
    spacer.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    let header = controls::stack(
        mtm,
        &[&toggle, &spacer, &reset],
        NSUserInterfaceLayoutOrientation::Horizontal,
    );

    let options = vertical(mtm, OPTION_GAP);
    options.setEdgeInsets(NSEdgeInsets {
        top: 0.0,
        left: OPTION_INDENT,
        bottom: 0.0,
        right: 0.0,
    });
    let mut checks = Vec::new();
    for section in facet.sections() {
        if let Some(text) = section.heading {
            let label = caption(mtm, &tr(text));
            if let Some(last) = options.arrangedSubviews().lastObject() {
                options.setCustomSpacing_afterView(10.0, &last);
            }
            options.addArrangedSubview(&label);
        }
        for value in section.options {
            let check = unsafe {
                NSButton::checkboxWithTitle_target_action(
                    &ns(&tr(value)),
                    Some(&target(mtm)),
                    Some(sel!(filterToggled:)),
                    mtm,
                )
            };
            check.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            check.setContentCompressionResistancePriority_forOrientation(
                400.0,
                NSLayoutConstraintOrientation::Horizontal,
            );
            check.setTag(tag * TAG_STEP + isize::try_from(checks.len()).unwrap_or(0));
            options.addArrangedSubview(&check);
            checks.push((*value, check));
        }
    }

    let block = vertical(mtm, 8.0);
    block.addArrangedSubview(&header);
    block.addArrangedSubview(&options);
    for view in [&header, &options] {
        view.widthAnchor()
            .constraintEqualToAnchor(&block.widthAnchor())
            .setActive(true);
    }
    let group = Group {
        facet,
        toggle,
        reset,
        options,
        checks,
        open: Cell::new(facet != Facet::Resolution),
    };
    group.show_open();
    return (group, block);
}

impl FilterSidebar {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let stack = vertical(mtm, SECTION_GAP);
        stack.setTranslatesAutoresizingMaskIntoConstraints(false);
        let mut groups = Vec::new();
        for (index, facet) in ORDER.into_iter().enumerate() {
            let (group, block) = group(mtm, index, facet);
            stack.addArrangedSubview(&block);
            block
                .widthAnchor()
                .constraintEqualToAnchor(&stack.widthAnchor())
                .setActive(true);
            groups.push(group);
        }
        let document = flipped(mtm);
        document.setTranslatesAutoresizingMaskIntoConstraints(false);
        document.addSubview(&stack);
        layout::pin(&stack, &document, PAD);
        let scroll = NSScrollView::new(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);
        scroll.setDocumentView(Some(&document));
        let clip = scroll.contentView();
        layout::pin_horizontal(&document, &clip, 0.0);
        document
            .topAnchor()
            .constraintEqualToAnchor(&clip.topAnchor())
            .setActive(true);
        let controller = NSViewController::new(mtm);
        controller.setView(&scroll);
        return Self { controller, groups };
    }

    pub fn toggle_section(&self, tag: isize) {
        let group = usize::try_from(tag)
            .ok()
            .and_then(|index| self.groups.get(index));
        if let Some(group) = group {
            group.open.set(!group.open.get());
            group.show_open();
        }
    }

    pub fn show(&self, filters: &Filters) {
        for group in &self.groups {
            for (value, check) in &group.checks {
                check.setState(controls::state(filters.has(group.facet, value)));
            }
            group.reset.setHidden(!filters.changed(group.facet));
        }
    }
}
