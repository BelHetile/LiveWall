use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSButton, NSClipView, NSColor, NSDragOperation,
    NSDraggingContext, NSDraggingInfo, NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent,
    NSEventModifierFlags, NSImage, NSImageView, NSLayoutAttribute, NSMenu, NSPasteboardItem, NSScrollView,
    NSSegmentSwitchTracking, NSSegmentedControl, NSStackView, NSTextAlignment, NSTextField, NSTrackingArea,
    NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSArray, NSNumber, NSObjectProtocol, NSPoint, NSString};
use objc2_quartz_core::{
    CAGradientLayer, CALayer, CAMediaTiming, CAMediaTimingFunction, CATransaction, CATransform3D,
    CATransform3DIdentity, CATransition, kCAGravityResizeAspectFill, kCAMediaTimingFunctionEaseIn,
    kCAMediaTimingFunctionEaseInEaseOut, kCAMediaTimingFunctionEaseOut, kCATransitionFade,
};

use crate::i18n::{Arg, text, tr, trf};
use crate::model::{ItemId, ItemKind};
use crate::ui::palette::{Theme, is_dark};
use crate::ui::state::{Filter, KINDS, Marker, Scope, markers};
use crate::ui::view::{Download, Item, Library, Stage};
use crate::ui::widgets::{self, Passive, Weight};
use crate::ui::{actions, drop, later, menus, player};

pub const TILE_ASPECT: CGFloat = 10.0 / 16.0;
const PADDING: CGFloat = 16.0;
const MIN_TILE: CGFloat = 240.0;
const COLUMN_GAP: CGFloat = 16.0;
const ROW_GAP: CGFloat = 22.0;
const LABEL_HEIGHT: CGFloat = 42.0;
const RADIUS: CGFloat = 16.0;
const RING_GAP: CGFloat = 5.0;
const ROW_HEIGHT: CGFloat = 78.0;
const ROW_ART: CGFloat = 96.0;
const MORPH: f64 = 0.3;
const STATUS_WIDTH: CGFloat = 280.0;
const STATUS_BAR: CGFloat = 4.0;
const FADE_IN: f64 = 0.24;
const FADE_OUT: f64 = 0.18;
const SELECT: f64 = 0.22;
const CHIPS: f64 = 0.22;
const SCROLL_MIN: f64 = 0.16;
const SCROLL_MAX: f64 = 0.35;
const TARGET_INSET: CGFloat = 10.0;
const TARGET_BORDER: CGFloat = 3.0;
const TOP: CGFloat = 14.0;
const CHIPS_TOP: CGFloat = 10.0;
const PLAYLIST_ROOM: CGFloat = 126.0;
const CHIPS_ROOM: CGFloat = 52.0;
const DRAG_START: CGFloat = 5.0;
const LIFTED: CGFloat = 170.0;
const PUT: CGSize = CGSize::new(86.0, 26.0);
const WAY: CGFloat = 226.0;

fn ease_out() -> Retained<CAMediaTimingFunction> {
    return CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionEaseOut });
}

fn ease_in() -> Retained<CAMediaTimingFunction> {
    return CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionEaseIn });
}

fn ease_in_out() -> Retained<CAMediaTimingFunction> {
    return CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionEaseInEaseOut });
}

fn chip_key(markers: &[Marker]) -> Vec<(&'static str, String, bool)> {
    return markers.iter().map(|marker| (marker.icon, marker.text.clone(), marker.active)).collect();
}

fn overall(downloads: &[Download]) -> f64 {
    if downloads.is_empty() {
        return 0.0;
    }
    let count = f64::from(u32::try_from(downloads.len()).unwrap_or(u32::MAX));
    return downloads.iter().map(|download| download.percent).sum::<f64>() / count;
}

fn download_line(download: &Download) -> String {
    return match download.stage {
        Stage::Preparing => tr("Getting video info…"),
        Stage::Connecting => tr("Connecting to Steam…"),
        Stage::SignIn => tr("Waiting for you to sign in to Steam…"),
        Stage::Merging => tr("Merging video and audio…"),
        Stage::Importing => tr("Adding to library…"),
        Stage::Downloading => {
            let mut parts = vec![trf("Downloading %@", &[text(format!("{:.0}%", download.percent * 100.0))])];
            if let Some(speed) = download.speed.filter(|speed| *speed > 0.0) {
                parts.push(format!("{:.1} MB/s", speed / 1_048_576.0));
            }
            if let Some(eta) = download.eta.filter(|eta| eta.is_finite() && *eta >= 0.0) {
                parts.push(trf("%@ left", &[text(clock(eta))]));
            }
            parts.join(" · ")
        }
    };
}

fn clock(seconds: f64) -> String {
    let total = std::time::Duration::try_from_secs_f64(seconds.round()).map_or(0, |duration| duration.as_secs());
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        return format!("{hours}:{minutes:02}:{seconds:02}");
    }
    return format!("{minutes}:{seconds:02}");
}

#[derive(Clone, Copy, Debug)]
struct ListGeometry {
    name_x: CGFloat,
    name_width: CGFloat,
    art_x: CGFloat,
    columns: [Option<(CGFloat, CGFloat)>; 4],
}

fn list_geometry(width: CGFloat, ranked: bool) -> ListGeometry {
    let extra = if ranked { 30.0 } else { 0.0 };
    let name_x = ROW_ART + 24.0 + extra;
    let available = (width - name_x - 12.0).max(0.0);
    // Keep the title legible; drop secondary columns at smaller widths.
    let widths = if available >= 480.0 {
        [82.0, 100.0, 72.0, 96.0]
    } else if available >= 330.0 {
        [82.0, 0.0, 72.0, 88.0]
    } else if available >= 220.0 {
        [0.0, 0.0, 72.0, 0.0]
    } else {
        [0.0; 4]
    };
    let reserved: CGFloat = widths.iter().filter(|width| **width > 0.0).map(|width| width + 8.0).sum();
    let name_width = (available - reserved).max(60.0);
    let mut next = name_x + name_width + 8.0;
    let columns = widths.map(|width| {
        if width == 0.0 {
            return None;
        }
        let cell = Some((next, width));
        next += width + 8.0;
        cell
    });
    ListGeometry { name_x, name_width, art_x: 10.0 + extra, columns }
}

// Departing rows still in the visible Library may animate out when a filter
// changes. An item missing from the locked projection must disappear now.
fn remove_departure(sealing: bool, allowed: Option<&HashSet<ItemId>>, id: ItemId) -> bool {
    sealing || allowed.is_some_and(|ids| !ids.contains(&id))
}

#[derive(Clone, Copy)]
struct RowContext<'a> {
    list: bool,
    rank: Option<usize>,
    current: bool,
    schedule: Option<&'a str>,
    calendar: bool,
}

struct RowDetails {
    rank: Retained<NSTextField>,
    columns: [Retained<NSTextField>; 4],
    ranked: bool,
}

impl RowDetails {
    fn new(mtm: MainThreadMarker) -> Self {
        let rank = widgets::raw_label(mtm, "", 12.0, &Weight::Medium, &NSColor::secondaryLabelColor());
        rank.setAlignment(NSTextAlignment::Center);
        let columns = std::array::from_fn(|_| {
            widgets::raw_label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor())
        });
        for field in &columns {
            field.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
        }
        Self { rank, columns, ranked: false }
    }

    fn place(&self, list: bool, geometry: ListGeometry) {
        self.rank.setHidden(!list || !self.ranked);
        self.rank.setFrame(CGRect::new(CGPoint::new(1.0, 30.0), CGSize::new(35.0, 19.0)));
        for (field, coords) in self.columns.iter().zip(geometry.columns) {
            field.setHidden(!list || coords.is_none());
            if let Some((x, width)) = coords {
                field.setFrame(CGRect::new(CGPoint::new(x, 30.0), CGSize::new(width, 18.0)));
            }
        }
    }

    fn remove(&self) {
        self.rank.removeFromSuperview();
        for field in &self.columns {
            field.removeFromSuperview();
        }
    }
}

struct ListHeader {
    view: Retained<NSView>,
    rank: Retained<NSTextField>,
    name: Retained<NSButton>,
    columns: [Retained<NSButton>; 4],
}

