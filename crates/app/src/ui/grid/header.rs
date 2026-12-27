use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSButton, NSCellImagePosition, NSColor, NSImageSymbolConfiguration,
    NSImageSymbolScale, NSResponder, NSTableHeaderView, NSTableView, NSView,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSSortDescriptor};

use crate::i18n::{key, tr};
use crate::ui::state::{Column, Filter, Only, Within};
use crate::ui::{controls, ns};

use super::source::GridSource;

const BUTTON: CGFloat = 18.0;
const EDGE: CGFloat = 4.0;

pub(super) struct HeaderIvars {
    buttons: [(Column, Retained<NSButton>); 2],
}

define_class!(
    #[unsafe(super(NSTableHeaderView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HeaderIvars]
    pub(super) struct Header;

    unsafe impl NSObjectProtocol for Header {}

    impl Header {
        #[unsafe(method(layout))]
        fn layout(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            self.place();
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn accessible(&self) -> Option<Retained<NSArray>> {
            let cells: Option<Retained<NSArray>> = unsafe { msg_send![super(self), accessibilityChildren] };
            let mut children = cells.map(|cells| cells.to_vec()).unwrap_or_default();
            let shown = self.ivars().buttons.iter().filter(|(_, button)| !button.isHidden());
            children.extend(shown.filter_map(|(_, button)| button.cell()).map(Into::into));
            Some(NSArray::from_retained_slice(&children))
        }
    }
);

impl Header {
    pub(super) fn new(
        mtm: MainThreadMarker,
        table: &NSTableView,
        source: &GridSource,
    ) -> Retained<Self> {
        let buttons = [
            (Column::Folder, key("Filter by Folder")),
            (Column::Kind, key("Filter by Type")),
        ]
        .map(|(column, tip)| (column, button(mtm, column, &tr(tip), source)));
        let header = Header::alloc(mtm).set_ivars(HeaderIvars { buttons });
        let frame = table
            .headerView()
            .map_or(CGRect::ZERO, |header| header.frame());
        let header: Retained<Header> = unsafe { msg_send![super(header), initWithFrame: frame] };
        for (_, button) in &header.ivars().buttons {
            header.addSubview(button);
        }
        table.setHeaderView(Some(&header));
        return header;
    }

    pub(super) fn show(&self, table: &NSTableView, filter: &Filter) {
        for (column, button) in &self.ivars().buttons {
            let active = *column == Column::Kind && filter.only.iter().copied().any(Only::is_kind);
            let (symbol, color) = if active {
                (
                    "line.3.horizontal.decrease.circle.fill",
                    NSColor::controlAccentColor(),
                )
            } else {
                ("line.3.horizontal.decrease", NSColor::secondaryLabelColor())
            };
            button.setImage(controls::symbol(symbol).as_deref());
            button.setContentTintColor(Some(&color));
        }
        if let Some(folder) = table.tableColumnWithIdentifier(&ns(Column::Folder.id()))
            && folder.isHidden() != (filter.within != Within::All)
        {
            folder.setHidden(filter.within != Within::All);
            table.sizeToFit();
        }
        let sorted = Column::ALL
            .into_iter()
            .find(|column| column.sort() == Some(filter.sort.by))
            .map(|column| {
                NSSortDescriptor::sortDescriptorWithKey_ascending(
                    Some(&ns(column.id())),
                    filter.sort.ascending,
                )
            });
        let sorts = NSArray::from_retained_slice(sorted.as_slice());
        if table.sortDescriptors() != sorts {
            table.setSortDescriptors(&sorts);
        }
        self.setNeedsLayout(true);
    }

    fn place(&self) {
        let Some(table) = self.tableView() else {
            return;
        };
        for (column, button) in &self.ivars().buttons {
            let index = table.columnWithIdentifier(&ns(column.id()));
            let rect = self.headerRectOfColumn(index);
            button.setHidden(rect.size.width < BUTTON + EDGE);
            button.setFrame(CGRect::new(
                CGPoint::new(
                    rect.origin.x + rect.size.width - EDGE - BUTTON,
                    rect.origin.y + (rect.size.height - BUTTON) / 2.0,
                ),
                CGSize::new(BUTTON, BUTTON),
            ));
        }
    }
}

fn button(
    mtm: MainThreadMarker,
    column: Column,
    tip: &str,
    target: &AnyObject,
) -> Retained<NSButton> {
    let button = NSButton::new(mtm);
    button.setTitle(&ns(tip));
    button.setToolTip(Some(&ns(tip)));
    button.setAccessibilityLabel(Some(&ns(tip)));
    button.setImagePosition(NSCellImagePosition::ImageOnly);
    button.setBordered(false);
    button.setSymbolConfiguration(Some(&NSImageSymbolConfiguration::configurationWithScale(
        NSImageSymbolScale::Small,
    )));
    unsafe {
        button.setTarget(Some(target));
        button.setAction(Some(match column {
            Column::Folder => sel!(filterFolders:),
            _ => sel!(filterKinds:),
        }));
    }
    return button;
}
