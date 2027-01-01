use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSImage, NSMenu, NSMenuItem, NSMenuToolbarItem, NSSearchField, NSToolbar, NSToolbarDelegate,
    NSToolbarDisplayMode, NSToolbarFlexibleSpaceItemIdentifier, NSToolbarInspectorTrackingSeparatorItemIdentifier,
    NSToolbarItem, NSToolbarItemGroup, NSToolbarItemGroupSelectionMode, NSToolbarItemIdentifier,
    NSToolbarItemVisibilityPriorityHigh, NSToolbarItemVisibilityPriorityUser,
    NSToolbarSidebarTrackingSeparatorItemIdentifier, NSToolbarToggleInspectorItemIdentifier,
    NSToolbarToggleSidebarItemIdentifier, NSView,
};
use objc2_core_foundation::CGFloat;
use objc2_foundation::{NSArray, NSCopying, NSObject, NSObjectProtocol, NSString};

use crate::ui::palette::Look;
use crate::ui::state::{Filter, KINDS, Scope, ScopeTicket, Sort, desktop_name};
use crate::ui::view::Library;
use crate::ui::widgets;

const SEARCH_WIDTH: CGFloat = 170.0;
const SEARCH_HEIGHT: CGFloat = 26.0;
const ADD_WIDTH: CGFloat = 36.0;

pub struct DelegateIvars {
    items: Vec<(Retained<NSString>, Retained<NSToolbarItem>)>,
    order: Vec<Retained<NSString>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    pub struct ToolbarDelegate;

    unsafe impl NSObjectProtocol for ToolbarDelegate {}

    unsafe impl NSToolbarDelegate for ToolbarDelegate {
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn item(
            &self,
            _toolbar: &NSToolbar,
            identifier: &NSToolbarItemIdentifier,
            _insert: bool,
        ) -> Option<Retained<NSToolbarItem>> {
            self.ivars().items.iter().find(|(id, _)| **id == *identifier).map(|(_, item)| item.clone())
        }

        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn defaults(&self, _toolbar: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            NSArray::from_retained_slice(&self.ivars().order)
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed(&self, _toolbar: &NSToolbar) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            NSArray::from_retained_slice(&self.ivars().order)
        }
    }
);

pub struct Toolbar {
    pub bar: Retained<NSToolbar>,
    pub layout: Retained<NSToolbarItemGroup>,
    pub search: Retained<NSSearchField>,
    sort: Retained<NSMenuToolbarItem>,
    menu_revision: super::revisions::Revision<(Sort, Option<crate::model::ItemKind>, crate::model::Language)>,
    add: Retained<NSButton>,
    add_menu: Retained<NSMenu>,
    _delegate: Retained<ToolbarDelegate>,
}

impl Toolbar {
    pub fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let sort = NSMenuToolbarItem::initWithItemIdentifier(NSMenuToolbarItem::alloc(mtm), &widgets::ns("sort"));
        sort.setShowsIndicator(false);
        if let Some(image) = widgets::symbol("arrow.up.arrow.down", 13.0) {
            sort.setImage(Some(&image));
        }
        sort.setLabel(&widgets::ns("Sort & Filter"));
        sort.setToolTip(Some(&widgets::ns("Sort & Filter")));
        let layout = layout_group(mtm, target);
        let search = NSSearchField::new(mtm);
        search.setControlSize(objc2_app_kit::NSControlSize::Large);
        search.setPlaceholderString(Some(&widgets::ns("Search")));
        search.setSendsSearchStringImmediately(true);
        unsafe {
            search.setTarget(Some(target));
            search.setAction(Some(sel!(search:)));
        }
        let search_box = NSView::new(mtm);
        search_box.addSubview(&search);
        search.setTranslatesAutoresizingMaskIntoConstraints(false);
        search.leadingAnchor().constraintEqualToAnchor_constant(&search_box.leadingAnchor(), 4.0).setActive(true);
        search.trailingAnchor().constraintEqualToAnchor_constant(&search_box.trailingAnchor(), -4.0).setActive(true);
        search.centerYAnchor().constraintEqualToAnchor(&search_box.centerYAnchor()).setActive(true);
        search_box.widthAnchor().constraintEqualToConstant(SEARCH_WIDTH).setActive(true);
        search_box.heightAnchor().constraintEqualToConstant(SEARCH_HEIGHT).setActive(true);
        let add = widgets::button(mtm, "", Some("plus"), sel!(showAdd:), target);
        add.setToolTip(Some(&widgets::ns("Add wallpapers from files, a folder, a video link or the Workshop")));
        add.widthAnchor().constraintEqualToConstant(ADD_WIDTH).setActive(true);
        let search_item = view_item(mtm, "search", "Search", &search_box);
        let add_item = view_item(mtm, "add", "Add", &add);
        for item in [&search_item, &add_item] {
            item.setVisibilityPriority(NSToolbarItemVisibilityPriorityHigh);
        }

