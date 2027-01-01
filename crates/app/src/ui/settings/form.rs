use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, Message, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSControl, NSFont, NSGridCell, NSGridCellPlacement, NSGridRowAlignment,
    NSGridView, NSPopUpButton, NSSlider, NSStackView, NSTabViewItem, NSTextField,
    NSUserInterfaceLayoutOrientation, NSView, NSViewController,
};
use objc2_core_foundation::{CGFloat, CGRect};
use objc2_foundation::{NSArray, NSEdgeInsets, NSString};

use crate::i18n::tr;
use crate::ui::controls::{self, control, value_field, view};
use crate::ui::recorder::Recorder;
use crate::ui::{layout, ns};

use super::{CHECKBOX_INDENT, INSET, NOTE_WIDTH, SECTION_GAP};

pub(in crate::ui) struct Builder<T> {
    pub(in crate::ui) mtm: MainThreadMarker,
    pub(in crate::ui) target: Retained<T>,
    pub(in crate::ui) checks: Vec<Retained<NSButton>>,
    pub(in crate::ui) popups: Vec<Retained<NSPopUpButton>>,
    pub(in crate::ui) knobs: Vec<(Retained<NSSlider>, Retained<NSTextField>)>,
    pub(in crate::ui) groups: Vec<(isize, Vec<Retained<NSControl>>)>,
    pub(in crate::ui) recorders: Vec<Retained<Recorder>>,
}

impl<T: Message + AsRef<AnyObject>> Builder<T> {
    pub(in crate::ui) fn new(mtm: MainThreadMarker, target: Retained<T>) -> Self {
        return Self {
            mtm,
            target,
            checks: Vec::new(),
            popups: Vec::new(),
            knobs: Vec::new(),
            groups: Vec::new(),
            recorders: Vec::new(),
        };
    }

    pub(in crate::ui) fn check(&mut self, title: &str, tag: isize) -> Retained<NSButton> {
        let button = unsafe {
            NSButton::checkboxWithTitle_target_action(
                &ns(title),
                Some((*self.target).as_ref()),
                Some(sel!(toggle:)),
                self.mtm,
            )
        };
        button.setTag(tag);
        self.checks.push(button.clone());
        return button;
    }

    pub(in crate::ui) fn choice(
        &mut self,
        items: &[String],
        tag: isize,
    ) -> Retained<NSPopUpButton> {
        let popup = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(self.mtm),
            CGRect::ZERO,
            false,
        );
        let titles: Vec<Retained<NSString>> = items.iter().map(|title| ns(title)).collect();
        popup.addItemsWithTitles(&NSArray::from_retained_slice(&titles));
        popup.setTag(tag);
        unsafe {
            popup.setTarget(Some((*self.target).as_ref()));
            popup.setAction(Some(sel!(choose:)));
        }
        self.popups.push(popup.clone());
        return popup;
    }

    pub(in crate::ui) fn knob(
        &mut self,
        min: f64,
        max: f64,
        suffix: &str,
        tag: isize,
    ) -> (Retained<NSView>, Vec<Retained<NSControl>>) {
        let slider = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                min,
                min,
                max,
                Some((*self.target).as_ref()),
                Some(sel!(slide:)),
                self.mtm,
            )
        };
        slider.setTag(tag);
        layout::fixed_width(&slider, controls::SLIDER_WIDTH);
        let field = value_field(self.mtm, "", suffix, 0);
        field.setTag(tag);
        unsafe {
            field.setTarget(Some((*self.target).as_ref()));
            field.setAction(Some(sel!(typed:)));
        }
        let controls = vec![control(&slider), control(&field)];
        self.knobs.push((slider.clone(), field.clone()));
        return (row(self.mtm, &[&slider, &field]), controls);
    }

    pub(in crate::ui) fn group(&mut self, tag: isize, controls: Vec<Retained<NSControl>>) {
        self.groups.push((tag, controls));
    }
}

pub(in crate::ui) struct Form {
    grid: Retained<NSGridView>,
    sections: usize,
}

