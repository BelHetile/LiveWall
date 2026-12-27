use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSBeep, NSButton, NSCollectionView, NSCollectionViewDataSource, NSCollectionViewDelegate,
    NSCollectionViewFlowLayout, NSCollectionViewItem, NSControlTextEditingDelegate,
    NSDragOperation, NSDraggingDestination, NSDraggingInfo, NSEvent, NSEventModifierFlags, NSFont,
    NSIndexPathNSCollectionViewAdditions, NSMenu, NSMenuItem, NSPasteboardWriting, NSResponder,
    NSTableColumn, NSTableView, NSTableViewDataSource, NSTableViewDelegate, NSTextField, NSView,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGSize};
use objc2_foundation::{
    NSArray, NSEdgeInsets, NSIndexPath, NSNotification, NSObject, NSObjectProtocol, NSSet,
    NSSortDescriptor,
};

use crate::app::Parts;
use crate::model::{ItemId, Sort};
use crate::ui::controls::{
    KEY_COMMA, KEY_DELETE, KEY_DIGITS, KEY_ENTER, KEY_ESCAPE, KEY_FORWARD_DELETE, KEY_GRAVE,
    KEY_PERIOD, KEY_RETURN, KEY_SPACE,
};
use crate::ui::state::{Column, Scope};
use crate::ui::{Ui, context, filters, frame, ns, strip, toggle_play, update};

use super::list::list_cell;
use super::tile::{Tile, meta_font, tile_size, title_font};
use super::{Cell, GAP, INSET, LARGE, LINE_GAP};

const TILE: &str = "tile";

pub(super) struct SourceIvars {
    pub(super) view: Retained<NSCollectionView>,
    pub(super) table: Retained<NSTableView>,
    pub(super) syncing: std::cell::Cell<bool>,
    pub(super) cells: RefCell<Vec<Cell>>,
    pub(super) ids: RefCell<Vec<ItemId>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SourceIvars]
    pub(super) struct GridSource;

    unsafe impl NSObjectProtocol for GridSource {}

    unsafe impl NSCollectionViewDataSource for GridSource {
        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn count(&self, _view: &NSCollectionView, _section: isize) -> isize {
            isize::try_from(self.ivars().cells.borrow().len()).unwrap_or(0)
        }

        #[unsafe(method_id(collectionView:itemForRepresentedObjectAtIndexPath:))]
        fn item(&self, view: &NSCollectionView, path: &NSIndexPath) -> Retained<NSCollectionViewItem> {
            let item = view.makeItemWithIdentifier_forIndexPath(&ns(TILE), path);
            let cell = usize::try_from(path.item()).ok().and_then(|index| self.ivars().cells.borrow().get(index).cloned());
            if let (Some(cell), Ok(tile)) = (cell, item.clone().downcast::<Tile>()) {
                tile.fill(&cell);
            }
            item
        }
    }

    unsafe impl NSControlTextEditingDelegate for GridSource {}

    impl GridSource {
        #[unsafe(method(open:))]
        fn open(&self, _sender: Option<&AnyObject>) {
            if self.ivars().table.clickedRow() >= 0 {
                place(None);
            }
        }

        #[unsafe(method(tick:))]
        fn tick(&self, sender: &NSButton) {
            tick(self.ivars().table.rowForView(sender));
        }

        #[unsafe(method(filterFolders:))]
        fn filter_folders(&self, sender: &NSButton) {
            self.pop_up(sender, |ui, mtm, target| {
                filters::folder_menu(mtm, &ui.library, &ui.filter, target, sel!(within:))
            });
        }

        #[unsafe(method(filterKinds:))]
        fn filter_kinds(&self, sender: &NSButton) {
            self.pop_up(sender, |ui, mtm, target| filters::kind_menu(mtm, &ui.filter, target, sel!(kind:)));
        }

        #[unsafe(method(within:))]
        fn within(&self, sender: &NSMenuItem) {
            crate::ui::set_within(sender.tag());
        }

        #[unsafe(method(kind:))]
        fn kind(&self, sender: &NSMenuItem) {
            crate::ui::toggle_only(sender.tag());
        }

        #[unsafe(method(clearFilters:))]
        fn clear_filters(&self, _sender: Option<&NSButton>) {
            crate::ui::clear_filters();
        }
    }

    unsafe impl NSTableViewDataSource for GridSource {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn rows(&self, _table: &NSTableView) -> isize {
            isize::try_from(self.ivars().cells.borrow().len()).unwrap_or(0)
        }

        #[unsafe(method_id(tableView:pasteboardWriterForRow:))]
        fn list_writer(&self, _table: &NSTableView, row: isize) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            self.writer(row)
        }

        #[unsafe(method(tableView:sortDescriptorsDidChange:))]
        fn sorted(&self, table: &NSTableView, _old: &NSArray<NSSortDescriptor>) {
            if self.ivars().syncing.get() {
                return;
            }
            if let Some(sort) = table.sortDescriptors().firstObject()
                && let Some(by) = sort.key().and_then(|key| Column::from_id(&key.to_string())?.sort())
            {
                crate::ui::set_sort(Sort { by, ascending: sort.ascending() });
            }
        }
    }

    unsafe impl NSTableViewDelegate for GridSource {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn row_view(&self, _table: &NSTableView, column: Option<&NSTableColumn>, row: isize) -> Option<Retained<NSView>> {
            let cell = usize::try_from(row).ok().and_then(|row| self.ivars().cells.borrow().get(row).cloned());
            let column = column.and_then(|column| Column::from_id(&column.identifier().to_string()));
            cell.zip(column).map(|(cell, column)| list_cell(self.mtm(), &cell, column, self))
        }

        #[unsafe(method(tableViewColumnDidResize:))]
        fn column_resized(&self, _notification: &NSNotification) {
            self.place_filters();
        }

        #[unsafe(method(tableViewColumnDidMove:))]
        fn column_moved(&self, _notification: &NSNotification) {
            self.place_filters();
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn table_selection(&self, _notification: &NSNotification) {
            if !self.ivars().syncing.get() {
                let row = usize::try_from(self.ivars().table.selectedRow()).ok();
                self.select(row);
            }
        }
    }

    unsafe impl NSCollectionViewDelegate for GridSource {
        #[unsafe(method(collectionView:didSelectItemsAtIndexPaths:))]
        fn did_select(&self, _view: &NSCollectionView, _paths: &NSSet<NSIndexPath>) {
            self.selection_changed();
        }

        #[unsafe(method(collectionView:didDeselectItemsAtIndexPaths:))]
        fn did_deselect(&self, _view: &NSCollectionView, _paths: &NSSet<NSIndexPath>) {
            self.selection_changed();
        }

        #[unsafe(method(collectionView:canDragItemsAtIndexPaths:withEvent:))]
        fn can_drag(&self, _view: &NSCollectionView, _paths: &NSSet<NSIndexPath>, _event: &NSEvent) -> bool {
            true
        }

        #[unsafe(method_id(collectionView:pasteboardWriterForItemAtIndexPath:))]
        fn grid_writer(&self, _view: &NSCollectionView, path: &NSIndexPath) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            self.writer(path.item())
        }
    }
);