impl ListHeader {
    fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let view = NSView::new(mtm);
        let button = |title, tag| {
            let control = widgets::compact(mtm, title, Some(sel!(tableHeader:)), Some(target));
            control.setTag(tag);
            control.setBordered(false);
            control.setFont(Some(&widgets::font(11.0, &Weight::Semibold)));
            control.setAlignment(NSTextAlignment::Left);
            control
        };
        let rank = widgets::raw_label(mtm, "#", 11.0, &Weight::Medium, &NSColor::secondaryLabelColor());
        let name = button("Name", 0);
        let columns = [button("Type", 1), button("Folder", 2), button("Size", 3), button("Added", 4)];
        view.addSubview(&rank);
        view.addSubview(&name);
        for column in &columns {
            view.addSubview(column);
        }
        view.setHidden(true);
        Self { view, rank, name, columns }
    }

    fn sync(&self, filter: &Filter, calendar: bool) {
        use super::state::Sort;
        let ordered = filter.playlist.is_some();
        let name = match filter.sort {
            Sort::NameAscending => '↑',
            Sort::NameDescending => '↓',
            _ => ' ',
        };
        let size = match filter.sort {
            Sort::Smallest => '↑',
            Sort::Largest => '↓',
            _ => ' ',
        };
        let added = match filter.sort {
            Sort::Oldest => '↑',
            Sort::Newest => '↓',
            _ => ' ',
        };
        let sort_label = |button: &NSButton, label: &str, arrow: char| {
            let title = if !ordered && arrow != ' ' { format!("{} {arrow}", tr(label)) } else { tr(label) };
            button.setTitle(&widgets::raw(&title));
            button.setEnabled(!ordered);
            button.setToolTip(Some(&widgets::ns(if ordered { "Playlist order is fixed" } else { "Click to sort" })));
        };
        sort_label(&self.name, "Name", name);
        sort_label(&self.columns[2], "Size", size);
        sort_label(&self.columns[3], if calendar { "Schedule" } else { "Added" }, added);
        self.columns[0].setTitle(&widgets::raw(&format!(
            "{} {}",
            tr("Type"),
            if filter.kind.is_some() { "✓" } else { "▾" }
        )));
        self.columns[0].setEnabled(true);
        self.columns[0].setToolTip(Some(&widgets::ns("Filter by wallpaper type")));
        self.columns[1].setTitle(&widgets::raw(&format!(
            "{} {}",
            tr("Folder"),
            if filter.folder.is_some() { "✓" } else { "▾" }
        )));
        self.columns[1].setEnabled(!ordered);
        self.columns[1].setToolTip(Some(&widgets::ns("Filter by folder")));
    }

    fn column(&self, sender: &NSButton) -> Option<isize> {
        if self.view.isHidden() || !sender.isEnabled() || sender.isHidden() {
            return None;
        }
        if std::ptr::eq(sender, &raw const *self.name) {
            return Some(0);
        }
        self.columns
            .iter()
            .position(|column| std::ptr::eq(sender, &raw const **column))
            .and_then(|index| isize::try_from(index + 1).ok())
    }

    fn place(&self, width: CGFloat, y: CGFloat, list: bool, ranked: bool) {
        self.view.setHidden(!list);
        if !list {
            return;
        }
        let geometry = list_geometry(width, ranked);
        self.view.setFrame(CGRect::new(CGPoint::new(PADDING, y), CGSize::new(width, 25.0)));
        self.rank.setHidden(!ranked);
        self.rank.setFrame(CGRect::new(CGPoint::new(8.0, 4.0), CGSize::new(22.0, 16.0)));
        self.name.setFrame(CGRect::new(CGPoint::new(geometry.name_x, 1.0), CGSize::new(geometry.name_width, 23.0)));
        for (field, coords) in self.columns.iter().zip(geometry.columns) {
            field.setHidden(coords.is_none());
            if let Some((x, width)) = coords {
                field.setFrame(CGRect::new(CGPoint::new(x, 1.0), CGSize::new(width, 23.0)));
            }
        }
    }
}

fn schedule_labels(playlist: &crate::model::Playlist) -> HashMap<ItemId, String> {
    use crate::model::PlaylistSchedule;
    let mut labels: HashMap<ItemId, Vec<String>> = HashMap::new();
    match &playlist.schedule {
        PlaylistSchedule::Daily { slots } => {
            let time = |minute: u16| format!("{:02}:{:02}", minute / 60, minute % 60);
            for (at, slot) in slots.iter().enumerate() {
                let end = slots.get(at + 1).map_or(1440, |next| next.start_minute);
                labels.entry(slot.item).or_default().push(format!("{}–{}", time(slot.start_minute), time(end)));
            }
        }
        PlaylistSchedule::Weekly { days } => {
            for (day, id) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].into_iter().zip(days) {
                if let Some(id) = id {
                    labels.entry(*id).or_default().push(tr(day));
                }
            }
        }
        _ => {}
    }
    labels.into_iter().map(|(id, labels)| (id, labels.join(" · "))).collect()
}

pub struct TileIvars {
    index: Cell<usize>,
    ident: ItemId,
    plate: Retained<CALayer>,
    clip: Retained<CALayer>,
    image: Retained<CALayer>,
    bar: Retained<CALayer>,
    progress: Cell<Option<f64>>,
    ring: Retained<CALayer>,
    highlight: Retained<CALayer>,
    chips: Retained<NSStackView>,
    chip_views: RefCell<Vec<Retained<NSView>>>,
    name: Retained<NSTextField>,
    meta: Retained<NSTextField>,
    texts: RefCell<(String, String)>,
    thumb: RefCell<Option<Retained<NSImage>>>,
    accent: RefCell<Retained<NSColor>>,
    chips_key: RefCell<Vec<(&'static str, String, bool)>>,
    selected: Cell<bool>,
    painted: Cell<bool>,
    hovered: Cell<bool>,
    list: Cell<bool>,
    fresh: Cell<bool>,
    stale: Cell<bool>,
    ready: Cell<bool>,
    put: RefCell<Option<Retained<NSButton>>>,
    pressed: Cell<Option<CGPoint>>,
    details: RefCell<Option<RowDetails>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TileIvars]
    pub struct TileView;

