use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSBackingStoreType, NSBox, NSBoxType, NSButton, NSCellImagePosition,
    NSControl, NSControlTextEditingDelegate, NSScreen, NSSearchFieldDelegate, NSSearchToolbarItem,
    NSSplitViewController, NSSplitViewItem, NSTextFieldDelegate, NSTextView, NSToolbar,
    NSToolbarDelegate, NSToolbarDisplayMode, NSToolbarFlexibleSpaceItemIdentifier,
    NSToolbarInspectorTrackingSeparatorItemIdentifier, NSToolbarItem, NSToolbarItemIdentifier,
    NSToolbarSidebarTrackingSeparatorItemIdentifier, NSToolbarSpaceItemIdentifier,
    NSToolbarToggleInspectorItemIdentifier, NSToolbarToggleSidebarItemIdentifier, NSView,
    NSViewController, NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility,
    NSWindowToolbarStyle,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSCopying, NSNotification, NSObject, NSObjectProtocol, NSString};

use crate::ui::workshop::details::{DetailsPanel, SIDE};
use crate::ui::workshop::grid::GridView;
use crate::ui::workshop::header::Header;
use crate::ui::workshop::popover::Popover;
use crate::ui::workshop::preview::Preview;
use crate::ui::workshop::sidebar::FilterSidebar;
use crate::ui::workshop::signin::SignInSheet;
use crate::ui::workshop::state::State;
use crate::ui::workshop::{
    search_cancelled, target, visibility_changed, window_closed, window_resized,
};
use crate::ui::{controls, layout, ns};

const WINDOW_SIZE: CGSize = CGSize::new(1500.0, 900.0);
const MIN_SIZE: CGSize = CGSize::new(1080.0, 620.0);
const SCREEN_SHARE: f64 = 0.9;
const SEARCH_WIDTH: f64 = 260.0;
const SIDEBAR_MIN: f64 = 210.0;
const SIDEBAR_MAX: f64 = 300.0;
const AUTOSAVE: &str = "LiveWallWorkshop";
const AUTOSAVE_DEV: &str = "LiveWallWorkshopDev";
const SPLIT_AUTOSAVE: &str = "LiveWallWorkshopSplit";
const SPLIT_AUTOSAVE_DEV: &str = "LiveWallWorkshopSplitDev";

pub struct Workshop {
    pub state: State,
    pub window: Retained<NSWindow>,
    pub toolbar: Toolbar,
    pub sidebar: FilterSidebar,
    pub header: Header,
    pub inspector: Retained<NSSplitViewItem>,
    pub grid: GridView,
    pub details: DetailsPanel,
    pub preview: Preview,
    pub popover: Option<Popover>,
    pub signin: Option<SignInSheet>,
    pub last_selected: Option<u64>,
    pub last_visible: Vec<usize>,
    pub details_sig: String,
    pub popover_sig: String,
    pub signin_sig: String,
    pub _observer: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    _split: Retained<NSSplitViewController>,
    _delegate: Retained<WindowDelegate>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    pub(super) struct WindowDelegate;

    unsafe impl NSObjectProtocol for WindowDelegate {}

    unsafe impl NSWindowDelegate for WindowDelegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            dispatch2::DispatchQueue::main().exec_async(window_closed);
        }

        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn occlusion_changed(&self, _notification: &NSNotification) {
            dispatch2::DispatchQueue::main().exec_async(visibility_changed);
        }

        #[unsafe(method(windowDidResize:))]
        fn resized(&self, _notification: &NSNotification) {
            dispatch2::DispatchQueue::main().exec_async(window_resized);
        }
    }
);

