use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSControlSize, NSFont, NSLayoutConstraintOrientation, NSLineBreakMode,
    NSPopUpButton, NSStackView, NSTextField, NSUserInterfaceLayoutOrientation, NSView,
};
use objc2_core_foundation::{CGFloat, CGRect};
use objc2_foundation::NSEdgeInsets;
use proto::{WorkshopSort, WorkshopSpan, WorkshopView};

use crate::i18n::{tr, trp};
use crate::ui::workshop::state::{
    FACETS, Phase, SORTS, SPANS, State, VIEWS, sort_title, span_title, view_title,
};
use crate::ui::workshop::target;
use crate::ui::{controls, ns};

const SIDE: CGFloat = 16.0;
const EDGE: CGFloat = 7.0;

pub struct Header {
    pub view: Retained<NSStackView>,
    views: Retained<NSPopUpButton>,
    summary: Retained<NSTextField>,
    clear: Retained<NSButton>,
    sort: Retained<NSPopUpButton>,
    span: Retained<NSPopUpButton>,
}

fn popup(
    mtm: MainThreadMarker,
    titles: impl Iterator<Item = (usize, &'static str)>,
    action: Sel,
) -> Retained<NSPopUpButton> {
    let popup =
        NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
    popup.setControlSize(NSControlSize::Small);
    popup.setFont(Some(&NSFont::systemFontOfSize(
        NSFont::smallSystemFontSize(),
    )));
    if let Some(menu) = popup.menu() {
        for (index, title) in titles {
            let item = controls::menu_item(mtm, &tr(title), None, None);
            item.setTag(isize::try_from(index).unwrap_or(0));
            menu.addItem(&item);
        }
    }
    unsafe {
        popup.setTarget(Some(&target(mtm)));
        popup.setAction(Some(action));
    }
    popup.setContentCompressionResistancePriority_forOrientation(
        999.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    return popup;
}

fn choose<T: PartialEq>(popup: &NSPopUpButton, all: &[T], chosen: &T) {
    let index = all.iter().position(|value| value == chosen).unwrap_or(0);
    popup.selectItemWithTag(isize::try_from(index).unwrap_or(0));
}

fn summary(state: &State) -> String {
    let filters = &state.filters;
    let mut parts = Vec::new();
    if matches!(
        state.results.phase,
        Phase::Ready | Phase::LoadingMore | Phase::MoreFailed(_)
    ) {
        parts.push(trp(
            "%ld wallpapers",
            i64::try_from(state.results.total).unwrap_or(i64::MAX),
        ));
    }
    if !filters.text.is_empty() {
        parts.push(format!("“{}”", filters.text));
    }
    for facet in FACETS {
        if filters.changed(facet) {
            let names: Vec<String> = filters
                .picked(facet)
                .into_iter()
                .map(crate::i18n::tr)
                .collect();
            if !names.is_empty() {
                parts.push(names.join(", "));
            }
        }
    }
    return parts.join(" · ");
}

impl Header {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let views = popup(
            mtm,
            VIEWS.into_iter().map(view_title).enumerate(),
            sel!(viewPicked:),
        );
        let label = controls::label(mtm, "");
        label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        label.setContentCompressionResistancePriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let clear = crate::ui::workshop::button(
            &ns(&tr("Clear Filters")),
            Some(&target(mtm)),
            Some(sel!(clearPressed:)),
            mtm,
        );
        clear.setBordered(false);
        clear.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        clear.setContentTintColor(Some(&NSColor::controlAccentColor()));
        clear.setContentCompressionResistancePriority_forOrientation(
            999.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        clear.setHidden(true);
        let spacer = NSView::new(mtm);
        spacer.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let sort = popup(
            mtm,
            SORTS.into_iter().map(sort_title).enumerate(),
            sel!(sortPicked:),
        );
        sort.setToolTip(Some(&ns(&tr("Sort By"))));
        let span = popup(
            mtm,
            SPANS.into_iter().map(span_title).enumerate(),
            sel!(spanPicked:),
        );
        let view = controls::stack(
            mtm,
            &[&views, &label, &clear, &spacer, &sort, &span],
            NSUserInterfaceLayoutOrientation::Horizontal,
        );
        view.setSpacing(8.0);
        view.setEdgeInsets(NSEdgeInsets {
            top: EDGE,
            left: SIDE,
            bottom: EDGE,
            right: SIDE,
        });
        return Self {
            view,
            views,
            summary: label,
            clear,
            sort,
            span,
        };
    }

    pub fn show(&self, state: &State) {
        let filters = &state.filters;
        choose::<WorkshopView>(&self.views, &VIEWS, &filters.view);
        choose::<WorkshopSort>(&self.sort, &SORTS, &filters.sort);
        choose::<WorkshopSpan>(&self.span, &SPANS, &filters.span);
        let own = filters.view != WorkshopView::All;
        self.sort.setHidden(own);
        self.span
            .setHidden(own || filters.sort != WorkshopSort::Popular);
        self.clear.setHidden(!filters.narrowed());
        if state.results.phase != Phase::Loading {
            self.summary.setStringValue(&ns(&summary(state)));
        }
    }
}