    impl TileView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let Some(index) = super::library_actions::visible_index(self.ivars().ident) else { return };
            self.ivars().pressed.set(Some(event.locationInWindow()));
            crate::ui::focus();
            crate::ui::select(Some(index));
            if event.clickCount() >= 2 {
                actions::apply(index);
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.lift(event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            self.ivars().pressed.set(None);
        }

        #[unsafe(method(put:))]
        fn put(&self, _sender: Option<&AnyObject>) {
            if let Some(index) = super::library_actions::visible_index(self.ivars().ident) {
                actions::apply(index);
            }
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, _event: &NSEvent) -> Option<Retained<NSMenu>> {
            if let Some(index) = super::library_actions::visible_index(self.ivars().ident) {
                crate::ui::select(Some(index));
                menus::context_menu(self.mtm(), index)
            } else {
                None
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.hover(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.hover(false);
        }
    }

    unsafe impl NSObjectProtocol for TileView {}

    unsafe impl NSDraggingSource for TileView {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn allowed(&self, _session: &NSDraggingSession, context: NSDraggingContext) -> NSDragOperation {
            if context == NSDraggingContext::WithinApplication { NSDragOperation::Copy } else { NSDragOperation::None }
        }

        #[unsafe(method(draggingSession:willBeginAtPoint:))]
        fn began(&self, _session: &NSDraggingSession, _point: NSPoint) {
            later(|ui, _| ui.lifted(true));
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn ended(&self, _session: &NSDraggingSession, _point: NSPoint, _operation: NSDragOperation) {
            later(|ui, _| ui.lifted(false));
        }
    }
);

impl TileView {
    // Picks the wallpaper up, to be dropped on a desktop, the lock screen or a folder.
    fn lift(&self, event: &NSEvent) {
        let ivars = self.ivars();
        let Some(origin) = ivars.pressed.get() else { return };
        if super::library_actions::visible_index(ivars.ident).is_none() {
            ivars.pressed.set(None);
            return;
        }
        let now = event.locationInWindow();
        if (now.x - origin.x).hypot(now.y - origin.y) < DRAG_START {
            return;
        }
        ivars.pressed.set(None);
        let note = NSPasteboardItem::new();
        note.setString_forType(&widgets::raw(&ivars.ident.to_string()), &drop::wallpaper());
        if let Some(ticket) = super::playlists::capture_reorder(ivars.ident)
            && let Ok(payload) = serde_json::to_string(&ticket)
        {
            note.setString_forType(&widgets::raw(&payload), &drop::playlist_order());
        }
        let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), ProtocolObject::from_ref(&*note));
        let thumb = ivars.thumb.borrow().clone();
        let shape = thumb.as_ref().map(|image| image.size()).filter(|size| size.width > 0.0 && size.height > 0.0);
        let aspect = shape.map_or(TILE_ASPECT, |size| size.height / size.width);
        let size = CGSize::new(LIFTED, LIFTED * aspect);
        let point = self.convertPoint_fromView(now, None);
        let origin = CGPoint::new(point.x - size.width / 2.0, point.y - size.height / 2.0);
        let contents = thumb.as_deref().map(AsRef::<AnyObject>::as_ref);
        unsafe { item.setDraggingFrame_contents(CGRect::new(origin, size), contents) };
        let items = NSArray::from_retained_slice(&[item]);
        self.beginDraggingSessionWithItems_event_source(&items, event, ProtocolObject::from_ref(self));
    }

    // The quickest way to a wallpaper: one click on the button that shows under the pointer.
    fn offer(&self, on: bool) {
        let ivars = self.ivars();
        let on = on && ivars.ready.get() && !ivars.list.get();
        if on && ivars.put.borrow().is_none() {
            let button = widgets::compact(self.mtm(), "Set", Some(sel!(put:)), Some(self));
            button.setControlSize(objc2_app_kit::NSControlSize::Regular);
            button.setHidden(true);
            button.setAlphaValue(0.0);
            self.addSubview(&button);
            *ivars.put.borrow_mut() = Some(button);
        }
        let Some(button) = ivars.put.borrow().clone() else { return };
        let bottom = ivars.plate.frame().size.height;
        button.setFrame(CGRect::new(CGPoint::new(10.0, bottom - PUT.height - 10.0), PUT));
        widgets::reveal(&button, on);
    }

    fn new(mtm: MainThreadMarker, index: usize, library: &Library, scope: Scope, theme: &Theme) -> Retained<Self> {
        let item = &library.items[index];
        let dark = is_dark(&objc2_app_kit::NSApplication::sharedApplication(mtm).effectiveAppearance());

        let plate = CALayer::new();
        plate.setShadowColor(Some(&widgets::cg(mtm, &NSColor::blackColor())));
        plate.setShadowOpacity(if dark { 0.4 } else { 0.14 });
        plate.setShadowRadius(8.0);
        plate.setShadowOffset(CGSize::new(0.0, 3.0));
        plate.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::windowBackgroundColor())));
        let clip = CALayer::new();
        clip.setMasksToBounds(true);
        clip.setBorderWidth(0.5);
        clip.setBorderColor(Some(&widgets::cg(mtm, &theme.hairline)));
        clip.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::quaternaryLabelColor())));
        let image = CALayer::new();
        image.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
        if let Some(thumb) = &item.image {
            unsafe { image.setContents(Some(thumb)) };
        }
        clip.addSublayer(&image);
        let bar = CALayer::new();
        bar.setBackgroundColor(Some(&widgets::cg(mtm, &theme.accent)));
        bar.setHidden(true);
        clip.addSublayer(&bar);
        plate.addSublayer(&clip);

        let ring = CALayer::new();
        ring.setBorderColor(Some(&widgets::cg(mtm, &theme.accent)));
        ring.setOpacity(0.0);
        let highlight = CALayer::new();
        highlight.setBackgroundColor(Some(&widgets::cg(mtm, &theme.accent_soft)));
        highlight.setCornerRadius(12.0);
        highlight.setOpacity(0.0);

        let marker_list = markers(library, index, scope);
        let chip_views: Vec<Retained<NSView>> =
            marker_list.iter().map(|marker| widgets::chip(mtm, marker, theme)).collect();
        let chip_refs: Vec<&NSView> = chip_views.iter().map(|view| &**view).collect();
        let chips = widgets::stack(mtm, &chip_refs, false, 5.0);
        chips.setWantsLayer(true);

        let name = widgets::raw_label(mtm, &item.title, 13.0, &Weight::Medium, &NSColor::labelColor());
        let meta = widgets::raw_label(mtm, &meta_line(item), 11.0, &Weight::Regular, &NSColor::tertiaryLabelColor());

        let this = Self::alloc(mtm).set_ivars(TileIvars {
            index: Cell::new(index),
            ident: item.id,
            plate,
            clip,
            image,
            bar,
            progress: Cell::new(item.progress),
            ring,
            highlight,
            chips,
            chip_views: RefCell::new(chip_views),
            name,
            meta,
            texts: RefCell::new((item.title.clone(), meta_line(item))),
            thumb: RefCell::new(item.image.clone()),
            accent: RefCell::new(theme.accent.clone()),
            chips_key: RefCell::new(chip_key(&marker_list)),
            selected: Cell::new(false),
            painted: Cell::new(false),
            hovered: Cell::new(false),
            list: Cell::new(false),
            fresh: Cell::new(true),
            stale: Cell::new(false),
            ready: Cell::new(item.playable),
            put: RefCell::new(None),
            pressed: Cell::new(None),
            details: RefCell::new(None),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        let ivars = this.ivars();
        if let Some(layer) = this.layer() {
            layer.addSublayer(&ivars.highlight);
            layer.addSublayer(&ivars.ring);
            layer.addSublayer(&ivars.plate);
        }
        this.addSubview(&ivars.chips);
        this.addSubview(&ivars.name);
        this.addSubview(&ivars.meta);
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                CGRect::ZERO,
                options,
                Some(&this),
                None,
            )
        };
        this.addTrackingArea(&area);
        return this;
    }

    fn row_details(&self, library: &Library, index: usize, row: RowContext<'_>) {
        let RowContext { list, rank, current, schedule, calendar } = row;
        let mut details = self.ivars().details.borrow_mut();
        if !list {
            if let Some(old) = details.take() {
                old.remove();
            }
            return;
        }
        let details = details.get_or_insert_with(|| {
            let details = RowDetails::new(self.mtm());
            self.addSubview(&details.rank);
            for column in &details.columns {
                self.addSubview(column);
            }
            details
        });
        let item = &library.items[index];
        details.ranked = rank.is_some();
        let rank = rank.map_or_else(String::new, |ordinal| {
            if current { format!("▶ {}", ordinal + 1) } else { (ordinal + 1).to_string() }
        });
        details.rank.setStringValue(&widgets::raw(&rank));
        let folder =
            item.folder.and_then(|folder| library.folders.get(folder)).cloned().unwrap_or_else(|| tr("Unfiled"));
        let size = if item.bytes > 0 { super::state::size_text(item.bytes) } else { "—".into() };
        let added = if calendar {
            schedule.unwrap_or("—").to_owned()
        } else {
            item.added.to_zoned(jiff::tz::TimeZone::system()).strftime("%-d.%m.%Y").to_string()
        };
        let kind = super::storage_ui::storage_badge(item)
            .map_or_else(|| tr(kind_name(item.kind)), |badge| format!("{} · {}", tr(kind_name(item.kind)), tr(badge)));
        for (label, value) in details.columns.iter().zip([kind, folder, size, added]) {
            if label.stringValue().to_string() != value {
                label.setStringValue(&widgets::raw(&value));
            }
            label.setToolTip(Some(&widgets::raw(&value)));
        }
        details.rank.setToolTip(current.then(|| widgets::ns("Now Playing")).as_deref());
    }

    fn place(&self, frame: CGRect, list: bool, animate: bool) {
        let ivars = self.ivars();
        ivars.list.set(list);
        let animate = animate && !ivars.fresh.replace(false);
        let width = frame.size.width;
        let chips = ivars.chips.fittingSize();
        let geometry = list_geometry(width, ivars.details.borrow().as_ref().is_some_and(|details| details.ranked));
        let detailed = list && geometry.columns.iter().any(Option::is_some);
        if let Some(details) = ivars.details.borrow().as_ref() {
            details.place(list, geometry);
        }
        let (art, radius) = if list {
            (CGRect::new(CGPoint::new(geometry.art_x, 9.0), CGSize::new(ROW_ART, ROW_ART * TILE_ASPECT)), 8.0)
        } else {
            (CGRect::new(CGPoint::ZERO, CGSize::new(width, width * TILE_ASPECT)), RADIUS)
        };
        let ring = CGRect::new(
            CGPoint::new(art.origin.x - RING_GAP, art.origin.y - RING_GAP),
            CGSize::new(art.size.width + RING_GAP * 2.0, art.size.height + RING_GAP * 2.0),
        );
        let border = if list { 0.0 } else { 3.0 };
        let highlight = CGRect::new(CGPoint::ZERO, frame.size);
        let (name, meta, chip_frame) = if list {
            let text = geometry.name_x;
            let room = if detailed { geometry.name_width } else { (width - text - chips.width - 28.0).max(60.0) };
            let chip_frame = if detailed {
                CGRect::new(CGPoint::new(text, 41.0), CGSize::new(chips.width.min(room), chips.height))
            } else {
                CGRect::new(
                    CGPoint::new((width - chips.width - 14.0).max(text), (ROW_HEIGHT - chips.height) / 2.0),
                    chips,
                )
            };
            (
                CGRect::new(CGPoint::new(text, 21.0), CGSize::new(room, 18.0)),
                CGRect::new(CGPoint::new(text, 41.0), CGSize::new(room, 15.0)),
                chip_frame,
            )
        } else {
            let top = art.size.height + 9.0;
            (
                CGRect::new(CGPoint::new(4.0, top), CGSize::new(width - 8.0, 18.0)),
                CGRect::new(CGPoint::new(4.0, top + 18.0), CGSize::new(width - 8.0, 15.0)),
                CGRect::new(CGPoint::new(10.0, 10.0), chips),
            )
        };
        let layers = {
            ivars.meta.setHidden(detailed && chips.width > 0.0);
            let plate = ivars.plate.clone();
            let clip = ivars.clip.clone();
            let image = ivars.image.clone();
            let ring_layer = ivars.ring.clone();
            let highlight_layer = ivars.highlight.clone();
            move || {
                plate.setFrame(art);
                plate.setCornerRadius(radius);
                clip.setFrame(CGRect::new(CGPoint::ZERO, art.size));
                clip.setCornerRadius(radius);
                put(&image, CGRect::new(CGPoint::ZERO, art.size));
                put(&ring_layer, ring);
                ring_layer.setCornerRadius(radius + RING_GAP);
                ring_layer.setBorderWidth(border);
                highlight_layer.setFrame(highlight);
            }
        };
        if animate {
            let this = self.retain();
            let chips_view = ivars.chips.clone();
            let name_view = ivars.name.clone();
            let meta_view = ivars.meta.clone();
            let group = RcBlock::new(move |context: NonNull<NSAnimationContext>| {
                let context = unsafe { context.as_ref() };
                context.setDuration(MORPH);
                context.setTimingFunction(Some(&ease_in_out()));
                context.setAllowsImplicitAnimation(true);
                this.animator().setFrame(frame);
                chips_view.setFrame(chip_frame);
                name_view.setFrame(name);
                meta_view.setFrame(meta);
                CATransaction::begin();
                CATransaction::setAnimationDuration(MORPH);
                CATransaction::setAnimationTimingFunction(Some(&ease_in_out()));
                layers();
                CATransaction::commit();
            });
            NSAnimationContext::runAnimationGroup(&group);
        } else {
            self.setFrame(frame);
            ivars.chips.setFrame(chip_frame);
            ivars.name.setFrame(name);
            ivars.meta.setFrame(meta);
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            layers();
            CATransaction::commit();
        }
        self.paint_selection();
        self.paint_progress();
    }

    fn paint_progress(&self) {
        let ivars = self.ivars();
        let Some(fraction) = ivars.progress.get() else {
            ivars.bar.setHidden(true);
            return;
        };
        let width = ivars.clip.bounds().size.width * fraction.clamp(0.0, 1.0);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        ivars.bar.setHidden(false);
        ivars.bar.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(width, 3.0)));
        CATransaction::commit();
    }

    fn hover(&self, on: bool) {
        let ivars = self.ivars();
        ivars.hovered.set(on);
        self.offer(on);
        let scale = if on && !ivars.list.get() { 1.03 } else { 1.0 };
        CATransaction::begin();
        CATransaction::setAnimationDuration(0.22);
        CATransaction::setAnimationTimingFunction(Some(&CAMediaTimingFunction::functionWithName(unsafe {
            kCAMediaTimingFunctionEaseOut
        })));
        ivars.image.setTransform(CATransform3D {
            m11: scale,
            m22: scale,
            m33: 1.0,
            m44: 1.0,
            ..unsafe { CATransform3DIdentity }
        });
        ivars.plate.setShadowRadius(if on { 16.0 } else { 8.0 });
        ivars.plate.setShadowOffset(CGSize::new(0.0, if on { 8.0 } else { 3.0 }));
        CATransaction::commit();
        self.paint_selection();
    }

    fn set_selected(&self, selected: bool) {
        if self.ivars().selected.replace(selected) != selected {
            self.paint_selection();
        }
    }

    fn invalidate(&self) {
        self.ivars().stale.set(true);
    }

    // Every change of anything comes here for every tile, so only what differs is drawn again.
    fn content(&self, library: &Library, index: usize, scope: Scope, theme: &Theme) {
        let ivars = self.ivars();
        ivars.index.set(index);
        let item = &library.items[index];
        ivars.ready.set(item.playable);
        self.sync_artwork(item.image.as_ref());
        let texts = (item.title.clone(), meta_line(item));
        if *ivars.texts.borrow() != texts {
            ivars.name.setStringValue(&widgets::raw(&texts.0));
            ivars.meta.setStringValue(&widgets::raw(&texts.1));
            *ivars.texts.borrow_mut() = texts;
        }
        if ivars.progress.replace(item.progress) != item.progress {
            self.paint_progress();
        }
        let marker_list = markers(library, index, scope);
        let key = chip_key(&marker_list);
        if !ivars.stale.replace(false) && *ivars.chips_key.borrow() == key {
            return;
        }
        *ivars.chips_key.borrow_mut() = key;
        *ivars.accent.borrow_mut() = theme.accent.clone();
        ivars.bar.setBackgroundColor(Some(&widgets::cg(self.mtm(), &theme.accent)));
        ivars.clip.setBorderColor(Some(&widgets::cg(self.mtm(), &theme.hairline)));
        ivars.ring.setBorderColor(Some(&widgets::cg(self.mtm(), &theme.accent)));
        ivars.highlight.setBackgroundColor(Some(&widgets::cg(self.mtm(), &theme.accent_soft)));
        if let Some(layer) = ivars.chips.layer() {
            let fade = CATransition::animation();
            fade.setType(unsafe { kCATransitionFade });
            fade.setDuration(CHIPS);
            fade.setTimingFunction(Some(&ease_in_out()));
            layer.addAnimation_forKey(&fade, Some(&widgets::ns("chips")));
        }
        for view in ivars.chip_views.borrow_mut().drain(..) {
            ivars.chips.removeArrangedSubview(&view);
            view.removeFromSuperview();
        }
        for marker in &marker_list {
            let chip = widgets::chip(self.mtm(), marker, theme);
            ivars.chips.addArrangedSubview(&chip);
            ivars.chip_views.borrow_mut().push(chip);
        }
        self.paint_selection();
    }

    fn sync_artwork(&self, image: Option<&Retained<NSImage>>) {
        let ivars = self.ivars();
        let known = ivars.thumb.borrow().as_ref().map(Retained::as_ptr);
        if image.map(Retained::as_ptr) != known {
            unsafe {
                match image {
                    Some(thumb) => ivars.image.setContents(Some(thumb)),
                    None => ivars.image.setContents(None),
                }
            }
            *ivars.thumb.borrow_mut() = image.cloned();
        }
    }

    fn fade(&self, entering: bool) {
        let context = if entering { ease_out() } else { ease_in() };
        let duration = if entering { FADE_IN } else { FADE_OUT };
        let target = if entering { 1.0 } else { 0.0 };
        let this = self.retain();
        let next = this.clone();
        let go = RcBlock::new(move |animation: NonNull<NSAnimationContext>| {
            let animation = unsafe { animation.as_ref() };
            animation.setDuration(duration);
            animation.setTimingFunction(Some(&context));
            this.animator().setAlphaValue(target);
        });
        if entering {
            NSAnimationContext::runAnimationGroup(&go);
            return;
        }
        let done = RcBlock::new(move || next.removeFromSuperview());
        NSAnimationContext::runAnimationGroup_completionHandler(&go, Some(&done));
    }

    fn paint_selection(&self) {
        let ivars = self.ivars();
        let selected = ivars.selected.get();
        let list = ivars.list.get();
        let scale = if selected { 1.0 } else { 0.94 };
        CATransaction::begin();
        CATransaction::setAnimationDuration(SELECT);
        CATransaction::setAnimationTimingFunction(Some(&ease_out()));
        ivars.ring.setOpacity(if selected && !list { 1.0 } else { 0.0 });
        ivars.ring.setTransform(CATransform3D {
            m11: scale,
            m22: scale,
            m33: 1.0,
            m44: 1.0,
            ..unsafe { CATransform3DIdentity }
        });
        let row = match (selected, ivars.hovered.get()) {
            (true, _) => 1.0,
            (false, true) => 0.45,
            (false, false) => 0.0,
        };
        ivars.highlight.setOpacity(if list { row } else { 0.0 });
        CATransaction::commit();
        if ivars.painted.replace(selected) != selected
            && let Some(layer) = ivars.name.layer()
        {
            let fade = CATransition::animation();
            fade.setType(unsafe { kCATransitionFade });
            fade.setDuration(SELECT);
            fade.setTimingFunction(Some(&ease_out()));
            layer.addAnimation_forKey(&fade, Some(&widgets::ns("tint")));
        }
        let color = if selected { ivars.accent.borrow().clone() } else { NSColor::labelColor() };
        ivars.name.setTextColor(Some(&color));
    }
}

