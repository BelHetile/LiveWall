use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSButton, NSColor, NSDraggingImageComponent, NSEvent, NSFont, NSImageScaling,
    NSImageView, NSLineBreakMode, NSMenu, NSResponder, NSStackView, NSTableCellView, NSTableColumn,
    NSTableView, NSTableViewColumnAutoresizingStyle, NSTableViewStyle, NSView,
};
use objc2_core_foundation::{CGFloat, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSSortDescriptor};

use crate::i18n::tr;
use crate::ui::state::{Column, playlist_title};
use crate::ui::thumb::Thumb;
use crate::ui::{controls, layout, ns};

use super::source::{context_menu, handle_key};
use super::tile::{label, mark_view, progress_bar};
use super::{Cell, Folder};

const ROW_HEIGHT: CGFloat = 36.0;
const ROW_THUMB: CGSize = CGSize::new(48.0, 30.0);
const ROW_RADIUS: CGFloat = 4.0;
const DASH: &str = "—";
const BAR_WIDTH: CGFloat = 80.0;
const ICON: CGFloat = 16.0;
const ICON_GAP: CGFloat = 5.0;
const COLUMNS: [(Column, CGFloat, CGFloat); 5] = [
    (Column::Name, 260.0, 150.0),
    (Column::Folder, 120.0, 78.0),
    (Column::Kind, 100.0, 78.0),
    (Column::Size, 70.0, 60.0),
    (Column::Added, 100.0, 82.0),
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
            match Thumb::within(self) {
                Some(thumb) => thumb.drag_image(base, ROW_RADIUS),
                None => base,
            }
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
    for (column, width, minimum) in COLUMNS {
        let id = ns(column.id());
        let entry = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &id);
        entry.setTitle(&ns(&tr(column.title())));
        entry.setMinWidth(minimum);
        entry.setWidth(width);
        if let Some(by) = column.sort() {
            let sort = NSSortDescriptor::sortDescriptorWithKey_ascending(Some(&id), by.ascends());
            entry.setSortDescriptorPrototype(Some(&sort));
        }
        table.addTableColumn(&entry);
    }
    return table;
}

fn folder_icon(
    mtm: MainThreadMarker,
    folder: &Folder,
    fallback: &NSColor,
) -> Retained<NSImageView> {
    let icon = NSImageView::new(mtm);
    icon.setTranslatesAutoresizingMaskIntoConstraints(false);
    icon.setImage(folder.image.as_deref());
    icon.setImageScaling(NSImageScaling::ScaleProportionallyDown);
    icon.setContentTintColor(Some(folder.tint.as_deref().unwrap_or(fallback)));
    layout::fixed_width(&icon, ICON);
    icon.heightAnchor()
        .constraintEqualToConstant(ICON)
        .setActive(true);
    return icon;
}

pub(super) fn list_cell(
    mtm: MainThreadMarker,
    cell: &Cell,
    column: Column,
    target: &AnyObject,
) -> Retained<NSView> {
    let view: Retained<NSTableCellView> = if column == Column::Name {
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
    if column != Column::Name {
        let folder = cell.folder.as_ref().filter(|_| column == Column::Folder);
        let value = match column {
            Column::Folder => folder.map_or(DASH, |folder| &folder.name),
            Column::Kind => &cell.kind,
            Column::Size => &cell.size,
            _ => &cell.added,
        };
        let field = text(value, &secondary);
        if let Some(folder) = folder {
            let icon = folder_icon(mtm, folder, &secondary);
            view.addSubview(&icon);
            icon.leadingAnchor()
                .constraintEqualToAnchor(&view.leadingAnchor())
                .setActive(true);
            icon.centerYAnchor()
                .constraintEqualToAnchor(&view.centerYAnchor())
                .setActive(true);
            field
                .leadingAnchor()
                .constraintEqualToAnchor_constant(&icon.trailingAnchor(), ICON_GAP)
                .setActive(true);
        } else {
            field
                .leadingAnchor()
                .constraintEqualToAnchor(&view.leadingAnchor())
                .setActive(true);
        }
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
    let tick = unsafe {
        NSButton::checkboxWithTitle_target_action(&ns(""), Some(target), Some(sel!(tick:)), mtm)
    };
    let hint = ns(&tr(playlist_title(cell.ticked)));
    tick.setState(controls::state(cell.ticked));
    tick.setToolTip(Some(&hint));
    tick.setAccessibilityLabel(Some(&hint));
    tick.setTranslatesAutoresizingMaskIntoConstraints(false);
    view.addSubview(&tick);
    let thumb = Thumb::new(mtm, ROW_RADIUS);
    thumb.show(cell.image.as_deref());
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
    tick.leadingAnchor()
        .constraintEqualToAnchor(&view.leadingAnchor())
        .setActive(true);
    tick.centerYAnchor()
        .constraintEqualToAnchor(&view.centerYAnchor())
        .setActive(true);
    thumb
        .leadingAnchor()
        .constraintEqualToAnchor_constant(&tick.trailingAnchor(), 8.0)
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
