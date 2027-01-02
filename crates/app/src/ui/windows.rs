use std::path::Path;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSApplication, NSBackingStoreType, NSEvent, NSEventMask, NSImage,
    NSSplitViewController, NSSplitViewItem, NSTitlebarSeparatorStyle, NSView, NSViewController, NSWindow,
    NSWindowStyleMask, NSWindowTitleVisibility, NSWindowToolbarStyle,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSBundle, NSData};

use crate::ui::inspector::Inspector;
use crate::ui::sidebar;
use crate::ui::widgets::{self, ns};

const ICON: &[u8] = include_bytes!("../../../../resources/AppIcon.iconset/icon_512x512@2x.png");
const WINDOW_SIZE: CGSize = CGSize::new(1380.0, 860.0);
const MIN_SIZE: CGSize = CGSize::new(1120.0, 640.0);
const MIN_PAGE: CGFloat = 520.0;

pub struct Panes {
    pub split: Retained<NSSplitViewController>,
    pub inspector: Retained<NSSplitViewItem>,
}

pub fn application_icon(mtm: MainThreadMarker) {
    let bundle = NSBundle::mainBundle().bundlePath().to_string();
    if Path::new(&bundle).extension().is_some_and(|extension| extension.eq_ignore_ascii_case("app")) {
        return;
    }
    let data = NSData::with_bytes(ICON);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
    }
}

pub fn set_appearance(mtm: MainThreadMarker, mode: usize) {
    let appearance = match mode {
        1 => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
        2 => widgets::dark(),
        _ => None,
    };
    NSApplication::sharedApplication(mtm).setAppearance(appearance.as_deref());
}

pub fn panes(mtm: MainThreadMarker, side: &NSView, pages: &NSView, inspector: &Inspector) -> Panes {
    let controller = |view: &NSView| {
        let controller = NSViewController::new(mtm);
        controller.setView(view);
        return controller;
    };
    let split = NSSplitViewController::new(mtm);
    let sidebar_item = NSSplitViewItem::sidebarWithViewController(&controller(side));
    sidebar_item.setMinimumThickness(sidebar::WIDTH);
    sidebar_item.setMaximumThickness(sidebar::MAX_WIDTH);
    sidebar_item.setCanCollapse(true);
    let pages_item = NSSplitViewItem::splitViewItemWithViewController(&controller(pages));
    pages_item.setMinimumThickness(MIN_PAGE);
    // On macOS 26 the canvas goes on under the glass panels on both sides.
    if pages_item.respondsToSelector(sel!(setAutomaticallyAdjustsSafeAreaInsets:)) {
        pages_item.setAutomaticallyAdjustsSafeAreaInsets(true);
    }
    let inspector_item = NSSplitViewItem::inspectorWithViewController(&controller(&inspector.view));
    inspector_item.setMinimumThickness(Inspector::width());
    inspector_item.setMaximumThickness(Inspector::width());
    inspector_item.setCanCollapse(true);
    split.addSplitViewItem(&sidebar_item);
    split.addSplitViewItem(&pages_item);
    split.addSplitViewItem(&inspector_item);
    return Panes { split, inspector: inspector_item };
}

/// A click elsewhere takes over what was typed in a field. Buttons and tabs leave the focus where it is, so they would
/// work with the old value.
pub fn end_typing_on_click() {
    let clicked = RcBlock::new(|event: NonNull<NSEvent>| {
        let click = unsafe { event.as_ref() };
        if let Some(window) = MainThreadMarker::new().and_then(|mtm| click.window(mtm))
            && let Some(field) = widgets::typing_in(&window)
            && !field.mouse_inRect(field.convertPoint_fromView(click.locationInWindow(), None), field.bounds())
        {
            window.makeFirstResponder(None);
        }
        return event.as_ptr();
    });
    // The system keeps the monitor for as long as the app runs.
    let _ = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseDown, &clicked) };
}

pub fn main_window(mtm: MainThreadMarker, split: &NSSplitViewController) -> Retained<NSWindow> {
    let size = crate::ui::env("LW_UI_SIZE")
        .and_then(|value| {
            let (width, height) = value.split_once('x')?;
            return Some(CGSize::new(width.parse().ok()?, height.parse().ok()?));
        })
        .unwrap_or(WINDOW_SIZE);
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
    window.setTitle(&ns("LiveWall"));
    window.setTitleVisibility(NSWindowTitleVisibility::Visible);
    window.setToolbarStyle(NSWindowToolbarStyle::Unified);
    window.setTitlebarAppearsTransparent(true);
    window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
    window.setContentMinSize(MIN_SIZE);
    window.setAutorecalculatesKeyViewLoop(true);
    window.setContentViewController(Some(split));
    window.setContentSize(size);
    return window;
}