fn put(layer: &CALayer, frame: CGRect) {
    layer.setBounds(CGRect::new(CGPoint::ZERO, frame.size));
    layer.setPosition(CGPoint::new(frame.origin.x + frame.size.width / 2.0, frame.origin.y + frame.size.height / 2.0));
}

pub fn resolution(item: &Item) -> Option<String> {
    let short = item.width.min(item.height);
    return match short {
        0 => None,
        2160.. => Some("4K".to_string()),
        1440.. => Some("1440p".to_string()),
        1080.. => Some("1080p".to_string()),
        720.. => Some("720p".to_string()),
        _ => Some(format!("{}×{}", item.width, item.height)),
    };
}

pub fn kind_name(kind: ItemKind) -> &'static str {
    return match kind {
        ItemKind::Video => "Video",
        ItemKind::Gif => "GIF",
        ItemKind::Image => "Image",
        ItemKind::Scene => "Scene",
        ItemKind::Web => "Web Page",
    };
}

pub fn meta_line(item: &Item) -> String {
    let mut parts = vec![tr(kind_name(item.kind))];
    parts.extend(resolution(item));
    if item.bytes > 0 {
        parts.push(super::state::size_text(item.bytes));
    }
    if item.kind == ItemKind::Video && item.duration > 0.0 {
        parts.push(duration(item.duration));
    }
    return parts.join(" · ");
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn duration(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    return format!("{}:{:02}", total / 60, total % 60);
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct DocumentView;

    impl DocumentView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            crate::ui::focus();
            crate::ui::select(None);
        }
    }
);

const MAX_VIEWPORT_REFERENCES: usize = 48;
static VIEWPORT_PENDING: AtomicBool = AtomicBool::new(false);

fn viewport_changed() {
    if VIEWPORT_PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    later(|ui, _| {
        VIEWPORT_PENDING.store(false, Ordering::SeqCst);
        ui.check_visible_references();
        ui.update_artwork_demand();
    });
}

fn visible_tile_range(
    count: usize,
    columns: usize,
    first_y: f64,
    stride: f64,
    origin: f64,
    height: f64,
) -> Range<usize> {
    let columns = columns.max(1);
    if count == 0 || !stride.is_finite() || stride <= 0.0 || !origin.is_finite() || !height.is_finite() || height <= 0.0
    {
        return 0..0;
    }
    let rows = count.div_ceil(columns);
    let limit = f64::from(u32::try_from(rows).unwrap_or(u32::MAX));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let first = ((origin - first_y) / stride).floor().clamp(0.0, limit) as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let last = ((origin + height - first_y) / stride).ceil().clamp(0.0, limit) as usize;
    first.saturating_mul(columns).min(count)..last.max(first).saturating_mul(columns).min(count)
}

fn intersects(a: CGRect, b: CGRect) -> bool {
    a.origin.x < b.origin.x + b.size.width
        && b.origin.x < a.origin.x + a.size.width
        && a.origin.y < b.origin.y + b.size.height
        && b.origin.y < a.origin.y + a.size.height
}

define_class!(
    #[unsafe(super(NSScrollView))]
    #[thread_kind = MainThreadOnly]
    struct WallScroll;

    impl WallScroll {
        #[unsafe(method(reflectScrolledClipView:))]
        fn reflect(&self, clip: &NSClipView) {
            let () = unsafe { msg_send![super(self), reflectScrolledClipView: clip] };
            viewport_changed();
        }
    }
);

pub struct WallIvars {
    shade: Retained<Passive>,
    fade: Retained<CAGradientLayer>,
    scroll: Retained<NSScrollView>,
    document: Retained<DocumentView>,
    kinds: Retained<NSSegmentedControl>,
    playlist: super::playlists::Header,
    overview: super::calendar::Overview,
    list_header: ListHeader,
    counted: RefCell<Vec<(Option<ItemKind>, usize)>>,
    welcome: Retained<NSView>,
    empty: Retained<NSView>,
    empty_hint: Retained<NSTextField>,
    status: Retained<NSView>,
    status_text: Retained<NSTextField>,
    status_fill: Retained<CALayer>,
    target: Retained<Passive>,
    reorder_line: Retained<objc2_app_kit::NSBox>,
    tiles: RefCell<Vec<Retained<TileView>>>,
    shown: RefCell<(Vec<ItemId>, bool)>,
    unlocked: Cell<bool>,
    list: Cell<bool>,
    ranked: Cell<bool>,
    calendar: Cell<bool>,
    columns: Cell<usize>,
    keyboard: Cell<bool>,
    last_width: Cell<CGFloat>,
    reference_cursor: Cell<usize>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = WallIvars]
    pub struct WallView;

    impl WallView {
        #[unsafe(method(layout))]
        fn layout(&self) {
            let () = unsafe { msg_send![super(self), layout] };
            self.place_shade();
            self.relayout(false, false);
            viewport_changed();
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(paste:))]
        fn paste(&self, _sender: Option<&AnyObject>) {
            drop::paste();
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if !self.key(event) {
                let () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, _event: &NSEvent) {
            if self.ivars().keyboard.replace(false) {
                self.rehover();
            }
        }
    }

    impl WallView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.drag_operation(info)
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.drag_operation(info)
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            widgets::reveal(&self.ivars().target, false);
            self.ivars().reorder_line.setHidden(true);
        }

        #[unsafe(method(prepareForDragOperation:))]
        fn prepare_drag(&self, _info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            true
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            widgets::reveal(&self.ivars().target, false);
            self.ivars().reorder_line.setHidden(true);
            if info.draggingPasteboard().stringForType(&drop::playlist_order()).is_some() {
                if let Some((ticket, anchor, before, _)) = self.reorder_target(info) {
                    super::playlists::complete_reorder(ticket, anchor, before);
                    true
                } else {
                    false
                }
            } else {
                drop::accept(info)
            }
        }
    }
);