define_class!(
    #[unsafe(super(NSCollectionView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = std::cell::Cell<(CGFloat, CGFloat)>]
    pub(super) struct Collection;

    unsafe impl NSObjectProtocol for Collection {}

    impl Collection {
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: CGSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.resize(size.width);
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let index = self.indexPathForItemAtPoint(point).and_then(|path| usize::try_from(path.item()).ok());
            context_menu(self.mtm(), index)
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

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let _: () = unsafe { msg_send![super(self), mouseDown: event] };
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            match self.indexPathForItemAtPoint(point) {
                Some(_) if event.clickCount() == 2 => place(None),
                Some(_) => {}
                None => crate::ui::select(None),
            }
        }
    }
);

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    pub(super) struct Drop;

    unsafe impl NSObjectProtocol for Drop {}

    unsafe impl NSDraggingDestination for Drop {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            accepts(info)
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            accepts(info)
        }

        #[unsafe(method(performDragOperation:))]
        fn perform(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let files = context::dragged_files(info);
            let accepted = !files.is_empty();
            update(move |ui, _| context::import(ui, files, ui.filter.within.folder(&ui.library)));
            accepted
        }
    }
);

fn accepts(info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
    if context::dragged_items(info).is_empty() && !context::dragged_files(info).is_empty() {
        return NSDragOperation::Copy;
    }
    return NSDragOperation::None;
}

pub(super) fn tick(index: isize) {
    update(|ui, _| {
        if let Some(id) = ui.grid.source.id(index) {
            strip::toggle(ui, id);
        }
    });
}

pub(super) fn handle_key(mtm: MainThreadMarker, event: &NSEvent) -> bool {
    let blocked = NSEventModifierFlags::Command
        | NSEventModifierFlags::Control
        | NSEventModifierFlags::Option;
    if event.modifierFlags().intersects(blocked) {
        return false;
    }
    let code = event.keyCode();
    match code {
        KEY_RETURN | KEY_ENTER => place(None),
        KEY_SPACE => toggle_play(),
        KEY_COMMA => frame(-1),
        KEY_PERIOD => frame(1),
        KEY_GRAVE => place(Some(Scope::All)),
        KEY_DELETE | KEY_FORWARD_DELETE => context::confirm_delete(mtm),
        KEY_ESCAPE => crate::ui::select(None),
        _ => match KEY_DIGITS.iter().position(|digit| *digit == code) {
            Some(space) => place(Some(Scope::Space(space))),
            None => return false,
        },
    }
    return true;
}