struct ToolbarIvars {
    items: Vec<(Retained<NSString>, Retained<NSToolbarItem>)>,
    order: Vec<Retained<NSString>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ToolbarIvars]
    struct ToolbarDelegate;

    unsafe impl NSObjectProtocol for ToolbarDelegate {}

    unsafe impl NSControlTextEditingDelegate for ToolbarDelegate {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, _control: &NSControl, _editor: &NSTextView, selector: Sel) -> Bool {
            if selector == sel!(cancelOperation:) {
                search_cancelled();
                return Bool::YES;
            }
            return Bool::NO;
        }
    }

    unsafe impl NSTextFieldDelegate for ToolbarDelegate {}

    unsafe impl NSSearchFieldDelegate for ToolbarDelegate {}

    unsafe impl NSToolbarDelegate for ToolbarDelegate {
        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn item(
            &self,
            _toolbar: &NSToolbar,
            identifier: &NSToolbarItemIdentifier,
            _insert: bool,
        ) -> Option<Retained<NSToolbarItem>> {
            self.ivars()
                .items
                .iter()
                .find(|(id, _)| **id == *identifier)
                .map(|(_, item)| item.clone())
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
    pub search: Retained<NSSearchToolbarItem>,
    pub downloads: Retained<NSButton>,
    pub account: Retained<NSButton>,
    _delegate: Retained<ToolbarDelegate>,
}

fn toolbar_item(
    mtm: MainThreadMarker,
    id: &str,
    label: &str,
    view: &NSView,
) -> Retained<NSToolbarItem> {
    let item = NSToolbarItem::initWithItemIdentifier(NSToolbarItem::alloc(mtm), &ns(id));
    item.setLabel(&ns(label));
    item.setPaletteLabel(&ns(label));
    item.setView(Some(view));
    item.setBordered(false);
    return item;
}

fn bar_button(mtm: MainThreadMarker, title: &str, icon: &str, action: Sel) -> Retained<NSButton> {
    let button = crate::ui::workshop::button(&ns(""), Some(&target(mtm)), Some(action), mtm);
    button.setImage(controls::symbol(icon).as_deref());
    button.setImagePosition(NSCellImagePosition::ImageOnly);
    button.setImageHugsTitle(true);
    button.setToolTip(Some(&ns(title)));
    button.setAccessibilityLabel(Some(&ns(title)));
    return button;
}

impl Toolbar {
    fn new(mtm: MainThreadMarker) -> Self {
        let placeholder = crate::i18n::tr("Search the Workshop");
        let search = NSSearchToolbarItem::initWithItemIdentifier(
            NSSearchToolbarItem::alloc(mtm),
            &ns("workshop.search"),
        );
        search.setLabel(&ns(&crate::i18n::tr("Search")));
        search.setPaletteLabel(&ns(&crate::i18n::tr("Search")));
        search.setToolTip(Some(&ns(&placeholder)));
        search
            .searchField()
            .setPlaceholderString(Some(&ns(&placeholder)));
        search.searchField().setSendsSearchStringImmediately(false);
        search.setPreferredWidthForSearchField(SEARCH_WIDTH);
        let downloads = bar_button(
            mtm,
            &crate::i18n::tr("Downloads"),
            "arrow.down.circle",
            sel!(downloadsPressed:),
        );
        let account = bar_button(
            mtm,
            &crate::i18n::tr("Account"),
            "person.crop.circle",
            sel!(accountPressed:),
        );
        let download_item = toolbar_item(
            mtm,
            "workshop.downloads",
            &crate::i18n::tr("Downloads"),
            &downloads,
        );
        let account_item = toolbar_item(
            mtm,
            "workshop.account",
            &crate::i18n::tr("Account"),
            &account,
        );
        let order: Vec<Retained<NSString>> = vec![
            unsafe { NSToolbarToggleSidebarItemIdentifier }.copy(),
            unsafe { NSToolbarSidebarTrackingSeparatorItemIdentifier }.copy(),
            unsafe { NSToolbarFlexibleSpaceItemIdentifier }.copy(),
            ns("workshop.search"),
            unsafe { NSToolbarSpaceItemIdentifier }.copy(),
            ns("workshop.downloads"),
            ns("workshop.account"),
            unsafe { NSToolbarInspectorTrackingSeparatorItemIdentifier }.copy(),
            unsafe { NSToolbarToggleInspectorItemIdentifier }.copy(),
        ];
        let items: Vec<(Retained<NSString>, Retained<NSToolbarItem>)> = vec![
            (ns("workshop.search"), Retained::into_super(search.clone())),
            (ns("workshop.downloads"), download_item),
            (ns("workshop.account"), account_item),
        ];
        let delegate = ToolbarDelegate::alloc(mtm).set_ivars(ToolbarIvars { items, order });
        let delegate: Retained<ToolbarDelegate> = unsafe { msg_send![super(delegate), init] };
        let owner = target(mtm);
        unsafe {
            search.searchField().setTarget(Some(&owner));
            search.searchField().setAction(Some(sel!(searchChanged:)));
            search
                .searchField()
                .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        }
        let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), &ns("workshop"));
        toolbar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        toolbar.setAllowsUserCustomization(false);
        toolbar.setAllowsDisplayModeCustomization(false);
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
        return Self {
            bar: toolbar,
            search,
            downloads,
            account,
            _delegate: delegate,
        };
    }
}