        let items: Vec<Retained<NSToolbarItem>> =
            vec![Retained::into_super(sort.clone()), Retained::into_super(layout.clone()), search_item, add_item];
        let order: Vec<Retained<NSString>> = unsafe {
            vec![
                NSToolbarToggleSidebarItemIdentifier.copy(),
                NSToolbarSidebarTrackingSeparatorItemIdentifier.copy(),
                NSToolbarFlexibleSpaceItemIdentifier.copy(),
                widgets::ns("layout"),
                widgets::ns("sort"),
                widgets::ns("add"),
                NSToolbarInspectorTrackingSeparatorItemIdentifier.copy(),
                NSToolbarFlexibleSpaceItemIdentifier.copy(),
                widgets::ns("search"),
                NSToolbarToggleInspectorItemIdentifier.copy(),
            ]
        };
        let items = items.into_iter().map(|item| (item.itemIdentifier(), item)).collect();
        let delegate = ToolbarDelegate::alloc(mtm).set_ivars(DelegateIvars { items, order });
        let delegate: Retained<ToolbarDelegate> = unsafe { msg_send![super(delegate), init] };
        let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), &widgets::ns("wallpapers"));
        toolbar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        toolbar.setAllowsUserCustomization(false);
        toolbar.setAllowsDisplayModeCustomization(false);
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
        return Self {
            bar: toolbar,
            layout,
            search,
            sort,
            menu_revision: super::revisions::Revision::default(),
            add,
            add_menu: add_menu(mtm, target),
            _delegate: delegate,
        };
    }

    pub fn sync(&self, mtm: MainThreadMarker, filter: &Filter, look: &Look, target: &AnyObject) {
        self.menu_revision.changed((filter.sort, filter.kind, crate::i18n::active()), || {
            self.sort.setMenu(&sort_menu(mtm, filter, target));
        });
        self.layout.setSelectedIndex(isize::from(filter.list || filter.playlist.is_some()));
        widgets::prominent(&self.add, &look.colors);
    }

    // Sorting, the layout and the search are about the library; other pages have nothing to sort.
    pub fn enable(&self, library: bool, playlist: bool) {
        self.sort.setEnabled(library && !playlist);
        self.layout.setEnabled(library && !playlist);
        self.search.setEnabled(library);
    }

    pub fn set_add_enabled(&self, enabled: bool) {
        self.add.setEnabled(enabled);
    }

    pub fn keep_toggles_visible(&self) {
        let toggles = unsafe { [NSToolbarToggleInspectorItemIdentifier, NSToolbarToggleSidebarItemIdentifier] };
        for item in self.bar.items().to_vec() {
            if toggles.iter().any(|toggle| *item.itemIdentifier() == **toggle) {
                item.setVisibilityPriority(NSToolbarItemVisibilityPriorityUser);
            }
        }
    }

    pub fn add_parts(&self) -> (Retained<NSButton>, Retained<NSMenu>) {
        return (self.add.clone(), self.add_menu.clone());
    }
}

pub fn drop_down(button: &NSButton, menu: &NSMenu) {
    let height = button.bounds().size.height;
    menu.popUpMenuPositioningItem_atLocation_inView(
        None,
        objc2_core_foundation::CGPoint::new(0.0, height + 6.0),
        Some(button),
    );
}

fn view_item(mtm: MainThreadMarker, id: &str, title: &str, view: &NSView) -> Retained<NSToolbarItem> {
    let item = NSToolbarItem::initWithItemIdentifier(NSToolbarItem::alloc(mtm), &widgets::ns(id));
    item.setView(Some(view));
    item.setLabel(&widgets::ns(title));
    return item;
}

fn layout_group(mtm: MainThreadMarker, target: &AnyObject) -> Retained<NSToolbarItemGroup> {
    let images: Vec<Retained<NSImage>> =
        ["square.grid.2x2", "list.bullet"].iter().filter_map(|name| widgets::symbol(name, 13.0)).collect();
    let labels = [widgets::ns("Grid"), widgets::ns("List")];
    let group = unsafe {
        NSToolbarItemGroup::groupWithItemIdentifier_images_selectionMode_labels_target_action(
            &widgets::ns("layout"),
            &NSArray::from_retained_slice(&images),
            NSToolbarItemGroupSelectionMode::SelectOne,
            Some(&NSArray::from_retained_slice(&labels)),
            Some(target),
            Some(sel!(layout:)),
            mtm,
        )
    };
    group.setSelectedIndex(0);
    return group;
}

fn entry(
    mtm: MainThreadMarker,
    title: &str,
    action: Sel,
    tag: isize,
    checked: bool,
    target: &AnyObject,
) -> Retained<NSMenuItem> {
    let item = widgets::menu_item(mtm, title, action, Some(target), tag, None);
    item.setState(isize::from(checked));
    return item;
}