mod keys {
    pub const LEFT: u16 = 123;
    pub const RIGHT: u16 = 124;
    pub const DOWN: u16 = 125;
    pub const UP: u16 = 126;
    pub const RETURN: u16 = 36;
    pub const ENTER: u16 = 76;
    pub const SPACE: u16 = 49;
    pub const COMMA: u16 = 43;
    pub const PERIOD: u16 = 47;
    pub const GRAVE: u16 = 50;
    pub const DELETE: u16 = 51;
    pub const FORWARD_DELETE: u16 = 117;
    pub const DIGITS: [u16; 9] = [18, 19, 20, 21, 23, 22, 26, 28, 25];
}

fn download_pill(mtm: MainThreadMarker, theme: &Theme) -> (Retained<NSView>, Retained<NSTextField>, Retained<CALayer>) {
    let status_icon = widgets::symbol_view(mtm, "arrow.down.circle", 13.0, &NSColor::secondaryLabelColor());
    let status_text = widgets::label(mtm, "", 12.0, &Weight::Medium, &NSColor::labelColor());
    let status_row = widgets::stack(mtm, &[&status_icon, &status_text], false, 6.0);
    let status_track = NSView::new(mtm);
    status_track.setWantsLayer(true);
    status_track.widthAnchor().constraintEqualToConstant(STATUS_WIDTH).setActive(true);
    status_track.heightAnchor().constraintEqualToConstant(STATUS_BAR).setActive(true);
    let status_fill = CALayer::new();
    status_fill.setBackgroundColor(Some(&widgets::cg(mtm, &theme.accent)));
    status_fill.setCornerRadius(STATUS_BAR / 2.0);
    if let Some(layer) = status_track.layer() {
        layer.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::quaternaryLabelColor())));
        layer.setCornerRadius(STATUS_BAR / 2.0);
        layer.setMasksToBounds(true);
        layer.addSublayer(&status_fill);
    }
    let status_body = widgets::stack(mtm, &[&status_row, &status_track], true, 7.0);
    status_body.setAlignment(objc2_app_kit::NSLayoutAttribute::Leading);
    status_body.setEdgeInsets(widgets::insets(8.0, 14.0, 10.0, 14.0));
    let status = widgets::glass(mtm, &status_body, 16.0, None);
    status.setHidden(true);
    return (status, status_text, status_fill);
}

fn way(
    mtm: MainThreadMarker,
    icon: &str,
    title: &str,
    note: &str,
    action: Sel,
    target: &AnyObject,
) -> Retained<NSView> {
    let glyph = widgets::symbol_view(mtm, icon, 26.0, &NSColor::controlAccentColor());
    let button = widgets::button(mtm, title, None, action, target);
    let note = widgets::label(mtm, note, 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
    let stack = widgets::stack(mtm, &[&glyph, &button, &note], true, 12.0);
    stack.setEdgeInsets(widgets::insets(20.0, 12.0, 16.0, 12.0));
    let card = widgets::surface(mtm, &stack, 20.0, &NSColor::quaternarySystemFillColor(), None);
    card.widthAnchor().constraintEqualToConstant(WAY).setActive(true);
    return card;
}

// What an empty library shows: the three places wallpapers come from.
fn welcome(mtm: MainThreadMarker, target: &AnyObject) -> Retained<NSStackView> {
    let icon = NSImageView::new(mtm);
    icon.setImage(objc2_app_kit::NSApplication::sharedApplication(mtm).applicationIconImage().as_deref());
    icon.widthAnchor().constraintEqualToConstant(104.0).setActive(true);
    icon.heightAnchor().constraintEqualToConstant(104.0).setActive(true);
    let title = widgets::label(mtm, "Add your first wallpapers", 26.0, &Weight::Semibold, &NSColor::labelColor());
    let hint = widgets::label(
        mtm,
        "Drop files anywhere in this window, or choose where to get them.",
        14.0,
        &Weight::Regular,
        &NSColor::secondaryLabelColor(),
    );
    let ways = [
        ("doc.badge.plus", "From Files…", "Videos, pictures and GIFs from this Mac", sel!(addFiles:)),
        ("link.badge.plus", "From Video Link…", "YouTube, Vimeo and other sites", sel!(download:)),
        (
            "square.grid.3x3.topleft.filled",
            "From the Workshop…",
            "Live scenes of Wallpaper Engine",
            sel!(showWorkshop:),
        ),
    ]
    .map(|(icon, title, note, action)| way(mtm, icon, title, note, action, target));
    let row = widgets::stack(mtm, &[&ways[0], &ways[1], &ways[2]], false, 14.0);
    let stack = widgets::stack(mtm, &[&icon, &title, &hint, &row], true, 8.0);
    stack.setAlignment(NSLayoutAttribute::CenterX);
    stack.setCustomSpacing_afterView(28.0, &hint);
    return stack;
}

fn kinds_control(mtm: MainThreadMarker, theme: &Theme, target: &AnyObject) -> Retained<NSSegmentedControl> {
    let labels: [Retained<NSString>; 1] = [widgets::ns("All")];
    let control = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &NSArray::from_retained_slice(&labels),
            NSSegmentSwitchTracking::SelectOne,
            Some(target),
            Some(sel!(kindChip:)),
            mtm,
        )
    };
    control.setSelectedSegmentBezelColor(Some(&theme.accent));
    return control;
}

fn drop_target(mtm: MainThreadMarker, theme: &Theme) -> Retained<Passive> {
    let target = Passive::new(mtm);
    target.setWantsLayer(true);
    if let Some(layer) = target.layer() {
        layer.setCornerRadius(RADIUS);
        layer.setBorderWidth(TARGET_BORDER);
        layer.setBorderColor(Some(&widgets::cg(mtm, &theme.accent)));
    }
    let icon = widgets::symbol_view(mtm, "plus.rectangle.on.rectangle", 18.0, &NSColor::labelColor());
    let text = widgets::label(mtm, "Drop to add to the library", 14.0, &Weight::Semibold, &NSColor::labelColor());
    let row = widgets::stack(mtm, &[&icon, &text], false, 10.0);
    row.setEdgeInsets(widgets::insets(14.0, 20.0, 14.0, 20.0));
    let pill = widgets::glass(mtm, &row, 20.0, None);
    target.addSubview(&pill);
    pill.setTranslatesAutoresizingMaskIntoConstraints(false);
    pill.centerXAnchor().constraintEqualToAnchor(&target.centerXAnchor()).setActive(true);
    pill.centerYAnchor().constraintEqualToAnchor(&target.centerYAnchor()).setActive(true);
    target.setHidden(true);
    target.setAlphaValue(0.0);
    return target;
}

impl WallView {
    #[allow(clippy::too_many_lines)]
    pub fn new(mtm: MainThreadMarker, theme: &Theme, target: &AnyObject) -> Retained<Self> {
        let scroll: Retained<WallScroll> = unsafe { msg_send![WallScroll::alloc(mtm), init] };
        let scroll: Retained<NSScrollView> = Retained::into_super(scroll);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(true);
        let document: Retained<DocumentView> = unsafe { msg_send![DocumentView::alloc(mtm), init] };
        document.setWantsLayer(true);
        scroll.setDocumentView(Some(&document));
        let kinds = kinds_control(mtm, theme, target);
        document.addSubview(&kinds);
        let playlist = super::playlists::Header::new(mtm, target);
        document.addSubview(&playlist.view);
        let overview = super::calendar::Overview::new(mtm, target);
        document.addSubview(&overview.view);
        let list_header = ListHeader::new(mtm, target);
        document.addSubview(&list_header.view);
        let welcome = welcome(mtm, target);
        welcome.setHidden(true);
        welcome.setAlphaValue(0.0);
        let icon = widgets::symbol_view(mtm, "photo.on.rectangle.angled", 34.0, &NSColor::tertiaryLabelColor());
        let title = widgets::label(mtm, "No Wallpapers", 17.0, &Weight::Semibold, &NSColor::secondaryLabelColor());
        let hint = widgets::label(
            mtm,
            "Drop files here, add wallpapers, or try a different search, filter or folder.",
            12.0,
            &Weight::Regular,
            &NSColor::tertiaryLabelColor(),
        );
        hint.setAlignment(NSTextAlignment::Center);
        let empty = widgets::stack(mtm, &[&icon, &title, &hint], true, 8.0);
        empty.setHidden(true);
        empty.setAlphaValue(0.0);
        let (status, status_text, status_fill) = download_pill(mtm, theme);
        let shade = Passive::new(mtm);
        let fade = CAGradientLayer::new();
        fade.setStartPoint(CGPoint::new(0.5, 1.0));
        fade.setEndPoint(CGPoint::new(0.5, 0.0));
        shade.setLayer(Some(&fade));
        shade.setWantsLayer(true);
        let this = Self::alloc(mtm).set_ivars(WallIvars {
            shade,
            fade,
            scroll,
            document,
            kinds,
            playlist,
            overview,
            list_header,
            counted: RefCell::new(Vec::new()),
            welcome: widgets::view(&welcome),
            empty: widgets::view(&empty),
            empty_hint: hint,
            status,
            status_text,
            status_fill,
            target: drop_target(mtm, theme),
            reorder_line: widgets::card(mtm, &theme.accent, 2.0),
            tiles: RefCell::new(Vec::new()),
            shown: RefCell::new((Vec::new(), false)),
            unlocked: Cell::new(false),
            list: Cell::new(false),
            ranked: Cell::new(false),
            calendar: Cell::new(false),
            columns: Cell::new(1),
            keyboard: Cell::new(false),
            last_width: Cell::new(0.0),
            reference_cursor: Cell::new(0),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let ivars = this.ivars();
        this.addSubview(&ivars.scroll);
        this.addSubview(&ivars.empty);
        this.addSubview(&ivars.welcome);
        this.addSubview(&ivars.shade);
        this.addSubview(&ivars.status);
        this.addSubview(&ivars.target);
        widgets::pin(&ivars.target, &this, TARGET_INSET);
        ivars.reorder_line.setHidden(true);
        ivars.document.addSubview(&ivars.reorder_line);
        drop::register_wall(&this);
        this.paint(theme);
        ivars.status.setTranslatesAutoresizingMaskIntoConstraints(false);
        ivars.status.centerXAnchor().constraintEqualToAnchor(&this.centerXAnchor()).setActive(true);
        let above = -(player::ROOM + 2.0);
        ivars.status.bottomAnchor().constraintEqualToAnchor_constant(&this.bottomAnchor(), above).setActive(true);
        widgets::pin(&ivars.scroll, &this, 0.0);
        for note in [&ivars.empty, &ivars.welcome] {
            note.setTranslatesAutoresizingMaskIntoConstraints(false);
            note.centerXAnchor().constraintEqualToAnchor(&this.centerXAnchor()).setActive(true);
            note.centerYAnchor().constraintEqualToAnchor(&this.centerYAnchor()).setActive(true);
        }
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                CGRect::ZERO,
                options,
                Some(&this),
                None,
            )
        };
        this.addTrackingArea(&area);
        return this;
    }