fn content(header: &NSView, grid: &NSViewController) -> Retained<NSViewController> {
    let mtm = grid.mtm();
    let root = NSView::new(mtm);
    let controller = NSViewController::new(mtm);
    controller.setView(&root);
    controller.addChildViewController(grid);
    let separator = NSBox::new(mtm);
    separator.setBoxType(NSBoxType::Separator);
    let grid = grid.view();
    for view in [header, &separator, &grid] {
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.addSubview(view);
        layout::pin_horizontal(view, &root, 0.0);
    }
    header
        .topAnchor()
        .constraintEqualToAnchor(&root.safeAreaLayoutGuide().topAnchor())
        .setActive(true);
    separator
        .topAnchor()
        .constraintEqualToAnchor(&header.bottomAnchor())
        .setActive(true);
    grid.topAnchor()
        .constraintEqualToAnchor(&separator.bottomAnchor())
        .setActive(true);
    grid.bottomAnchor()
        .constraintEqualToAnchor(&root.bottomAnchor())
        .setActive(true);
    return controller;
}

fn panes(
    sidebar: &NSViewController,
    content: &NSViewController,
    details: &NSViewController,
) -> (Retained<NSSplitViewController>, Retained<NSSplitViewItem>) {
    let sidebar_item = NSSplitViewItem::sidebarWithViewController(sidebar);
    sidebar_item.setCanCollapse(true);
    sidebar_item.setMinimumThickness(SIDEBAR_MIN);
    sidebar_item.setMaximumThickness(SIDEBAR_MAX);
    let content_item = NSSplitViewItem::splitViewItemWithViewController(content);
    let details_item = NSSplitViewItem::inspectorWithViewController(details);
    details_item.setCanCollapse(true);
    details_item.setMinimumThickness(SIDE);
    details_item.setMaximumThickness(SIDE);
    let split = NSSplitViewController::new(sidebar.mtm());
    split.addSplitViewItem(&sidebar_item);
    split.addSplitViewItem(&content_item);
    split.addSplitViewItem(&details_item);
    let name = if crate::dev::isolated() {
        SPLIT_AUTOSAVE_DEV
    } else {
        SPLIT_AUTOSAVE
    };
    split.splitView().setAutosaveName(Some(&ns(name)));
    return (split, details_item);
}

fn build_window(
    mtm: MainThreadMarker,
    split: &NSSplitViewController,
) -> (Retained<NSWindow>, Retained<WindowDelegate>) {
    let screen = NSScreen::mainScreen(mtm).or_else(|| NSScreen::screens(mtm).firstObject());
    let size = screen.map_or(WINDOW_SIZE, |screen| {
        let visible = screen.visibleFrame().size;
        return CGSize::new(
            WINDOW_SIZE.width.min(visible.width * SCREEN_SHARE),
            WINDOW_SIZE.height.min(visible.height * SCREEN_SHARE),
        );
    });
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            CGRect::new(CGPoint::ZERO, size),
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let delegate: Retained<WindowDelegate> = unsafe { msg_send![WindowDelegate::alloc(mtm), init] };
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    window.setTitle(&ns(&crate::i18n::tr("Workshop")));
    window.setTitleVisibility(NSWindowTitleVisibility::Visible);
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);
    window.setContentMinSize(MIN_SIZE);
    window.setContentViewController(Some(split));
    window.setContentSize(size);
    let name = ns(if crate::dev::isolated() {
        AUTOSAVE_DEV
    } else {
        AUTOSAVE
    });
    if !window.setFrameUsingName(&name) {
        window.center();
    }
    window.setFrameAutosaveName(&name);
    return (window, delegate);
}

impl Workshop {
    pub(super) fn create(mtm: MainThreadMarker) -> Self {
        let preview = Preview::new();
        let toolbar = Toolbar::new(mtm);
        let sidebar = FilterSidebar::new(mtm);
        let header = Header::new(mtm);
        let grid = GridView::new(mtm, preview.images());
        let details = DetailsPanel::new(mtm);
        let content = content(&header.view, &grid.controller);
        let (split, inspector) = panes(&sidebar.controller, &content, &details.controller);
        let (window, delegate) = build_window(mtm, &split);
        let clip = grid.scroll.contentView();
        let center = objc2_foundation::NSNotificationCenter::defaultCenter();
        let block = block2::RcBlock::new(|_: std::ptr::NonNull<NSNotification>| {
            crate::ui::workshop::scroll_moved();
        });
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(objc2_app_kit::NSViewBoundsDidChangeNotification),
                Some(&clip),
                None,
                &block,
            )
        };
        return Self {
            state: State::new(),
            window,
            toolbar,
            sidebar,
            header,
            inspector,
            grid,
            details,
            preview,
            popover: None,
            signin: None,
            last_selected: None,
            last_visible: Vec::new(),
            details_sig: String::new(),
            popover_sig: String::new(),
            signin_sig: String::new(),
            _observer: Some(observer),
            _split: split,
            _delegate: delegate,
        };
    }
}
