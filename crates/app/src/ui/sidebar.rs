use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSCellImagePosition, NSColor, NSControlTextEditingDelegate, NSDragOperation, NSDraggingInfo,
    NSImageScaling, NSImageView, NSLineBreakMode, NSMenu, NSMenuDelegate, NSMenuItem, NSScrollView, NSTableCellView,
    NSTableColumn, NSTableColumnResizingOptions, NSTableView, NSTableViewDataSource, NSTableViewDelegate,
    NSTableViewDropOperation, NSTableViewStyle, NSView,
};
use objc2_core_foundation::{CGFloat, CGSize};
use objc2_foundation::{NSArray, NSIndexSet, NSInteger, NSNotification, NSObject, NSObjectProtocol};

use crate::model::{FolderId, ItemId, PlaylistId};
use crate::ui::palette::Theme;
use crate::ui::state::{
    Filter, Page, TAG_DELETE_FOLDER, TAG_HIDE_FOLDER, TAG_ICON_FOLDER, TAG_LOCK_FOLDER, TAG_RENAME_FOLDER,
    TAG_UNLOCK_FOLDER, folder_glyph, folder_position,
};
use crate::ui::view::{Library, Steam};
use crate::ui::widgets::{self, Weight};
use crate::ui::{UI, drop, later};

const ROW: CGFloat = 32.0;
const HEADING: CGFloat = 30.0;
const ICON: CGFloat = 18.0;
const FOOTER: CGFloat = 46.0;
pub const WIDTH: CGFloat = 224.0;
pub const MAX_WIDTH: CGFloat = 300.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Page(Page),
    Folder(FolderId),
    Folders,
    Playlists,
    Playlist(PlaylistId),
    NewPlaylist,
}

pub struct Entry {
    pub place: Place,
    pub title: String,
    pub note: String,
    custom_image: Option<(std::path::PathBuf, String)>,
    image_key: String,
    sealed: bool,
}

impl Entry {
    pub fn new(place: Place, title: String, note: String, icon: &str) -> Self {
        return Self { place, title, note, custom_image: None, image_key: icon.to_owned(), sealed: false };
    }

    /// Where a wallpaper can be dropped.
    fn takes(&self) -> bool {
        return !self.sealed
            && matches!(self.place, Place::Folder(_) | Place::Playlist(_) | Place::Page(Page::Library));
    }

    fn heading(&self) -> bool {
        return matches!(self.place, Place::Folders | Place::Playlists);
    }

    fn same(&self, other: &Self) -> bool {
        return self.place == other.place
            && self.title == other.title
            && self.note == other.note
            && self.image_key == other.image_key
            && self.custom_image == other.custom_image
            && self.sealed == other.sealed;
    }
}

type AcceptDrop = fn(Place, ItemId);
type OfferMenu = fn(MainThreadMarker, Place) -> Vec<Retained<NSMenuItem>>;

// What a list does when a row is chosen, when a wallpaper is dropped on it, and what its menu offers.
pub struct Manners {
    pub pick: fn(Place),
    pub take: Option<AcceptDrop>,
    pub menu: Option<OfferMenu>,
}