    fn key(&self, event: &NSEvent) -> bool {
        let flags = event.modifierFlags();
        if flags
            .intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control | NSEventModifierFlags::Option)
        {
            return false;
        }
        let columns = isize::try_from(self.ivars().columns.get()).unwrap_or(1);
        let code = event.keyCode();
        match code {
            keys::LEFT => self.step(-1),
            keys::RIGHT => self.step(1),
            keys::DOWN => self.step(columns),
            keys::UP => self.step(-columns),
            keys::RETURN | keys::ENTER => actions::apply_selection(),
            keys::SPACE => crate::ui::toggle_play(),
            keys::COMMA => crate::ui::frame(-1),
            keys::PERIOD => crate::ui::frame(1),
            keys::GRAVE => actions::place(self.target(), Scope::All),
            keys::DELETE | keys::FORWARD_DELETE => {
                if !super::playlists::remove_selected(self.target()) {
                    crate::ui::dialogs::confirm_delete(self.mtm(), self.target());
                }
            }
            _ => match keys::DIGITS.iter().position(|digit| *digit == code) {
                Some(space) => actions::place(self.target(), Scope::Space(space)),
                None => return false,
            },
        }
        return true;
    }

    fn target(&self) -> Option<usize> {
        let ivars = self.ivars();
        let tiles = ivars.tiles.borrow();
        let hovered = tiles.iter().find(|tile| !ivars.keyboard.get() && tile.ivars().hovered.get());
        return hovered
            .or_else(|| tiles.iter().find(|tile| tile.ivars().selected.get()))
            .map(|tile| tile.ivars().index.get());
    }

    fn step(&self, delta: isize) {
        let ivars = self.ivars();
        ivars.keyboard.set(true);
        let index = {
            let tiles = ivars.tiles.borrow();
            for tile in tiles.iter().filter(|tile| tile.ivars().hovered.get()) {
                tile.hover(false);
            }
            let next = match tiles.iter().position(|tile| tile.ivars().selected.get()) {
                Some(position) => {
                    position.checked_add_signed(delta).filter(|next| *next < tiles.len()).unwrap_or(position)
                }
                None => 0,
            };
            tiles.get(next).map(|tile| tile.ivars().index.get())
        };
        if let Some(index) = index {
            crate::ui::reveal(index);
        }
    }

    pub fn paint(&self, theme: &Theme) {
        let ivars = self.ivars();
        ivars.kinds.setSelectedSegmentBezelColor(Some(&theme.accent));
        ivars.status_fill.setBackgroundColor(Some(&widgets::cg(self.mtm(), &theme.accent)));
        if let Some(layer) = ivars.target.layer() {
            layer.setBorderColor(Some(&widgets::cg(self.mtm(), &theme.accent)));
        }
        let dark = is_dark(&objc2_app_kit::NSApplication::sharedApplication(self.mtm()).effectiveAppearance());
        let (base, alpha) = if dark { (NSColor::blackColor(), 0.4) } else { (theme.canvas.clone(), 0.4) };
        let colors: Vec<Retained<CGColor>> = [alpha, alpha * 0.85, 0.0]
            .iter()
            .map(|alpha| widgets::cg(self.mtm(), &base.colorWithAlphaComponent(*alpha)))
            .collect();
        let locations: Vec<Retained<NSNumber>> =
            [0.0, 0.7, 1.0].iter().map(|location| NSNumber::new_f64(*location)).collect();
        let objects: Vec<&AnyObject> =
            colors.iter().map(|color| unsafe { &*std::ptr::from_ref::<CGColor>(color).cast::<AnyObject>() }).collect();
        unsafe {
            ivars.fade.setColors(Some(&NSArray::from_slice(&objects)));
            ivars.fade.setLocations(Some(&NSArray::from_retained_slice(&locations)));
        }
        for tile in ivars.tiles.borrow().iter() {
            tile.invalidate();
        }
    }

    fn place_shade(&self) {
        let ivars = self.ivars();
        let bounds = self.bounds();
        let height = self.safeAreaInsets().top + 22.0;
        ivars.shade.setFrame(CGRect::new(
            CGPoint::new(0.0, bounds.size.height - height),
            CGSize::new(bounds.size.width, height),
        ));
    }

    // Returns whether the row of kinds came or went, which moves everything below it.
    fn show_kinds(&self, counts: Vec<(Option<ItemKind>, usize)>, chosen: Option<ItemKind>) -> bool {
        let ivars = self.ivars();
        let control = &ivars.kinds;
        let shown = counts.len() > 2;
        if *ivars.counted.borrow() != counts {
            control.setSegmentCount(isize::try_from(counts.len()).unwrap_or(0));
            for (segment, (kind, count)) in (0..).zip(&counts) {
                let title = KINDS.iter().find(|(other, _)| other == kind).map_or("All", |(_, title)| *title);
                let title = if kind.is_none() { "All" } else { title };
                control.setLabel_forSegment(&widgets::raw(&format!("{} {count}", tr(title))), segment);
            }
            *ivars.counted.borrow_mut() = counts;
            let size = control.fittingSize();
            control.setFrame(CGRect::new(CGPoint::new(PADDING, CHIPS_TOP), size));
        }
        let at = ivars.counted.borrow().iter().position(|(kind, _)| *kind == chosen);
        control.setSelectedSegment(at.and_then(|at| isize::try_from(at).ok()).unwrap_or(0));
        let moved = control.isHidden() == shown;
        control.setHidden(!shown);
        return moved;
    }

    pub fn kind_at(&self, segment: isize) -> Option<ItemKind> {
        let counted = self.ivars().counted.borrow();
        return usize::try_from(segment).ok().and_then(|segment| counted.get(segment)).and_then(|(kind, _)| *kind);
    }

    // A formerly visible list can become sealed even while the global lock flag
    // stays false. Remove all previous tile views, including outgoing animations,
    // before showing the new public projection.
    pub fn visible_reference_ids(&self, library: &Library) -> Vec<ItemId> {
        let ivars = self.ivars();
        let tiles = ivars.tiles.borrow();
        let Some(first) = tiles.first() else { return Vec::new() };
        let frame = first.frame();
        let viewport = ivars.scroll.contentView().bounds();
        let stride = frame.size.height + if ivars.list.get() { 2.0 } else { ROW_GAP };
        let range = visible_tile_range(
            tiles.len(),
            ivars.columns.get(),
            frame.origin.y,
            stride,
            viewport.origin.y,
            viewport.size.height,
        );
        let candidates: Vec<_> = tiles[range]
            .iter()
            .filter_map(|tile| {
                let ivars = tile.ivars();
                let item = library.items.get(ivars.index.get())?;
                (item.reference && item.id == ivars.ident && intersects(tile.frame(), viewport))
                    .then_some((item.id, item.availability))
            })
            .collect();
        let mut cursor = ivars.reference_cursor.get();
        let result = super::state::viewport_reference_candidates(&candidates, &mut cursor, MAX_VIEWPORT_REFERENCES);
        ivars.reference_cursor.set(cursor);
        result
    }

    pub fn tile_count(&self) -> usize {
        self.ivars().tiles.borrow().len()
    }

    pub fn artwork_ids(&self, library: &Library, margin: bool) -> Vec<ItemId> {
        let ivars = self.ivars();
        let tiles = ivars.tiles.borrow();
        let Some(first) = tiles.first() else { return Vec::new() };
        let frame = first.frame();
        let mut viewport = ivars.scroll.contentView().bounds();
        let stride = frame.size.height + if ivars.list.get() { 2.0 } else { ROW_GAP };
        if margin {
            viewport.origin.y -= stride;
            viewport.size.height += stride * 2.0;
        }
        let range = visible_tile_range(
            tiles.len(),
            ivars.columns.get(),
            frame.origin.y,
            stride,
            viewport.origin.y,
            viewport.size.height,
        );
        tiles[range]
            .iter()
            .filter_map(|tile| {
                let ivars = tile.ivars();
                library
                    .items
                    .get(ivars.index.get())
                    .filter(|item| item.id == ivars.ident && intersects(tile.frame(), viewport))
                    .map(|item| item.id)
            })
            .take(super::artwork::MAX_ARTWORK)
            .collect()
    }

    pub fn playlist_artwork_ids(&self, library: &Library, filter: &Filter) -> Vec<ItemId> {
        let Some(list) = filter.playlist.and_then(|id| library.playlist(id)) else { return Vec::new() };
        let ivars = self.ivars();
        let viewport = ivars.scroll.contentView().bounds();
        let mut ids = Vec::new();
        if !ivars.playlist.view.isHidden() && intersects(ivars.playlist.view.frame(), viewport) {
            ids.extend(list.items.iter().copied().take(4));
        }
        if !ivars.overview.view.isHidden() && intersects(ivars.overview.view.frame(), viewport) {
            ids.extend(super::calendar::artwork_ids(list));
        }
        ids
    }

    pub fn sync_artwork(&self, library: &Library, filter: &Filter, changed: &HashSet<ItemId>) {
        let ivars = self.ivars();
        let mut remaining = changed.clone();
        for tile in ivars.tiles.borrow().iter() {
            let id = tile.ivars().ident;
            if !remaining.remove(&id) {
                continue;
            }
            let image = library
                .items
                .get(tile.ivars().index.get())
                .filter(|item| item.id == id)
                .and_then(|item| item.image.as_ref());
            tile.sync_artwork(image);
        }
        // Ordinary scrolling needs no AppKit subview-array allocation. Clear
        // a departing animation only when an evicted ID is no longer active.
        if !remaining.is_empty() {
            for view in ivars.document.subviews() {
                if let Some(tile) = view.downcast_ref::<TileView>()
                    && remaining.contains(&tile.ivars().ident)
                {
                    tile.sync_artwork(None);
                }
            }
        }
        let Some(list) = filter.playlist.and_then(|id| library.playlist(id)) else { return };
        if list.items.iter().take(4).any(|id| changed.contains(id)) {
            let assigned = library.playlist_bindings.iter().any(|(_, id)| *id == Some(list.id));
            ivars.playlist.sync(library, Some(list), assigned);
        }
        if super::calendar::artwork_ids(list).iter().any(|id| changed.contains(id)) {
            ivars.overview.sync(library, Some(list));
        }
    }

    pub fn header_column(&self, sender: &NSButton) -> Option<isize> {
        self.ivars().list_header.column(sender)
    }

    pub fn clear_calendar(&self) {
        self.ivars().overview.clear();
        self.ivars().reorder_line.setHidden(true);
    }

    fn reorder_target(
        &self,
        info: &ProtocolObject<dyn NSDraggingInfo>,
    ) -> Option<(super::playlists::ReorderTicket, ItemId, bool, CGRect)> {
        info.draggingSource()?;
        let ticket: super::playlists::ReorderTicket =
            serde_json::from_str(&info.draggingPasteboard().stringForType(&drop::playlist_order())?.to_string())
                .ok()?;
        if drop::carried(info) != Some(super::playlists::ticket_source(ticket))
            || !super::playlists::reorder_ticket_current(ticket)
        {
            return None;
        }
        let ivars = self.ivars();
        let point = ivars.document.convertPoint_fromView(info.draggingLocation(), None);
        let tiles = ivars.tiles.borrow();
        let tile = tiles.iter().find(|tile| {
            let frame = tile.frame();
            point.x >= frame.origin.x
                && point.x <= frame.origin.x + frame.size.width
                && point.y >= frame.origin.y - 2.0
                && point.y <= frame.origin.y + frame.size.height + 2.0
        })?;
        let frame = tile.frame();
        let before = point.y < frame.origin.y + frame.size.height / 2.0;
        let y = if before { frame.origin.y } else { frame.origin.y + frame.size.height };
        Some((
            ticket,
            tile.ivars().ident,
            before,
            CGRect::new(CGPoint::new(frame.origin.x, y - 1.5), CGSize::new(frame.size.width, 3.0)),
        ))
    }

    fn drag_operation(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
        if info.draggingPasteboard().stringForType(&drop::playlist_order()).is_some() {
            widgets::reveal(&self.ivars().target, false);
            if let Some((_, _, _, frame)) = self.reorder_target(info) {
                self.ivars().reorder_line.setFrame(frame);
                self.ivars().reorder_line.setHidden(false);
                return NSDragOperation::Copy;
            }
            self.ivars().reorder_line.setHidden(true);
            return NSDragOperation::None;
        }
        self.ivars().reorder_line.setHidden(true);
        let operation = drop::operation(info);
        widgets::reveal(&self.ivars().target, operation != NSDragOperation::None);
        operation
    }

    pub fn calendar_visible(&self) -> bool {
        self.ivars().overview.height() > 0.0 && !self.ivars().overview.view.isHidden()
    }

    pub fn calendar_clock(&self) {
        self.ivars().overview.clock();
    }

    pub fn discard_playlist_projection(&self) {
        self.release_artwork();
        let ivars = self.ivars();
        for view in ivars.document.subviews() {
            if view.downcast_ref::<TileView>().is_some() {
                view.removeFromSuperview();
            }
        }
        ivars.tiles.borrow_mut().clear();
        *ivars.shown.borrow_mut() = (Vec::new(), false);
        ivars.playlist.clear();
        ivars.ranked.set(false);
        ivars.calendar.set(false);
    }

    pub fn release_artwork(&self) {
        self.ivars().playlist.release_artwork();
        self.clear_calendar();
        crate::engine::layer::without_actions(|| {
            for view in self.ivars().document.subviews() {
                if let Some(tile) = view.downcast_ref::<TileView>() {
                    tile.sync_artwork(None);
                }
            }
        });
    }

    pub fn reload(
        &self,
        library: &Library,
        filter: &Filter,
        visible: &[usize],
        selected: Option<usize>,
        theme: &Theme,
    ) {
        let mtm = self.mtm();
        let ivars = self.ivars();
        let (scope, list) = (filter.scope, filter.playlist.is_some() || filter.list);
        let playlist = filter.playlist.and_then(|id| library.playlist(id));
        let ranked = playlist.is_some();
        let calendar = playlist.is_some_and(|list| {
            matches!(
                list.schedule,
                crate::model::PlaylistSchedule::Daily { .. } | crate::model::PlaylistSchedule::Weekly { .. }
            )
        });
        let rank_map: HashMap<_, _> = playlist
            .into_iter()
            .flat_map(|list| list.items.iter().copied().enumerate().map(|(at, id)| (id, at)))
            .collect();
        let schedule = playlist.map(schedule_labels).unwrap_or_default();
        let current = playlist
            .filter(|list| library.effective_playlist(library.current) == Some(list.id))
            .and_then(|_| library.effective(library.current))
            .map(|index| library.items[index].id);
        let header_changed = (ivars.ranked.replace(ranked) != ranked) | (ivars.calendar.replace(calendar) != calendar);
        ivars.list_header.sync(filter, calendar);
        ivars.reorder_line.setHidden(true);
        let assigned =
            playlist.is_some_and(|list| library.playlist_bindings.iter().any(|(_, id)| *id == Some(list.id)));
        let moved = ivars.playlist.sync(library, playlist, assigned)
            | ivars.overview.sync(library, playlist)
            | self.show_kinds(filter.counts(library), filter.kind);
        let key = (visible.iter().map(|index| library.items[*index].id).collect::<Vec<_>>(), list);
        let morph = *ivars.shown.borrow() != key;
        let sealing = ivars.unlocked.replace(library.unlocked) && !library.unlocked;
        *ivars.shown.borrow_mut() = key;
        let allowed: Option<HashSet<_>> =
            (!library.unlocked).then(|| library.items.iter().map(|item| item.id).collect());
        if let Some(ids) = &allowed {
            self.purge_inaccessible_tiles(ids);
        }
        self.show_downloads(&library.downloads);
        let mut previous: HashMap<ItemId, Retained<TileView>> = ivars
            .tiles
            .borrow_mut()
            .drain(..)
            .map(|tile| {
                let ident = tile.ivars().ident;
                return (ident, tile);
            })
            .collect();
        let mut tiles: Vec<Retained<TileView>> = Vec::with_capacity(visible.len());
        let mut entering: Vec<Retained<TileView>> = Vec::new();
        for index in visible {
            let id = library.items[*index].id;
            let row = RowContext {
                list,
                rank: rank_map.get(&id).copied(),
                current: current == Some(id),
                schedule: schedule.get(&id).map(String::as_str),
                calendar,
            };
            if let Some(tile) = previous.remove(&id) {
                tile.content(library, *index, scope, theme);
                tile.row_details(library, *index, row);
                tiles.push(tile);
                continue;
            }
            let tile = TileView::new(mtm, *index, library, scope, theme);
            tile.row_details(library, *index, row);
            tile.setAlphaValue(0.0);
            ivars.document.addSubview(&tile);
            entering.push(tile.clone());
            tiles.push(tile);
        }
        for tile in previous.into_values() {
            if remove_departure(sealing, allowed.as_ref(), tile.ivars().ident) {
                tile.removeFromSuperview();
            } else {
                tile.fade(false);
            }
        }
        if morph {
            self.order_tile_subviews(&tiles);
        }
        *ivars.tiles.borrow_mut() = tiles;
        ivars.list.set(list);
        let bare = library.items.is_empty() && playlist.is_none();
        let hint = if playlist.is_some() {
            "Drag wallpapers onto the playlist or use Add to Playlist."
        } else {
            "Drop files here, add wallpapers, or try a different search, filter or folder."
        };
        ivars.empty_hint.setStringValue(&widgets::ns(hint));
        self.appear(&ivars.welcome, bare);
        self.appear(&ivars.empty, visible.is_empty() && !bare);
        self.set_selected(selected);
        self.relayout(morph || moved || header_changed, morph);
        for tile in entering {
            tile.fade(true);
        }
        self.rehover();
    }

    fn purge_inaccessible_tiles(&self, ids: &HashSet<ItemId>) {
        // Previous filter animations can outlive their entries in `tiles`.
        // Purge them as well if a folder became private while already locked.
        for view in self.ivars().document.subviews() {
            if let Some(tile) = view.downcast_ref::<TileView>()
                && remove_departure(false, Some(ids), tile.ivars().ident)
            {
                tile.removeFromSuperview();
            }
        }
    }

    fn order_tile_subviews(&self, tiles: &[Retained<TileView>]) {
        // AppKit/AX traverses subviews in their actual order. Moving frames
        // alone leaves VoiceOver reading an old playlist order after a swap.
        let document = &self.ivars().document;
        let active: HashSet<_> = tiles.iter().map(|tile| tile.ivars().ident).collect();
        let mut ordered: Vec<Retained<NSView>> = document
            .subviews()
            .into_iter()
            .filter(|view| view.downcast_ref::<TileView>().is_none_or(|tile| !active.contains(&tile.ivars().ident)))
            .collect();
        ordered.extend(tiles.iter().map(|tile| widgets::view(tile)));
        document.setSubviews(&NSArray::from_retained_slice(&ordered));
    }

    fn show_downloads(&self, downloads: &[Download]) {
        let ivars = self.ivars();
        let text = match downloads {
            [] => None,
            [only] => Some(download_line(only)),
            many => Some(trf(
                "Downloading %ld wallpapers · %@",
                &[Arg::Int(i64::try_from(many.len()).unwrap_or(0)), text(format!("{:.0}%", overall(many) * 100.0))],
            )),
        };
        if let Some(text) = &text {
            ivars.status_text.setStringValue(&widgets::raw(text));
            let width = STATUS_WIDTH * overall(downloads).clamp(0.0, 1.0);
            ivars.status_fill.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(width, STATUS_BAR)));
        }
        let hidden = text.is_none();
        if ivars.status.isHidden() != hidden {
            widgets::reveal(&ivars.status, !hidden);
        }
    }

    #[allow(clippy::unused_self)]
    fn appear(&self, view: &Retained<NSView>, show: bool) {
        let empty = view.clone();
        if show {
            if !empty.isHidden() && empty.alphaValue() >= 1.0 {
                return;
            }
            empty.setHidden(false);
            let fade = RcBlock::new(move |animation: NonNull<NSAnimationContext>| {
                let animation = unsafe { animation.as_ref() };
                animation.setDuration(FADE_IN);
                animation.setTimingFunction(Some(&ease_out()));
                empty.animator().setAlphaValue(1.0);
            });
            NSAnimationContext::runAnimationGroup(&fade);
            return;
        }
        if empty.isHidden() {
            return;
        }
        let next = empty.clone();
        let done = RcBlock::new(move || {
            if next.alphaValue() == 0.0 {
                next.setHidden(true);
            }
        });
        let fade = RcBlock::new(move |animation: NonNull<NSAnimationContext>| {
            let animation = unsafe { animation.as_ref() };
            animation.setDuration(FADE_OUT);
            animation.setTimingFunction(Some(&ease_in()));
            empty.animator().setAlphaValue(0.0);
        });
        NSAnimationContext::runAnimationGroup_completionHandler(&fade, Some(&done));
    }

    fn rehover(&self) {
        if self.ivars().keyboard.get() {
            return;
        }
        let Some(window) = self.window() else {
            return;
        };
        let point = window.mouseLocationOutsideOfEventStream();
        for tile in self.ivars().tiles.borrow().iter() {
            let local = tile.convertPoint_fromView(point, None);
            let under = tile.visibleRect().size.width > 0.0 && objc2_foundation::NSPointInRect(local, tile.bounds());
            if under != tile.ivars().hovered.get() {
                tile.hover(under);
            }
        }
    }

    pub fn set_selected(&self, selected: Option<usize>) {
        for tile in self.ivars().tiles.borrow().iter() {
            tile.set_selected(Some(tile.ivars().index.get()) == selected);
        }
    }

    pub fn reveal(&self, index: usize) {
        let ivars = self.ivars();
        let frame = ivars.tiles.borrow().iter().find(|tile| tile.ivars().index.get() == index).map(|tile| tile.frame());
        if let Some(frame) = frame {
            let clip = ivars.scroll.contentView();
            let visible = clip.bounds();
            let rect = CGRect::new(
                CGPoint::new(frame.origin.x, frame.origin.y - PADDING),
                CGSize::new(frame.size.width, frame.size.height + PADDING * 2.0 + player::ROOM),
            );
            if rect.origin.y < visible.origin.y
                || rect.origin.y + rect.size.height > visible.origin.y + visible.size.height
            {
                let limit = (ivars.document.frame().size.height - visible.size.height).max(0.0);
                let origin = if rect.origin.y < visible.origin.y {
                    rect.origin.y
                } else {
                    rect.origin.y + rect.size.height - visible.size.height
                }
                .clamp(0.0, limit);
                let span = visible.size.height.max(1.0);
                let duration =
                    SCROLL_MIN + ((origin - visible.origin.y).abs() / span).min(1.0) * (SCROLL_MAX - SCROLL_MIN);
                let scroll = ivars.scroll.clone();
                let target = CGPoint::new(visible.origin.x, origin);
                let wall = self.retain();
                let group = RcBlock::new(move |context: NonNull<NSAnimationContext>| {
                    let context = unsafe { context.as_ref() };
                    context.setDuration(duration);
                    context.setTimingFunction(Some(&ease_in_out()));
                    clip.animator().setBoundsOrigin(target);
                    scroll.reflectScrolledClipView(&clip);
                });
                let done = RcBlock::new(move || wall.rehover());
                NSAnimationContext::runAnimationGroup_completionHandler(&group, Some(&done));
            }
        }
        self.rehover();
    }

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn relayout(&self, force: bool, animate: bool) {
        let ivars = self.ivars();
        let width = ivars.scroll.contentSize().width;
        if !force && (width - ivars.last_width.get()).abs() < 0.5 {
            return;
        }
        ivars.last_width.set(width);
        let tiles = ivars.tiles.borrow();
        let usable = (width - PADDING * 2.0).max(MIN_TILE);
        let list = ivars.list.get();
        let (columns, tile, height, gap) = if list {
            (1, usable, ROW_HEIGHT, 2.0)
        } else {
            let columns = ((usable + COLUMN_GAP) / (MIN_TILE + COLUMN_GAP)).floor().max(1.0);
            let tile = (usable - COLUMN_GAP * (columns - 1.0)) / columns;
            (columns as usize, tile, tile * TILE_ASPECT + LABEL_HEIGHT, ROW_GAP)
        };
        ivars.columns.set(columns);
        let header_room = if ivars.playlist.view.isHidden() { 0.0 } else { PLAYLIST_ROOM };
        ivars.playlist.view.setFrame(CGRect::new(CGPoint::new(PADDING, TOP), CGSize::new(usable, PLAYLIST_ROOM - TOP)));
        ivars.overview.layout(usable, header_room + 4.0);
        let playlist_room =
            header_room + if ivars.overview.height() > 0.0 { ivars.overview.height() + 8.0 } else { 0.0 };
        let mut kinds = ivars.kinds.frame();
        kinds.origin.y = CHIPS_TOP + playlist_room;
        ivars.kinds.setFrame(kinds);
        let top = playlist_room + if ivars.kinds.isHidden() { TOP } else { CHIPS_ROOM };
        ivars.list_header.place(usable, top, list, ivars.ranked.get());
        let top = top + if list { 30.0 } else { 0.0 };
        for (position, view) in tiles.iter().enumerate() {
            let column = (position % columns) as CGFloat;
            let row = (position / columns) as CGFloat;
            view.place(
                CGRect::new(
                    CGPoint::new(PADDING + column * (tile + COLUMN_GAP), top + row * (height + gap)),
                    CGSize::new(tile, if list { ROW_HEIGHT } else { height }),
                ),
                list,
                animate,
            );
        }
        let rows = tiles.len().div_ceil(columns) as CGFloat;
        let total = top + rows * (height + gap) + PADDING + player::ROOM;
        let visible = ivars.scroll.contentSize().height;
        ivars.document.setFrameSize(CGSize::new(width, total.max(visible)));
    }
}

