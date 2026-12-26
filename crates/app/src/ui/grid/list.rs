use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSColor, NSDraggingImageComponent, NSEvent, NSFont, NSLineBreakMode, NSMenu, NSResponder,
    NSStackView, NSTableCellView, NSTableColumn, NSTableView, NSTableViewColumnAutoresizingStyle,
    NSTableViewStyle, NSView,
};
use objc2_core_foundation::{CGFloat, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol};
use objc2_quartz_core::{CALayer, kCAGravityResizeAspectFill};

use crate::i18n::{self, tr};
use crate::ui::{layout, ns};

use super::Cell;
use super::source::{context_menu, handle_key};
use super::tile::{Thumb, label, mark_view, progress_bar, with_thumbnail};

const ROW_HEIGHT: CGFloat = 36.0;
const ROW_THUMB: CGSize = CGSize::new(48.0, 30.0);
const ROW_RADIUS: CGFloat = 4.0;
const NAME: &str = "name";
const BAR_WIDTH: CGFloat = 80.0;
const COLUMNS: [(&str, &str, CGFloat); 5] = [
    ("kind", i18n::key("Kind"), 100.0),
    ("length", i18n::key("Duration"), 100.0),
    ("resolution", i18n::key("Resolution"), 100.0),
    ("size", i18n::key("Size"), 80.0),
    ("added", i18n::key("Date Added"), 130.0),
];

define_class!(
    #[unsafe(super(NSTableCellView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct NameCell;

    unsafe impl NSObjectProtocol for NameCell {}

    impl NameCell {
        #[unsafe(method_id(draggingImageComponents))]
        fn components(&self) -> Retained<NSArray<NSDraggingImageComponent>> {
            let base = unsafe { msg_send![super(self), draggingImageComponents] };
            with_thumbnail(self, base, ROW_RADIUS)
        }
    }
);

define_class!(
    #[unsafe(super(NSTableView, objc2_app_kit::NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct List;

    unsafe impl NSObjectProtocol for List {}

    impl List {
        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            context_menu(self.mtm(), usize::try_from(self.rowAtPoint(point)).ok())
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if !handle_key(self.mtm(), event) {
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            crate::ui::select(None);
        }
    }
);

pub(super) fn list_table(mtm: MainThreadMarker) -> Retained<NSTableView> {
    let table: Retained<List> = unsafe { msg_send![List::alloc(mtm), init] };
    let table: Retained<NSTableView> = Retained::into_super(table);
    table.setStyle(NSTableViewStyle::Inset);
    table.setRowHeight(ROW_HEIGHT);
    table.setUsesAlternatingRowBackgroundColors(true);
    table.setColumnAutoresizingStyle(
        NSTableViewColumnAutoresizingStyle::FirstColumnOnlyAutoresizingStyle,
    );
    let name = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &ns(NAME));
    name.setTitle(&ns(&tr("Name")));
    name.setMinWidth(160.0);
    name.setWidth(260.0);
    table.addTableColumn(&name);
    for (identifier, title, width) in COLUMNS {
        let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &ns(identifier));
        column.setTitle(&ns(&tr(title)));
        column.setWidth(width);
        column.setMinWidth(50.0);
        table.addTableColumn(&column);
    }
    return table;
}

pub(super) fn list_cell(mtm: MainThreadMarker, cell: &Cell, identifier: &str) -> Retained<NSView> {
    let view: Retained<NSTableCellView> = if identifier == NAME {
        let named: Retained<NameCell> = unsafe { msg_send![NameCell::alloc(mtm), init] };
        Retained::into_super(named)
    } else {
        NSTableCellView::new(mtm)
    };
    let secondary = NSColor::secondaryLabelColor();
    let font = NSFont::systemFontOfSize(NSFont::systemFontSize());
    let text = |value: &str, color: &NSColor| {
        let text = label(mtm, &font, color);
        text.setStringValue(&ns(value));
        text.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        view.addSubview(&text);
        return text;
    };
    if identifier != NAME {
        let value = match identifier {
            "kind" => &cell.kind,
            "length" => &cell.length,
            "resolution" => &cell.resolution,
            "size" => &cell.size,
            _ => &cell.added,
        };
        let field = text(value, &secondary);
        field
            .leadingAnchor()
            .constraintEqualToAnchor(&view.leadingAnchor())
            .setActive(true);
        field
            .trailingAnchor()
            .constraintLessThanOrEqualToAnchor(&view.trailingAnchor())
            .setActive(true);
        field
            .centerYAnchor()
            .constraintEqualToAnchor(&view.centerYAnchor())
            .setActive(true);
        unsafe { view.setTextField(Some(&field)) };
        return Retained::into_super(view);
    }
    let thumb: Retained<Thumb> = unsafe { msg_send![Thumb::alloc(mtm), init] };
    thumb.setWantsLayer(true);
    if let Some(host) = thumb.layer() {
        host.setCornerRadius(ROW_RADIUS);
        host.setMasksToBounds(true);
        host.setBackgroundColor(Some(&NSColor::quaternaryLabelColor().CGColor()));
        let picture = CALayer::new();
        picture.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
        unsafe {
            picture.setContents(
                cell.image
                    .as_deref()
                    .map(|image| image as &objc2::runtime::AnyObject),
            );
        };
        host.addSublayer(&picture);
    }
    thumb.setTranslatesAutoresizingMaskIntoConstraints(false);
    view.addSubview(&thumb);
    let title = text(&cell.title, &NSColor::labelColor());
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    let marks = NSStackView::new(mtm);
    marks.setSpacing(4.0);
    marks.setTranslatesAutoresizingMaskIntoConstraints(false);
    for view in cell.markers.iter().filter_map(|mark| mark_view(mtm, mark)) {
        marks.addArrangedSubview(&view);
    }
    view.addSubview(&marks);
    let bar = cell.progress.map(|value| {
        let bar = progress_bar(mtm);
        bar.setDoubleValue(value);
        view.addSubview(&bar);
        bar.trailingAnchor()
            .constraintEqualToAnchor_constant(&marks.leadingAnchor(), -6.0)
            .setActive(true);
        bar.centerYAnchor()
            .constraintEqualToAnchor(&view.centerYAnchor())
            .setActive(true);
        layout::fixed_width(&bar, BAR_WIDTH);
        return bar;
    });
    thumb
        .leadingAnchor()
        .constraintEqualToAnchor(&view.leadingAnchor())
        .setActive(true);
    thumb
        .centerYAnchor()
        .constraintEqualToAnchor(&view.centerYAnchor())
        .setActive(true);
    layout::fixed_width(&thumb, ROW_THUMB.width);
    thumb
        .heightAnchor()
        .constraintEqualToConstant(ROW_THUMB.height)
        .setActive(true);
    title
        .leadingAnchor()
        .constraintEqualToAnchor_constant(&thumb.trailingAnchor(), 8.0)
        .setActive(true);
    title
        .centerYAnchor()
        .constraintEqualToAnchor(&view.centerYAnchor())
        .setActive(true);
    match &bar {
        Some(bar) => title
            .trailingAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&bar.leadingAnchor(), -6.0),
        None => title
            .trailingAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&marks.leadingAnchor(), -6.0),
    }
    .setActive(true);
    marks
        .trailingAnchor()
        .constraintEqualToAnchor(&view.trailingAnchor())
        .setActive(true);
    marks
        .centerYAnchor()
        .constraintEqualToAnchor(&view.centerYAnchor())
        .setActive(true);
    unsafe { view.setTextField(Some(&title)) };
    return Retained::into_super(view);
}