pub struct ListIvars {
    table: Retained<NSTableView>,
    entries: RefCell<Vec<Entry>>,
    tint: RefCell<Retained<NSColor>>,
    quiet: Cell<bool>,
    manners: Manners,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ListIvars]
    pub struct ListSource;

    unsafe impl NSObjectProtocol for ListSource {}

    unsafe impl NSControlTextEditingDelegate for ListSource {}

    unsafe impl NSTableViewDataSource for ListSource {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn count(&self, _table: &NSTableView) -> NSInteger {
            NSInteger::try_from(self.ivars().entries.borrow().len()).unwrap_or(0)
        }

        #[unsafe(method(tableView:validateDrop:proposedRow:proposedDropOperation:))]
        fn validate(
            &self,
            table: &NSTableView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            row: NSInteger,
            _operation: NSTableViewDropOperation,
        ) -> NSDragOperation {
            if self.taker(row).is_some() && drop::carried(info).is_some() {
                // Sidebar destinations are rows, never insertion positions.
                table.setDropRow_dropOperation(row, NSTableViewDropOperation::On);
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }

        #[unsafe(method(tableView:acceptDrop:row:dropOperation:))]
        fn accept(
            &self,
            _table: &NSTableView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            row: NSInteger,
            _operation: NSTableViewDropOperation,
        ) -> bool {
            match (self.taker(row), drop::carried(info)) {
                (Some((take, place)), Some(item)) => {
                    take(place, item);
                    later(|ui, _| ui.lifted(false));
                    true
                }
                _ => false,
            }
        }
    }

    unsafe impl NSTableViewDelegate for ListSource {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn cell(&self, _table: &NSTableView, _column: Option<&NSTableColumn>, row: NSInteger) -> Option<Retained<NSView>> {
            let entries = self.ivars().entries.borrow();
            usize::try_from(row).ok().and_then(|row| entries.get(row)).map(|entry| self.draw(entry))
        }

        #[unsafe(method(tableView:shouldSelectRow:))]
        fn selectable(&self, _table: &NSTableView, row: NSInteger) -> bool {
            self.place(row).is_some_and(|place| !matches!(place, Place::Folders | Place::Playlists))
        }

        #[unsafe(method(tableView:heightOfRow:))]
        fn height(&self, _table: &NSTableView, row: NSInteger) -> CGFloat {
            if self.place(row).is_some_and(|place| matches!(place, Place::Folders | Place::Playlists)) { HEADING } else { ROW }
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn chosen(&self, _notification: &NSNotification) {
            let ivars = self.ivars();
            if ivars.quiet.get() {
                return;
            }
            if let Some(place) = self.place(ivars.table.selectedRow()) {
                (ivars.manners.pick)(place);
            }
        }
    }

    unsafe impl NSMenuDelegate for ListSource {
        #[unsafe(method(menuNeedsUpdate:))]
        fn fill_menu(&self, menu: &NSMenu) {
            menu.removeAllItems();
            let ivars = self.ivars();
            if let Some((offer, place)) = ivars.manners.menu.zip(self.place(ivars.table.clickedRow())) {
                for item in offer(self.mtm(), place) {
                    menu.addItem(&item);
                }
            }
        }
    }

    impl ListSource {
        #[unsafe(method(newFolder:))]
        fn new_folder(&self, _sender: Option<&AnyObject>) {
            crate::ui::dialogs::new_folder(self.mtm(), None);
        }

        #[unsafe(method(newPlaylist:))]
        fn new_playlist(&self, _sender: Option<&AnyObject>) {
            super::playlists::create(self.mtm(), None);
        }
    }
);

impl ListSource {
    fn place(&self, row: NSInteger) -> Option<Place> {
        return usize::try_from(row)
            .ok()
            .and_then(|row| self.ivars().entries.borrow().get(row).map(|entry| entry.place));
    }

    fn taker(&self, row: NSInteger) -> Option<(AcceptDrop, Place)> {
        let entries = self.ivars().entries.borrow();
        let entry = usize::try_from(row).ok().and_then(|row| entries.get(row)).filter(|entry| entry.takes())?;
        return Some((self.ivars().manners.take?, entry.place));
    }

    fn draw(&self, entry: &Entry) -> Retained<NSView> {
        let mtm = self.mtm();
        let cell = NSTableCellView::new(mtm);
        let heading = entry.heading();
        let (size, weight, color) = if heading {
            (11.0, Weight::Semibold, NSColor::secondaryLabelColor())
        } else {
            (13.0, Weight::Regular, NSColor::labelColor())
        };
        let title = widgets::raw_label(mtm, &entry.title, size, &weight, &color);
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let gap = widgets::spacer(mtm);
        let end: Retained<NSView> = if heading {
            let (action, help) = if entry.place == Place::Playlists {
                (sel!(newPlaylist:), "New Playlist")
            } else {
                (sel!(newFolder:), "New Folder")
            };
            let add = widgets::icon_button(mtm, "plus", action, self);
            add.setToolTip(Some(&widgets::ns(help)));
            Retained::into_super(Retained::into_super(add))
        } else {
            let note = widgets::raw_label(mtm, &entry.note, 11.0, &Weight::Regular, &NSColor::tertiaryLabelColor());
            note.setFont(Some(&widgets::digits()));
            Retained::into_super(Retained::into_super(note))
        };
        let mut views: Vec<&NSView> = Vec::new();
        let icon = NSImageView::new(mtm);
        if !heading {
            let image = entry
                .custom_image
                .as_ref()
                .and_then(|(dir, name)| super::view::icon_image(name, dir, 18.0))
                .or_else(|| widgets::symbol(&entry.image_key, 14.0));
            icon.setImage(image.as_deref());
            icon.setImageScaling(NSImageScaling::ScaleProportionallyDown);
            icon.setContentTintColor(Some(&self.ivars().tint.borrow()));
            icon.widthAnchor().constraintEqualToConstant(ICON).setActive(true);
            icon.heightAnchor().constraintEqualToConstant(ICON).setActive(true);
            views.push(&icon);
        }
        views.extend([&**title, &*gap, &*end]);
        let row = widgets::stack(mtm, &views, false, 8.0);
        cell.addSubview(&row);
        widgets::pin(&row, &cell, 0.0);
        unsafe {
            cell.setTextField(Some(&title));
            if !heading {
                cell.setImageView(Some(&icon));
            }
        }
        return Retained::into_super(cell);
    }
}

pub struct List {
    pub view: Retained<NSScrollView>,
    source: Retained<ListSource>,
    _menu: Retained<NSMenu>,
}

impl List {
    pub fn new(mtm: MainThreadMarker, theme: &Theme, manners: Manners) -> Self {
        let table = NSTableView::new(mtm);
        table.setStyle(NSTableViewStyle::SourceList);
        table.setHeaderView(None);
        table.setFloatsGroupRows(false);
        table.setIntercellSpacing(CGSize::new(0.0, 1.0));
        table.setAllowsMultipleSelection(false);
        table.setAllowsEmptySelection(true);
        // The arrow keys belong to the wallpapers.
        table.setRefusesFirstResponder(true);
        let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &widgets::raw("row"));
        column.setEditable(false);
        column.setResizingMask(NSTableColumnResizingOptions::AutoresizingMask);
        table.addTableColumn(&column);
        let menu = NSMenu::new(mtm);
        if manners.take.is_some() {
            table.registerForDraggedTypes(&NSArray::from_retained_slice(&[drop::wallpaper()]));
        }
        let listed = manners.menu.is_some();
        let source = ListSource::alloc(mtm).set_ivars(ListIvars {
            table: table.clone(),
            entries: RefCell::new(Vec::new()),
            tint: RefCell::new(theme.accent.clone()),
            quiet: Cell::new(false),
            manners,
        });
        let source: Retained<ListSource> = unsafe { msg_send![super(source), init] };
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(&*source)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*source)));
        }
        if listed {
            menu.setAutoenablesItems(false);
            menu.setDelegate(Some(ProtocolObject::from_ref(&*source)));
            unsafe { table.setMenu(Some(&menu)) };
        }
        let view = NSScrollView::new(mtm);
        view.setDrawsBackground(false);
        view.setHasVerticalScroller(true);
        view.setAutohidesScrollers(true);
        view.setAutomaticallyAdjustsContentInsets(true);
        view.setDocumentView(Some(&table));
        return Self { view, source, _menu: menu };
    }

    pub fn paint(&self, theme: &Theme) {
        *self.source.ivars().tint.borrow_mut() = theme.accent.clone();
        self.quietly(|ivars| ivars.table.reloadData());
    }

    pub fn fill(&self, entries: Vec<Entry>, selected: Place) {
        let row = entries.iter().position(|entry| entry.place == selected);
        let ivars = self.source.ivars();
        let known = {
            let old = ivars.entries.borrow();
            old.len() == entries.len() && old.iter().zip(&entries).all(|(old, new)| old.same(new))
        };
        if !known {
            *ivars.entries.borrow_mut() = entries;
        }
        self.quietly(|ivars| {
            if !known {
                ivars.table.reloadData();
            }
            match row {
                Some(row) if ivars.table.selectedRow() == NSInteger::try_from(row).unwrap_or(-1) => {}
                Some(row) => {
                    ivars.table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
                }
                None => unsafe { ivars.table.deselectAll(None) },
            }
        });
    }

    fn quietly(&self, body: impl FnOnce(&ListIvars)) {
        let ivars = self.source.ivars();
        ivars.quiet.set(true);
        body(ivars);
        ivars.quiet.set(false);
    }
}