fn title_entry(mtm: MainThreadMarker, title: &str, icon: &str) -> Retained<NSMenuItem> {
    let item = NSMenuItem::new(mtm);
    item.setTitle(&widgets::raw(title));
    if let Some(image) = widgets::symbol(icon, 12.0) {
        item.setImage(Some(&image));
    }
    return item;
}

fn header(mtm: MainThreadMarker, title: &str) -> Retained<NSMenuItem> {
    return NSMenuItem::sectionHeaderWithTitle(&widgets::ns(title), mtm);
}

fn separator(mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    return NSMenuItem::separatorItem(mtm);
}

fn menu(mtm: MainThreadMarker, items: &[Retained<NSMenuItem>]) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for item in items {
        menu.addItem(item);
    }
    return menu;
}

fn bind_scope(item: &NSMenuItem, scope: Scope, library: &Library) {
    if let Some(ticket) = library.scope_ticket(scope).and_then(|ticket| serde_json::to_string(&ticket).ok()) {
        unsafe { item.setRepresentedObject(Some(&widgets::raw(&ticket))) };
    } else {
        item.setEnabled(false);
        item.setToolTip(Some(&widgets::ns("Space identity unavailable; choose Default Wallpaper.")));
    }
}

pub(super) fn scope_ticket_choice(item: &NSMenuItem, library: &Library) -> Option<ScopeTicket> {
    let payload = item.representedObject()?.downcast::<NSString>().ok()?;
    let ticket = serde_json::from_str::<ScopeTicket>(&payload.to_string()).ok()?;
    library.resolve_scope_ticket(&ticket)?;
    Some(ticket)
}

pub(super) fn scope_choice(item: &NSMenuItem, library: &Library) -> Option<Scope> {
    let ticket = scope_ticket_choice(item, library)?;
    library.resolve_scope_ticket(&ticket)
}

pub(super) type ScopeKey =
    (Scope, usize, Vec<String>, Option<super::state::PrimaryScopeTicket>, crate::model::Language);
pub(super) fn scope_key(library: &Library, scope: Scope) -> ScopeKey {
    (scope, library.desktops, library.spaces.clone(), library.primary_ticket.clone(), crate::i18n::active())
}

pub fn scope_menu(
    mtm: MainThreadMarker,
    library: &Library,
    current: Scope,
    title: &str,
    action: Sel,
    target: &AnyObject,
) -> Retained<NSMenu> {
    let all = entry(
        mtm,
        "Default for Unassigned Displays and Desktops",
        action,
        Scope::All.tag(),
        current == Scope::All,
        target,
    );
    bind_scope(&all, Scope::All, library);
    let mut items = vec![title_entry(mtm, title, "display"), all, separator(mtm)];
    for space in 0..library.desktops {
        let scope = Scope::Space(space);
        let item = entry(mtm, &desktop_name(space), action, scope.tag(), current == scope, target);
        bind_scope(&item, scope, library);
        items.push(item);
    }
    return menu(mtm, &items);
}

fn sort_menu(mtm: MainThreadMarker, filter: &Filter, target: &AnyObject) -> Retained<NSMenu> {
    let mut items = vec![header(mtm, "Sort By")];
    for (position, (sort, title)) in Sort::ALL.iter().enumerate() {
        let tag = isize::try_from(position).unwrap_or(0);
        items.push(entry(mtm, title, sel!(sort:), tag, filter.sort == *sort, target));
    }
    items.push(separator(mtm));
    items.push(header(mtm, "Show"));
    for (position, (kind, title)) in KINDS.iter().enumerate() {
        let tag = isize::try_from(position).unwrap_or(0);
        items.push(entry(mtm, title, sel!(kind:), tag, filter.kind == *kind, target));
    }
    return menu(mtm, &items);
}

fn add_menu(mtm: MainThreadMarker, target: &AnyObject) -> Retained<NSMenu> {
    let items = [
        entry(mtm, "From Files…", sel!(addFiles:), 0, false, target),
        entry(mtm, "From Folder…", sel!(addFiles:), 1, false, target),
        entry(mtm, "From Video Link…", sel!(download:), 0, false, target),
        entry(mtm, "From Wallpaper Engine Workshop…", sel!(showWorkshop:), 0, false, target),
    ];
    for (item, icon) in
        items.iter().zip(["doc.badge.plus", "folder.badge.plus", "link.badge.plus", "square.grid.3x3.topleft.filled"])
    {
        if let Some(image) = widgets::symbol(icon, 13.0) {
            item.setImage(Some(&image));
        }
    }
    return menu(
        mtm,
        &[
            header(mtm, "Add Wallpapers"),
            items[0].clone(),
            items[1].clone(),
            separator(mtm),
            items[2].clone(),
            items[3].clone(),
        ],
    );
}