fn place(scope: Option<Scope>) {
    let mut chosen = None;
    update(|ui, mtm| {
        let Some(item) = ui
            .selected_index()
            .and_then(|index| ui.library.items.get(index))
        else {
            return;
        };
        let scope = scope.unwrap_or(ui.filter.scope);
        let exists = match scope {
            Scope::All => true,
            Scope::Space(space) => space < ui.library.desktops,
        };
        if !exists || !item.playable {
            NSBeep();
            return;
        }
        if ui.filter.scope != scope {
            ui.filter.scope = scope;
            ui.refresh(mtm);
        }
        chosen = Some(scope);
    });
    if let Some(scope) = chosen {
        context::place(scope, Parts::Linked);
    }
}

pub(super) fn context_menu(
    mtm: MainThreadMarker,
    index: Option<usize>,
) -> Option<Retained<NSMenu>> {
    let index = index?;
    update(|ui, _| {
        if let Some(id) = ui.grid.pick(index)
            && ui.selected != Some(id)
        {
            ui.selected = Some(id);
            ui.show_selected();
        }
    });
    return context::menu(mtm);
}

impl Collection {
    pub(super) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let layout = NSCollectionViewFlowLayout::new(mtm);
        layout.setMinimumInteritemSpacing(GAP);
        layout.setMinimumLineSpacing(LINE_GAP);
        layout.setSectionInset(NSEdgeInsets {
            top: INSET,
            left: INSET,
            bottom: INSET,
            right: INSET,
        });
        let probe = |font: &NSFont| {
            let label = NSTextField::labelWithString(&ns("Ag"), mtm);
            label.setFont(Some(font));
            return label.fittingSize().height;
        };
        let text = (probe(&title_font()) + probe(&meta_font())).ceil();
        layout.setItemSize(tile_size(0.0, LARGE, text));
        let collection = Collection::alloc(mtm).set_ivars(std::cell::Cell::new((text, LARGE)));
        let collection: Retained<Collection> = unsafe { msg_send![super(collection), init] };
        let view: Retained<NSCollectionView> = Retained::into_super(collection.clone());
        view.setCollectionViewLayout(Some(&layout));
        view.setSelectable(true);
        view.setAllowsEmptySelection(true);
        view.setDraggingSourceOperationMask_forLocal(
            NSDragOperation::Move | NSDragOperation::Copy,
            true,
        );
        view.setDraggingSourceOperationMask_forLocal(NSDragOperation::None, false);
        unsafe { view.registerClass_forItemWithIdentifier(Some(Tile::class()), &ns(TILE)) };
        return collection;
    }

    pub(super) fn resize(&self, width: CGFloat) {
        let (text, minimum) = self.ivars().get();
        let tile = tile_size(width, minimum, text);
        if let Some(layout) = self
            .collectionViewLayout()
            .and_then(|layout| layout.downcast::<NSCollectionViewFlowLayout>().ok())
            && layout.itemSize() != tile
        {
            layout.setItemSize(tile);
        }
    }
}

impl GridSource {
    pub(super) fn new(
        mtm: MainThreadMarker,
        view: &Retained<NSCollectionView>,
        table: &Retained<NSTableView>,
    ) -> Retained<Self> {
        let source = GridSource::alloc(mtm).set_ivars(SourceIvars {
            view: view.clone(),
            table: table.clone(),
            syncing: std::cell::Cell::new(false),
            cells: RefCell::new(Vec::new()),
            ids: RefCell::new(Vec::new()),
        });
        let source: Retained<GridSource> = unsafe { msg_send![super(source), init] };
        unsafe {
            view.setDataSource(Some(ProtocolObject::from_ref(&*source)));
            view.setDelegate(Some(ProtocolObject::from_ref(&*source)));
            table.setDataSource(Some(ProtocolObject::from_ref(&*source)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*source)));
        }
        return source;
    }

    pub(super) fn id(&self, index: isize) -> Option<ItemId> {
        return usize::try_from(index)
            .ok()
            .and_then(|index| self.ivars().ids.borrow().get(index).copied());
    }

    fn place_filters(&self) {
        if let Some(header) = self.ivars().table.headerView() {
            header.setNeedsLayout(true);
        }
    }

    fn pop_up(
        &self,
        button: &NSButton,
        build: impl FnOnce(&Ui, MainThreadMarker, &AnyObject) -> Retained<NSMenu>,
    ) {
        let mut menu = None;
        update(|ui, mtm| menu = Some(build(ui, mtm, self)));
        if let Some(menu) = menu {
            let below = CGPoint::new(0.0, button.bounds().size.height);
            menu.popUpMenuPositioningItem_atLocation_inView(None, below, Some(button));
        }
    }

    fn writer(&self, index: isize) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
        return self.id(index).map(context::writer);
    }

    fn selection_changed(&self) {
        let paths = self.ivars().view.selectionIndexPaths();
        let index = paths
            .anyObject()
            .and_then(|path| usize::try_from(path.item()).ok());
        self.select(index);
    }

    fn select(&self, index: Option<usize>) {
        let id = index.and_then(|index| self.ivars().ids.borrow().get(index).copied());
        update(move |ui, _| {
            if ui.selected != id {
                ui.selected = id;
                ui.show_selected();
            }
        });
    }
}