pub struct Sidebar {
    pub view: Retained<NSView>,
    list: List,
}

impl Sidebar {
    pub fn new(mtm: MainThreadMarker, theme: &Theme, target: &AnyObject) -> Self {
        let manners = Manners { pick: choose, take: Some(take), menu: Some(folder_menu) };
        let list = List::new(mtm, theme, manners);
        let settings = widgets::icon_button(mtm, "gearshape", sel!(showSettings:), target);
        let title = widgets::styled("Settings", &widgets::font(13.0, &Weight::Regular), &NSColor::labelColor());
        settings.setAttributedTitle(&title);
        settings.setImagePosition(NSCellImagePosition::ImageLeading);
        settings.setImageHugsTitle(true);
        free_width(&settings);
        let view = NSView::new(mtm);
        view.addSubview(&list.view);
        view.addSubview(&settings);
        for part in [&*list.view as &NSView, &settings] {
            part.setTranslatesAutoresizingMaskIntoConstraints(false);
        }
        list.view.topAnchor().constraintEqualToAnchor(&view.topAnchor()).setActive(true);
        list.view.leadingAnchor().constraintEqualToAnchor(&view.leadingAnchor()).setActive(true);
        list.view.trailingAnchor().constraintEqualToAnchor(&view.trailingAnchor()).setActive(true);
        list.view.bottomAnchor().constraintEqualToAnchor_constant(&view.bottomAnchor(), -FOOTER).setActive(true);
        settings.leadingAnchor().constraintEqualToAnchor_constant(&view.leadingAnchor(), 18.0).setActive(true);
        settings.bottomAnchor().constraintEqualToAnchor_constant(&view.bottomAnchor(), -16.0).setActive(true);
        return Self { view, list };
    }