#[cfg(test)]
mod list_tests {
    use super::*;
    #[test]
    fn departing_tile_never_fades_after_disappearing_from_locked_projection() {
        let public = ItemId::new_v4();
        let newly_private = ItemId::new_v4();
        let allowed = HashSet::from([public]);
        assert!(!remove_departure(false, Some(&allowed), public));
        assert!(remove_departure(false, Some(&allowed), newly_private));
        assert!(remove_departure(true, Some(&allowed), public));
        assert!(!remove_departure(false, None, newly_private));
    }

    #[test]
    fn visible_range_is_bounded_by_actual_grid_viewport_and_never_uses_hidden_rows() {
        assert_eq!(visible_tile_range(1000, 4, 50.0, 120.0, 290.0, 240.0), 8..16);
        assert_eq!(visible_tile_range(1000, 4, 50.0, 120.0, 0.0, 40.0), 0..0);
        assert_eq!(visible_tile_range(1000, 1, 200.0, 80.0, 80000.0, 200.0), 997..1000);
        assert_eq!(visible_tile_range(0, 0, 0.0, 0.0, 0.0, 0.0), 0..0);
    }

    #[test]
    fn list_columns_adapt_to_compact_width_and_keep_playlist_rank() {
        let wide = list_geometry(900.0, true);
        assert!(wide.columns.iter().all(Option::is_some));
        let compact = list_geometry(300.0, true);
        assert!(compact.columns.iter().all(Option::is_none));
        assert!(compact.name_width >= 60.0);
        assert!(wide.art_x > list_geometry(900.0, false).art_x);
    }
}