impl Form {
    pub(in crate::ui) fn new(mtm: MainThreadMarker) -> Self {
        let grid = NSGridView::new(mtm);
        grid.setRowAlignment(NSGridRowAlignment::FirstBaseline);
        grid.setColumnSpacing(8.0);
        grid.setRowSpacing(8.0);
        return Self { grid, sections: 0 };
    }

    fn add(&mut self, title: Option<&str>, control: &NSView) {
        let mtm = self.grid.mtm();
        let label: Retained<NSView> = match title {
            Some(title) => view(&NSTextField::labelWithString(
                &ns(&format!("{title}:")),
                mtm,
            )),
            None => NSGridCell::emptyContentView(mtm),
        };
        let views: [&NSView; 2] = [&label, control];
        self.grid.addRowWithViews(&NSArray::from_slice(&views));
    }

    fn last_row_padding(&self, padding: CGFloat) {
        self.grid
            .rowAtIndex(self.grid.numberOfRows() - 1)
            .setTopPadding(padding);
    }

    pub(in crate::ui) fn section(&mut self, title: &str, control: &NSView) {
        self.add(Some(title), control);
        if self.sections > 0 {
            self.last_row_padding(SECTION_GAP);
        }
        self.sections += 1;
    }

    pub(in crate::ui) fn line(&mut self, title: &str, control: &NSView) {
        self.add(Some(title), control);
    }

    pub(in crate::ui) fn row(&mut self, control: &NSView) {
        self.add(None, control);
    }

    pub(in crate::ui) fn indented(&mut self, control: &NSView) {
        self.row(&inset(self.grid.mtm(), control, CHECKBOX_INDENT));
    }

    pub(in crate::ui) fn note(&mut self, text: &str, indent: CGFloat) {
        let mtm = self.grid.mtm();
        let label = NSTextField::wrappingLabelWithString(&ns(text), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(
            NSFont::smallSystemFontSize(),
        )));
        label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        label.setPreferredMaxLayoutWidth(NOTE_WIDTH);
        layout::fixed_width(&label, label.fittingSize().width.ceil());
        self.row(&inset(mtm, &label, indent));
        self.last_row_padding(-4.0);
    }

    pub(in crate::ui) fn view(self) -> Retained<NSGridView> {
        if self.grid.numberOfColumns() > 0 {
            self.grid
                .columnAtIndex(0)
                .setXPlacement(NSGridCellPlacement::Trailing);
        }
        self.grid
            .setTranslatesAutoresizingMaskIntoConstraints(false);
        return self.grid;
    }

    pub(in crate::ui) fn page(self, title: &str, symbol: &str) -> Retained<NSTabViewItem> {
        let mtm = self.grid.mtm();
        let grid = self.view();
        let root = NSView::new(mtm);
        root.addSubview(&grid);
        layout::pin(&grid, &root, INSET);
        let controller = NSViewController::new(mtm);
        controller.setView(&root);
        controller.setTitle(Some(&ns(title)));
        let item = NSTabViewItem::tabViewItemWithViewController(&controller);
        item.setLabel(&ns(title));
        item.setImage(controls::symbol(symbol).as_deref());
        return item;
    }
}

fn inset(mtm: MainThreadMarker, view: &NSView, indent: CGFloat) -> Retained<NSView> {
    let holder = NSStackView::stackViewWithViews(&NSArray::from_slice(&[view]), mtm);
    holder.setEdgeInsets(NSEdgeInsets {
        top: 0.0,
        left: indent,
        bottom: 0.0,
        right: 0.0,
    });
    return Retained::into_super(holder);
}

pub(in crate::ui) fn row(mtm: MainThreadMarker, views: &[&NSView]) -> Retained<NSView> {
    let stack = NSStackView::stackViewWithViews(&NSArray::from_slice(views), mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    stack.setSpacing(8.0);
    return Retained::into_super(stack);
}

pub(in crate::ui) fn titles_of_rates(rates: &[u32]) -> Vec<String> {
    return rates.iter().map(|rate| format!("{rate} fps")).collect();
}

pub(in crate::ui) fn titles<T>(items: &[(&str, T)]) -> Vec<String> {
    return items.iter().map(|(title, _)| tr(title)).collect();
}