    pub fn paint(&self, theme: &Theme) {
        self.list.paint(theme);
    }

    pub fn sync_workshop_progress(&self, steam: &Steam) {
        let ivars = self.list.source.ivars();
        let note = workshop_note(steam);
        let changed = {
            let mut rows = ivars.entries.borrow_mut();
            rows.iter_mut().enumerate().find(|(_, row)| row.place == Place::Page(Page::Workshop)).and_then(
                |(at, row)| {
                    if row.note == note {
                        None
                    } else {
                        row.note = note;
                        Some(at)
                    }
                },
            )
        };
        if let Some(at) = changed {
            ivars.table.reloadDataForRowIndexes_columnIndexes(
                &NSIndexSet::indexSetWithIndex(at),
                &NSIndexSet::indexSetWithIndex(0),
            );
        }
    }

    pub fn sync(&self, library: &Library, filter: &Filter, page: Page) {
        let selected = if matches!(page, Page::Library | Page::Stage) && filter.playlist.is_some() {
            filter.playlist.map_or(Place::Page(Page::Library), Place::Playlist)
        } else {
            match (page, filter.folder.and_then(|folder| library.folder_ids.get(folder)).copied()) {
                (Page::Library, Some(folder)) => Place::Folder(folder),
                (page, _) => Place::Page(page),
            }
        };
        self.list.fill(entries(library), selected);
    }
}

// The width icon buttons get does not suit one with a title.
fn free_width(button: &NSButton) {
    for constraint in button.constraints() {
        constraint.setActive(false);
    }
}

fn workshop_note(steam: &Steam) -> String {
    let busy = steam.jobs.iter().filter(|job| job.workshop.is_some()).map(|job| job.progress);
    let (jobs, done) = busy.fold((0.0, 0.0), |(jobs, done), progress| (jobs + 1.0, done + progress));
    if jobs > 0.0 { format!("{:.0}%", done / jobs * 100.0) } else { String::new() }
}

fn entries(library: &Library) -> Vec<Entry> {
    let count = |number: usize| if number == 0 { String::new() } else { number.to_string() };
    let page = |page: Page, title: &str, note: String, icon: &str| {
        return Entry::new(Place::Page(page), crate::i18n::tr(title), note, icon);
    };
    let loading = workshop_note(&library.steam);
    let mut entries = vec![
        page(Page::Library, "All Wallpapers", count(library.items.len()), "photo.on.rectangle"),
        page(Page::Desks, "On Screen Now", String::new(), "display"),
        page(Page::Workshop, "Workshop", loading, "square.grid.3x3.topleft.filled"),
        Entry::new(Place::Folders, crate::i18n::tr("Folders"), String::new(), "folder"),
    ];
    let mut counts = vec![0; library.folders.len()];
    for item in &library.items {
        if let Some(count) = item.folder.and_then(|folder| counts.get_mut(folder)) {
            *count += 1;
        }
    }
    for (index, name) in library.folders.iter().enumerate() {
        let inside = counts[index];
        let glyph = folder_glyph(library, index).unwrap_or("folder");
        let Some(id) = library.folder_ids.get(index).copied() else { continue };
        let mut entry = Entry::new(Place::Folder(id), name.clone(), count(inside), glyph);
        entry.sealed = library.sealed(index);
        if !entry.sealed
            && let Some(Some(icon)) = library.icons.get(index)
        {
            entry.custom_image = Some((library.icons_dir.clone(), icon.clone()));
        }
        entries.push(entry);
    }
    entries.push(Entry::new(Place::Playlists, crate::i18n::tr("Playlists"), String::new(), "list.bullet"));
    for list in &library.playlists {
        entries.push(Entry::new(
            Place::Playlist(list.id),
            list.name.clone(),
            count(list.items.len()),
            "music.note.list",
        ));
    }
    entries.push(Entry::new(Place::NewPlaylist, crate::i18n::tr("New Playlist…"), String::new(), "plus"));
    return entries;
}

fn choose(place: Place) {
    if place == Place::NewPlaylist {
        later(|ui, _| ui.sidebar.sync(&ui.library, &ui.filter, ui.pages.page));
        dispatch2::DispatchQueue::main().exec_async(|| {
            if let Some(mtm) = MainThreadMarker::new() {
                super::playlists::create(mtm, None);
            }
        });
    } else {
        later(move |ui, mtm| {
            ui.lifted(false);
            ui.go(mtm, place);
        });
    }
}

fn take(place: Place, item: ItemId) {
    later(move |ui, _| ui.file_away(item, place));
}

fn folder_menu(mtm: MainThreadMarker, place: Place) -> Vec<Retained<NSMenuItem>> {
    if let Place::Playlist(id) = place {
        return UI.with_borrow(|slot| {
            slot.as_ref().map_or_else(Vec::new, |ui| super::playlists::list_menu(mtm, &ui.library, id, &ui.actions))
        });
    }
    let Place::Folder(folder) = place else { return Vec::new() };
    return UI.with_borrow(|ui| {
        let Some(ui) = ui.as_ref() else { return Vec::new() };
        let Some(index) = folder_position(&ui.library.folder_ids, folder) else { return Vec::new() };
        let Some(lock) = ui.library.locks.get(index) else { return Vec::new() };
        let target: &AnyObject = &ui.actions;
        let item = |title: &str, icon: &str, tag: isize| {
            let item = widgets::menu_item(mtm, title, sel!(folderAt:), Some(target), tag, None);
            widgets::bind_menu_id(&item, folder);
            item.setImage(widgets::symbol(icon, 13.0).as_deref());
            return item;
        };
        let mut items = vec![
            item("Rename Folder…", "pencil", TAG_RENAME_FOLDER),
            item("Change Icon…", "face.smiling", TAG_ICON_FOLDER),
            NSMenuItem::separatorItem(mtm),
        ];
        if lock.locked {
            items.push(item("Remove Lock", "lock.open", TAG_UNLOCK_FOLDER));
            let hide = item("Hide When Locked", "eye.slash", TAG_HIDE_FOLDER);
            hide.setState(isize::from(lock.hidden));
            items.push(hide);
        } else {
            items.push(item("Lock Folder", "lock", TAG_LOCK_FOLDER));
        }
        items.push(NSMenuItem::separatorItem(mtm));
        items.push(item("Delete Folder…", "trash", TAG_DELETE_FOLDER));
        return items;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_folder_takes_no_wallpaper() {
        let entry = |place| Entry::new(place, String::new(), String::new(), "folder");
        let mut folder = entry(Place::Folder(uuid::Uuid::new_v4()));
        let open = Entry { sealed: false, ..entry(folder.place) };
        assert!(folder.takes() && folder.same(&open));
        folder.sealed = true;
        assert!(!folder.takes() && !folder.same(&open));
        assert!(entry(Place::Page(Page::Library)).takes() && !entry(Place::Page(Page::Desks)).takes());
    }

    #[test]
    fn deferred_folder_target_survives_reorder_and_rejects_removal() {
        let folder = uuid::Uuid::new_v4();
        let other = uuid::Uuid::new_v4();
        let place = Place::Folder(folder);
        assert_eq!(folder_position(&[folder, other], folder), Some(0));
        assert_eq!(folder_position(&[other, folder], folder), Some(1));
        assert_eq!(folder_position(&[other], folder), None);
        assert_ne!(place, Place::Folder(other));
    }
}
