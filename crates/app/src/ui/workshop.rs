use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use dispatch2::DispatchQueue;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSAlertStyle, NSButton, NSClipView, NSColor, NSControlSize,
    NSControlStateValueOn, NSEvent, NSImage, NSImageScaling, NSImageView, NSLayoutAttribute,
    NSLayoutConstraintOrientation, NSLineBreakMode, NSMenuItem, NSModalResponseCancel, NSPopUpButton,
    NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView, NSSearchField, NSStackView, NSStackViewDistribution,
    NSTextAlignment, NSTextField, NSView, NSWindow, NSWorkspace,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSString, NSURL};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResizeAspectFill};
use proto::{Request, Response, ResponseBody};
use tokio::task::AbortHandle;
use workshop::link;
use workshop::search::{Entry, Kind, Page, Query, Sort, sized_preview};

use uuid::Uuid;

use crate::app;
use crate::i18n::{Arg, text, tr, trf};
use crate::steam::{JobReport, Phase};
use crate::ui::palette::Theme;
use crate::ui::player;
use crate::ui::view::{FolderLock, Library, Steam};
use crate::ui::wall::TILE_ASPECT;
use crate::ui::widgets::{self, Weight};
use crate::ui::{dialogs, later, submit};

pub(super) mod preview;
use preview::{Cache, Key};

const PADDING: CGFloat = 18.0;
const GAP: CGFloat = 16.0;
const MIN_CARD: CGFloat = 220.0;
const CAPTION: CGFloat = 84.0;
const BUTTON: CGFloat = 104.0;
const RADIUS: CGFloat = 12.0;
const SEARCH_WIDTH: CGFloat = 180.0;
const MIN_BROWSER: CGFloat = 200.0;
const PREVIEW_REQUESTS: usize = 4;
const PREFETCH_MARGIN: CGFloat = 110.0;
const DETAIL_SIZE: CGSize = CGSize::new(380.0, 164.0);
static VIEWPORT_PENDING: AtomicBool = AtomicBool::new(false);
static PREVIEW_SERIAL: AtomicU64 = AtomicU64::new(1);
static SEARCH_SERIAL: AtomicU64 = AtomicU64::new(1);
const HUG: f32 = 999.0;
const KINDS: [(Kind, &str); 4] =
    [(Kind::Any, "All Kinds"), (Kind::Scene, "Scenes"), (Kind::Video, "Videos"), (Kind::Web, "Web Pages")];
// Steam uses the English tag verbatim; labels are translated only for display.
const CATEGORIES: [&str; 18] = [
    "All Categories",
    "Abstract",
    "Animal",
    "Anime",
    "Cartoon",
    "CGI",
    "Cyberpunk",
    "Fantasy",
    "Game",
    "Landscape",
    "Medieval",
    "Nature",
    "Pixel art",
    "Relaxing",
    "Retro",
    "Sci-Fi",
    "Technology",
    "Vehicle",
];
const SORTS: [(Sort, &str); 5] = [
    (Sort::Relevance, "Best Match"),
    (Sort::Trending, "Trending This Week"),
    (Sort::Popular, "Most Popular"),
    (Sort::Newest, "Newest"),
    (Sort::Updated, "Recently Updated"),
];

pub struct CardIvars {
    entry: Entry,
    details: Retained<NSButton>,
    image_note: Retained<NSTextField>,
    shown_pixels: Cell<Option<u32>>,
    clip: Retained<CALayer>,
    image: Retained<CALayer>,
    bar: Retained<CALayer>,
    name: Retained<NSTextField>,
    meta: Retained<NSTextField>,
    button: Retained<NSButton>,
    progress: Cell<Option<f64>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CardIvars]
    struct CardView;

    impl CardView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if event.clickCount() == 2 {
                self.preview();
            }
        }

        #[unsafe(method(previewWallpaper:))]
        fn preview_wallpaper(&self, _sender: Option<&AnyObject>) {
            self.preview();
        }
    }
);

fn open_page(id: u64) {
    if super::staging_denied() {
        return;
    }
    if let Some(url) = NSURL::URLWithString(&widgets::raw(&link::page(id))) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

fn viewport_changed() {
    if VIEWPORT_PENDING.swap(true, Ordering::Relaxed) {
        return;
    }
    DispatchQueue::main().exec_async(|| {
        VIEWPORT_PENDING.store(false, Ordering::Relaxed);
        super::update(|ui, _| {
            if let Some(workshop) = &mut ui.workshop {
                workshop.reconcile_previews();
            }
        });
    });
}

define_class!(
    #[unsafe(super(NSScrollView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct PreviewScroll;

    impl PreviewScroll {
        #[unsafe(method(reflectScrolledClipView:))]
        fn reflect_scrolled_clip_view(&self, clip: &NSClipView) {
            let () = unsafe { msg_send![super(self), reflectScrolledClipView: clip] };
            viewport_changed();
        }
    }
);

pub struct BrowserIvars {
    scroll: Retained<PreviewScroll>,
    document: Retained<widgets::Flipped>,
    cards: RefCell<Vec<Retained<CardView>>>,
    width: Cell<CGFloat>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BrowserIvars]
    struct BrowserView;

    impl BrowserView {
        #[unsafe(method(layout))]
        fn layout(&self) {
            let () = unsafe { msg_send![super(self), layout] };
            self.arrange(false);
            viewport_changed();
        }
    }
);

pub struct BrowseSnapshot {
    query: Query,
    draft: String,
    folder: Option<Uuid>,
    scroll: CGPoint,
    searched: bool,
}

pub struct Workshop {
    pub view: Retained<NSView>,
    pub search: Retained<NSSearchField>,
    folder: Retained<NSPopUpButton>,
    // Stable destination IDs plus the visible menu contents; rebuild only when they change.
    folders: Vec<(Uuid, String, Option<String>)>,
    opened: bool,
    kind: Retained<NSPopUpButton>,
    category: Retained<NSPopUpButton>,
    sort: Retained<NSPopUpButton>,
    mature: Retained<NSButton>,
    spinner: Retained<NSProgressIndicator>,
    banner: Retained<NSView>,
    banner_text: Retained<NSTextField>,
    banner_buttons: Vec<Retained<NSButton>>,
    note: Retained<NSTextField>,
    pages: Retained<NSTextField>,
    turns: [Retained<NSButton>; 2],
    browser: Retained<BrowserView>,
    query: Query,
    search_attempt: Option<u64>,
    shown: Query,
    restore_query: bool,
    restore_scroll: Option<CGPoint>,
    page: Page,
    active: bool,
    images: Cache<CFRetained<CGImage>>,
    desired: Vec<Key>,
    pending_images: HashMap<Key, Pending>,
    failed_images: HashSet<Key>,
    detail: Option<DetailPreview>,
    asked: HashSet<u64>,
}

fn count_text(count: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    return match count {
        1_000_000.. => trf("%@M", &[text(crate::i18n::decimal((count / 100_000) as f64 / 10.0, 1))]),
        10_000.. => trf("%@K", &[text((count / 1000).to_string())]),
        _ => count.to_string(),
    };
}

fn kind_label(kind: Kind) -> String {
    let key = match kind {
        Kind::Scene => "Scene",
        Kind::Video => "Video",
        Kind::Web => "Web Page",
        Kind::Any => "Wallpaper",
    };
    return tr(key);
}

fn about(entry: &Entry) -> String {
    let mut parts = vec![kind_label(entry.kind)];
    if entry.bytes > 0 {
        parts.push(super::state::size_text(entry.bytes));
    }
    if entry.subscriptions > 0 {
        parts.push(trf("%@ subscribers", &[text(count_text(entry.subscriptions))]));
    }
    return parts.join(" · ");
}

fn clipped(value: &str, max: usize) -> String {
    // A description can be long. Stop at a character boundary without allocating the whole body.
    let mut visible = value
        .split_whitespace()
        .enumerate()
        .flat_map(|(index, word)| (index > 0).then_some(' ').into_iter().chain(word.chars()));
    let mut result: String = visible.by_ref().take(max).collect();
    if visible.next().is_some() {
        result.push('…');
    }
    return result;
}

fn date(seconds: Option<u64>) -> Option<String> {
    let stamp = jiff::Timestamp::from_second(i64::try_from(seconds?).ok()?).ok()?;
    return Some(crate::i18n::date(stamp));
}

fn detail_text(entry: &Entry) -> String {
    let author = entry
        .author
        .as_deref()
        .map(|name| clipped(name, 70))
        .filter(|name| !name.is_empty())
        .or_else(|| entry.author_id.map(|id| id.to_string()))
        .unwrap_or_else(|| tr("Not provided"));
    let mut lines = vec![trf("Author: %@", &[text(author)]), about(entry)];
    if let Some(date) = date(entry.created_at) {
        lines.push(trf("Published: %@", &[text(date)]));
    }
    if let Some(date) = date(entry.updated_at) {
        lines.push(trf("Updated: %@", &[text(date)]));
    }
    if !entry.tags.is_empty() {
        let tags: Vec<_> = entry.tags.iter().take(12).map(|tag| tr(tag)).collect();
        lines.push(trf("Tags: %@", &[text(clipped(&tags.join(", "), 140))]));
    }
    let stats = [(entry.views, "%@ views"), (entry.favorites, "%@ favorites")]
        .into_iter()
        .filter(|(count, _)| *count != 0)
        .map(|(count, key)| trf(key, &[text(count_text(count))]))
        .collect::<Vec<_>>();
    if !stats.is_empty() {
        lines.push(stats.join(" · "));
    }
    if let Some(info) = entry.description.as_deref().map(|text| clipped(text, 220)).filter(|s| !s.is_empty()) {
        lines.push(info);
    }
    return lines.join("\n");
}

fn stage(job: &JobReport) -> String {
    return match job.state {
        Phase::Queued => tr("Waiting for other downloads…"),
        Phase::Installing => tr("Installing DepotDownloader…"),
        Phase::SignIn => tr("Waiting for you to sign in to Steam…"),
        Phase::Downloading => trf("Downloading %@", &[text(format!("{:.0}%", job.progress * 100.0))]),
        Phase::Importing => tr("Adding to library…"),
        _ => tr("Connecting to Steam…"),
    };
}

fn layers(card: &CardIvars, theme: &Theme, mtm: MainThreadMarker) {
    card.clip.setMasksToBounds(true);
    card.clip.setCornerRadius(RADIUS);
    card.clip.setBorderWidth(0.5);
    widgets::border(mtm, &card.clip, &theme.hairline);
    widgets::fill(mtm, &card.clip, &NSColor::quaternaryLabelColor());
    card.image.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
    widgets::fill(mtm, &card.bar, &theme.accent);
    card.bar.setHidden(true);
    card.clip.addSublayer(&card.image);
    card.clip.addSublayer(&card.bar);
}

impl CardView {
    fn new(mtm: MainThreadMarker, entry: &Entry, theme: &Theme, target: &AnyObject) -> Retained<Self> {
        let button = widgets::compact(mtm, "Download", Some(sel!(workshopGet:)), Some(target));
        button.setTag(isize::try_from(entry.id).unwrap_or(-1));
        let details = widgets::compact(mtm, "Preview", Some(sel!(previewWallpaper:)), None);
        details.setToolTip(Some(&widgets::ns("Preview wallpaper details")));
        let message = if entry.preview.is_some() { "Loading preview…" } else { "Preview unavailable" };
        let image_note = widgets::label(mtm, message, 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        image_note.setAlignment(NSTextAlignment::Center);
        let name = widgets::raw_label(mtm, &entry.title, 13.0, &Weight::Medium, &NSColor::labelColor());
        let ivars = CardIvars {
            entry: entry.clone(),
            details,
            image_note,
            shown_pixels: Cell::new(None),
            clip: CALayer::new(),
            image: CALayer::new(),
            bar: CALayer::new(),
            name,
            meta: widgets::raw_label(mtm, &about(entry), 11.0, &Weight::Regular, &NSColor::secondaryLabelColor()),
            button,
            progress: Cell::new(None),
        };
        let this = Self::alloc(mtm).set_ivars(ivars);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        let tip = format!("{}\n{}", entry.title, tr("Double-click for a preview"));
        this.setToolTip(Some(&widgets::raw(&tip)));
        let ivars = this.ivars();
        unsafe { ivars.details.setTarget(Some(&this)) };
        layers(ivars, theme, mtm);
        if let Some(layer) = this.layer() {
            layer.addSublayer(&ivars.clip);
        }
        this.addSubview(&ivars.image_note);
        this.addSubview(&ivars.name);
        this.addSubview(&ivars.meta);
        this.addSubview(&ivars.details);
        this.addSubview(&ivars.button);
        return this;
    }

    fn place(&self, frame: CGRect) {
        let ivars = self.ivars();
        self.setFrame(frame);
        let width = frame.size.width;
        let art = CGRect::new(CGPoint::ZERO, CGSize::new(width, width * TILE_ASPECT));
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        ivars.clip.setFrame(art);
        ivars.image.setFrame(art);
        CATransaction::commit();
        ivars
            .image_note
            .setFrame(CGRect::new(CGPoint::new(0.0, (art.size.height - 18.0) / 2.0), CGSize::new(width, 18.0)));
        let top = art.size.height + 6.0;
        ivars.name.setFrame(CGRect::new(CGPoint::new(2.0, top), CGSize::new(width - 4.0, 18.0)));
        ivars.meta.setFrame(CGRect::new(CGPoint::new(2.0, top + 20.0), CGSize::new(width - 4.0, 16.0)));
        let actions = top + 43.0;
        ivars.details.setFrame(CGRect::new(CGPoint::new(0.0, actions), CGSize::new(BUTTON, 24.0)));
        ivars.button.setFrame(CGRect::new(CGPoint::new(width - BUTTON, actions), CGSize::new(BUTTON, 24.0)));
        self.paint();
    }

    fn paint(&self) {
        let ivars = self.ivars();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        ivars.bar.setHidden(ivars.progress.get().is_none());
        let width = ivars.clip.bounds().size.width * ivars.progress.get().unwrap_or(0.0).clamp(0.0, 1.0);
        ivars.bar.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(width, 4.0)));
        CATransaction::commit();
    }

    fn show_image(&self, image: &CGImage, pixels: u32) {
        let ivars = self.ivars();
        if ivars.shown_pixels.replace(Some(pixels)) == Some(pixels) {
            return;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        unsafe { ivars.image.setContents(Some(crate::cf::object(image))) };
        CATransaction::commit();
        ivars.image_note.setHidden(true);
    }

    fn placeholder(&self, failed: bool) {
        let ivars = self.ivars();
        if ivars.shown_pixels.take().is_some() {
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            unsafe { ivars.image.setContents(None) };
            CATransaction::commit();
        }
        let message =
            if failed || ivars.entry.preview.is_none() { "Preview unavailable" } else { "Loading preview…" };
        ivars.image_note.setStringValue(&widgets::ns(message));
        ivars.image_note.setHidden(false);
    }

    fn preview(&self) {
        let id = self.ivars().entry.id;
        // The sheet owns only one on-demand detail image, not one image view per search result.
        later(move |ui, _| {
            if let Some(workshop) = &mut ui.workshop {
                workshop.open_detail(id);
            }
        });
    }

    fn sync(&self, entry: &Entry, steam: &Steam, asked: bool) {
        let ivars = self.ivars();
        let job = steam.job(entry.id);
        let (title, enabled) = match job {
            Some(job) => ("Cancel", job.state != Phase::Importing),
            None if steam.owned.contains(&entry.id) => ("In Library", false),
            None => ("Download", !asked),
        };
        let line = match job {
            Some(job) => stage(job),
            None if asked => tr("Connecting to Steam…"),
            None => about(entry),
        };
        ivars.button.setTitle(&widgets::ns(title));
        ivars.button.setEnabled(enabled);
        ivars.meta.setStringValue(&widgets::raw(&line));
        ivars.progress.set(job.map(|job| job.progress));
        self.paint();
    }
}

impl BrowserView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let scroll = PreviewScroll::alloc(mtm).set_ivars(());
        let scroll: Retained<PreviewScroll> = unsafe { msg_send![super(scroll), init] };
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        let document = widgets::Flipped::new(mtm);
        scroll.setDocumentView(Some(&document));
        let ivars = BrowserIvars { scroll, document, cards: RefCell::new(Vec::new()), width: Cell::new(0.0) };
        let this = Self::alloc(mtm).set_ivars(ivars);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.addSubview(&this.ivars().scroll);
        widgets::pin(&this.ivars().scroll, &this, 0.0);
        return this;
    }

    fn fill(&self, cards: Vec<Retained<CardView>>) {
        let ivars = self.ivars();
        for card in ivars.cards.borrow_mut().drain(..) {
            card.placeholder(false);
            card.removeFromSuperview();
        }
        for card in &cards {
            ivars.document.addSubview(card);
        }
        *ivars.cards.borrow_mut() = cards;
        self.arrange(true);
        ivars.document.scrollPoint(CGPoint::ZERO);
        viewport_changed();
    }

    fn card(&self, id: u64) -> Option<Retained<CardView>> {
        return self.ivars().cards.borrow().iter().find(|card| card.ivars().entry.id == id).cloned();
    }

    fn preview_keys(&self) -> Vec<Key> {
        let ivars = self.ivars();
        let visible = ivars.scroll.documentVisibleRect();
        if visible.size.width <= 1.0 || visible.size.height <= 1.0 {
            return Vec::new();
        }
        let near = CGRect::new(
            CGPoint::new(visible.origin.x, visible.origin.y - PREFETCH_MARGIN),
            CGSize::new(visible.size.width, visible.size.height + PREFETCH_MARGIN * 2.0),
        );
        let cards = ivars.cards.borrow();
        let ordered =
            cards.iter().filter(|card| preview::intersects(near, card.frame()) && card.ivars().entry.preview.is_some());
        let count = ordered.clone().count();
        let scale = self.window().map_or(2.0, |window| window.backingScaleFactor());
        // Actual visible rows get priority over neighbors. The neighborhood is small and byte-budgeted.
        let mut keys: Vec<_> = ordered
            .filter_map(|card| {
                let entry = &card.ivars().entry;
                let pixels = preview::card_pixels(card.frame().size.width, scale, count);
                Some((
                    !preview::intersects(visible, card.frame()),
                    Key { id: entry.id, url: entry.preview.clone()?, pixels },
                ))
            })
            .collect();
        keys.sort_by_key(|(near, _)| *near);
        return keys.into_iter().map(|(_, key)| key).collect();
    }

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn arrange(&self, force: bool) {
        let ivars = self.ivars();
        let room = ivars.scroll.contentSize();
        if !force && (room.width - ivars.width.get()).abs() < 0.5 {
            return;
        }
        ivars.width.set(room.width);
        let cards = ivars.cards.borrow();
        let usable = (room.width - PADDING * 2.0).max(MIN_CARD);
        let columns = ((usable + GAP) / (MIN_CARD + GAP)).floor().max(1.0);
        let width = (usable - GAP * (columns - 1.0)) / columns;
        let height = width * TILE_ASPECT + CAPTION;
        let columns = columns as usize;
        for (position, card) in cards.iter().enumerate() {
            let (column, row) = ((position % columns) as CGFloat, (position / columns) as CGFloat);
            let origin = CGPoint::new(PADDING + column * (width + GAP), PADDING + row * (height + GAP));
            card.place(CGRect::new(origin, CGSize::new(width, height)));
        }
        let rows = cards.len().div_ceil(columns) as CGFloat;
        let total = PADDING * 2.0 + rows * (height + GAP);
        ivars.document.setFrameSize(CGSize::new(room.width, total.max(room.height)));
    }
}

fn popup(mtm: MainThreadMarker, titles: &[&str], target: &AnyObject) -> Retained<NSPopUpButton> {
    let popup = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
    let titles: Vec<Retained<NSString>> = titles.iter().map(|title| widgets::ns(title)).collect();
    popup.addItemsWithTitles(&NSArray::from_retained_slice(&titles));
    unsafe {
        popup.setTarget(Some(target));
        popup.setAction(Some(sel!(workshopSearch:)));
    }
    return popup;
}

fn choice_index<T: Copy + PartialEq>(list: &[(T, &str)], value: T) -> isize {
    return list
        .iter()
        .position(|(candidate, _)| *candidate == value)
        .and_then(|index| isize::try_from(index).ok())
        .unwrap_or(0);
}

fn choice<T: Copy>(list: &[(T, &str)], popup: &NSPopUpButton) -> Option<T> {
    let index = usize::try_from(popup.indexOfSelectedItem()).ok()?;
    return list.get(index).map(|(value, _)| *value);
}

fn category_at(index: isize) -> &'static str {
    let Some(index) = usize::try_from(index).ok().filter(|&value| value != 0) else { return "" };
    return CATEGORIES.get(index).copied().unwrap_or("");
}

// Ignore results that return after the user changes a search, filter, sort or page.
fn requested(query: &Query, request: &Request) -> bool {
    let Request::WorkshopSearch { text, kind, category, sort, mature, page } = request else { return false };
    return &query.text == text
        && query.kind == *kind
        && &query.category == category
        && query.sort == *sort
        && query.mature == *mature
        && query.page == *page;
}

fn banner(
    mtm: MainThreadMarker,
    target: &AnyObject,
) -> (Retained<NSView>, Retained<NSTextField>, Vec<Retained<NSButton>>) {
    let icon = widgets::symbol_view(mtm, "shippingbox", 15.0, &NSColor::secondaryLabelColor());
    let label = widgets::label(mtm, "", 12.0, &Weight::Regular, &NSColor::labelColor());
    label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    label.setMaximumNumberOfLines(2);
    let get = widgets::compact(mtm, "Download Files", Some(sel!(sceneFiles:)), Some(target));
    let choose = widgets::compact(mtm, "Choose Folder…", Some(sel!(chooseSceneFiles:)), Some(target));
    let gap = widgets::spacer(mtm);
    let row = widgets::stack(mtm, &[&icon, &label, &gap, &get, &choose], false, 10.0);
    row.setEdgeInsets(widgets::insets(10.0, 14.0, 10.0, 14.0));
    row.setHuggingPriority_forOrientation(HUG, NSLayoutConstraintOrientation::Vertical);
    let card = widgets::surface(mtm, &row, RADIUS, &NSColor::quaternarySystemFillColor(), None);
    let holder = side_padded(widgets::stack(mtm, &[&card], false, 0.0));
    holder.setDistribution(NSStackViewDistribution::Fill);
    return (widgets::view(&holder), label, vec![get, choose]);
}

// Rows keep their own margins and height, so all the room left goes to the wallpapers.
fn side_padded(row: Retained<NSStackView>) -> Retained<NSStackView> {
    row.setEdgeInsets(widgets::insets(0.0, PADDING, 0.0, PADDING));
    row.setHuggingPriority_forOrientation(HUG, NSLayoutConstraintOrientation::Vertical);
    return row;
}

fn latest_search(pending: Option<u64>, serial: Option<u64>, query: &Query, request: &Request) -> bool {
    return pending.is_some() && pending == serial && requested(query, request);
}

// Whether two searches differ in nothing but the page.
fn same_search(one: &Query, other: &Query) -> bool {
    return Query { page: other.page, ..one.clone() } == *other;
}

fn public_destination(lock: Option<&FolderLock>) -> bool {
    // Private imports must not pass through the public Workshop staging/import path, even when unlocked.
    return lock.is_some_and(|lock| !lock.locked);
}

fn clear_pending(asked: &mut HashSet<u64>, item: &str, response: Option<&Response>) -> bool {
    if matches!(response.map(|response| &response.body), Some(ResponseBody::Err(body)) if body.code == proto::ErrorCode::ConsentRequired)
    {
        return false;
    }
    // Card requests always use the canonical number; a dropped URL for the same item is independent.
    return item.parse::<u64>().ok().filter(|id| id.to_string() == item).is_some_and(|id| asked.remove(&id));
}

fn search_field(mtm: MainThreadMarker, target: &AnyObject) -> Retained<NSSearchField> {
    let search = NSSearchField::new(mtm);
    search.setPlaceholderString(Some(&widgets::ns("Search or paste a Workshop link")));
    search.setToolTip(Some(&widgets::ns(
        "Steam can include approximate matches. Put words in quotes for an exact match.",
    )));
    search.setSendsWholeSearchString(true);
    search.widthAnchor().constraintGreaterThanOrEqualToConstant(SEARCH_WIDTH).setActive(true);
    search.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    unsafe {
        search.setTarget(Some(target));
        search.setAction(Some(sel!(workshopSearch:)));
    }
    return search;
}

fn filter_row(
    mtm: MainThreadMarker,
    kind: &NSPopUpButton,
    category: &NSPopUpButton,
    sort: &NSPopUpButton,
) -> Retained<NSStackView> {
    let gap = widgets::spacer(mtm);
    let hint =
        widgets::label(mtm, "Use quotes for exact matches", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
    hint.setToolTip(Some(&widgets::ns(
        "Steam can include approximate matches. Put words in quotes for an exact match.",
    )));
    return side_padded(widgets::stack(mtm, &[kind, category, sort, &gap, &hint], false, 8.0));
}

impl Workshop {
    pub fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let search = search_field(mtm, target);
        let kind = popup(mtm, &KINDS.map(|(_, title)| title), target);
        let category = popup(mtm, &CATEGORIES, target);
        kind.setToolTip(Some(&widgets::ns("Filter by wallpaper type")));
        category.setToolTip(Some(&widgets::ns("Filter by Workshop category")));
        let sort = popup(mtm, &SORTS.map(|(_, title)| title), target);
        sort.setToolTip(Some(&widgets::ns("Sort Workshop results")));
        sort.selectItemAtIndex(1);
        let mature = unsafe {
            NSButton::checkboxWithTitle_target_action(
                &widgets::ns("Mature Content"),
                Some(target),
                Some(sel!(workshopMature:)),
                mtm,
            )
        };
        mature.setToolTip(Some(&widgets::ns("Also show wallpapers Steam marks as questionable or mature")));
        let spinner = NSProgressIndicator::new(mtm);
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setControlSize(NSControlSize::Small);
        spinner.setDisplayedWhenStopped(false);
        let bar = side_padded(widgets::stack(mtm, &[&search, &spinner, &mature], false, 10.0));
        bar.setDistribution(NSStackViewDistribution::Fill);
        let filters = filter_row(mtm, &kind, &category, &sort);
        let folder = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
        folder.addItemWithTitle(&widgets::ns("Unfiled"));
        folder.setControlSize(NSControlSize::Small);
        folder.setToolTip(Some(&widgets::ns("Workshop downloads can only be saved to public folders.")));
        if let Some(menu) = folder.menu() {
            menu.setAutoenablesItems(false);
        }
        let into =
            widgets::label(mtm, "Public download folder", 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());

        let (banner, banner_text, banner_buttons) = banner(mtm, target);
        let browser = BrowserView::new(mtm);
        let note = widgets::label(mtm, "", 13.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        note.setAlignment(NSTextAlignment::Center);
        note.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        note.setMaximumNumberOfLines(3);

        let pages = widgets::label(mtm, "", 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        let turns = [("Previous", -1), ("Next", 1)].map(|(title, tag)| {
            let button = widgets::compact(mtm, title, Some(sel!(workshopTurn:)), Some(target));
            button.setTag(tag);
            button.setEnabled(false);
            return button;
        });
        let gap = widgets::spacer(mtm);
        let ends: [&NSView; 6] = [&into, &folder, &gap, &pages, &turns[0], &turns[1]];
        let footer = side_padded(widgets::stack(mtm, &ends, false, 8.0));

        let rows: [&NSView; 5] = [&bar, &filters, &banner, &browser, &footer];
        let content = widgets::stack(mtm, &rows, true, 12.0);
        content.setAlignment(NSLayoutAttribute::Leading);
        content.setDistribution(NSStackViewDistribution::Fill);
        content.setEdgeInsets(widgets::insets(10.0, 0.0, player::ROOM, 0.0));
        for row in rows {
            row.leadingAnchor().constraintEqualToAnchor(&content.leadingAnchor()).setActive(true);
            row.trailingAnchor().constraintEqualToAnchor(&content.trailingAnchor()).setActive(true);
        }
        browser.heightAnchor().constraintGreaterThanOrEqualToConstant(MIN_BROWSER).setActive(true);
        browser.addSubview(&note);
        note.setTranslatesAutoresizingMaskIntoConstraints(false);
        note.centerXAnchor().constraintEqualToAnchor(&browser.centerXAnchor()).setActive(true);
        note.centerYAnchor().constraintEqualToAnchor(&browser.centerYAnchor()).setActive(true);
        note.widthAnchor().constraintLessThanOrEqualToConstant(460.0).setActive(true);
        return Self {
            view: widgets::view(&content),
            folder,
            folders: Vec::new(),
            opened: false,
            search,
            kind,
            category,
            sort,
            mature,
            spinner,
            banner,
            banner_text,
            banner_buttons,
            note,
            pages,
            turns,
            browser,
            query: Query { page: 1, ..Query::default() },
            search_attempt: None,
            shown: Query::default(),
            restore_query: false,
            restore_scroll: None,
            page: Page::default(),
            active: false,
            images: Cache::new(preview::CACHE_BYTES, preview::CACHE_ENTRIES),
            desired: Vec::new(),
            pending_images: HashMap::new(),
            failed_images: HashSet::new(),
            detail: None,
            asked: HashSet::new(),
        };
    }

    pub fn open(&mut self) {
        if self.search_attempt.is_some() {
            return;
        }
        if std::mem::take(&mut self.restore_query) {
            self.opened = true;
            self.request();
        } else if !std::mem::replace(&mut self.opened, true) || self.page.entries.is_empty() {
            self.find();
        }
    }

    pub fn snapshot(&self) -> BrowseSnapshot {
        let mut query = self.query.clone();
        if self.search_attempt.is_none() && self.page.page > 0 {
            query.page = self.page.page;
        }
        let scroll = self.restore_scroll.unwrap_or_else(|| self.browser.ivars().scroll.documentVisibleRect().origin);
        return BrowseSnapshot {
            query,
            draft: self.search.stringValue().to_string(),
            folder: self.selected_folder(),
            scroll,
            searched: self.opened || self.restore_query,
        };
    }

    pub fn restore(&mut self, snapshot: BrowseSnapshot) {
        let mature = self.query.mature;
        self.query = snapshot.query;
        let changed = self.query.mature != mature;
        self.query.mature = mature;
        if changed {
            self.query.page = 1;
        }
        self.search.setStringValue(&widgets::raw(&snapshot.draft));
        self.kind.selectItemAtIndex(choice_index(&KINDS, self.query.kind));
        self.category.selectItemAtIndex(
            CATEGORIES
                .iter()
                .position(|tag| *tag == self.query.category)
                .and_then(|index| isize::try_from(index).ok())
                .unwrap_or(0),
        );
        self.sort.selectItemAtIndex(choice_index(&SORTS, self.query.sort));
        self.mature.setState(if self.query.mature { NSControlStateValueOn } else { 0 });
        let folder = snapshot.folder.and_then(|id| self.folders.iter().position(|(folder, _, _)| *folder == id));
        self.folder.selectItemAtIndex(folder.and_then(|index| isize::try_from(index + 1).ok()).unwrap_or(0));
        self.restore_query = snapshot.searched;
        self.restore_scroll = (!changed).then_some(snapshot.scroll);
    }

    fn selected_folder(&self) -> Option<Uuid> {
        let index = usize::try_from(self.folder.indexOfSelectedItem()).ok()?.checked_sub(1)?;
        return self.folders.get(index).map(|(folder, _, _)| *folder);
    }

    // The Settings switch and this checkbox are one persisted preference.
    // Invalidate both metadata and thumbnails before a safe requery: even a
    // completed mature result or an open detail must disappear on opt-out.
    pub fn sync_maturity(&mut self, mature: bool) {
        self.mature.setState(if mature { NSControlStateValueOn } else { 0 });
        if self.query.mature == mature {
            return;
        }
        let searched = self.opened || self.restore_query || self.search_attempt.is_some();
        self.query.mature = mature;
        self.query.page = 1;
        self.search_attempt = None;
        self.restore_scroll = None;
        self.page = Page::default();
        self.pending_images.clear();
        self.failed_images.clear();
        self.desired.clear();
        self.images.clear();
        if let Some(mut detail) = self.detail.take() {
            detail.reset();
            if let Some(parent) = self.view.window()
                && parent.attachedSheet().is_some_and(|sheet| sheet == detail.window)
            {
                parent.endSheet_returnCode(&detail.window, NSModalResponseCancel);
                detail.window.orderOut(None);
            }
        }
        self.browser.fill(Vec::new());
        self.note.setStringValue(&widgets::raw(""));
        unsafe { self.spinner.stopAnimation(None) };
        self.show_pages();
        self.restore_query = searched;
        self.opened = false;
        if searched && self.active {
            self.open();
        }
    }

    pub fn open_once(&mut self) {
        if !self.opened {
            self.open();
        }
    }

    pub fn sync_folders(&mut self, library: &Library) {
        let open = (0..library.folders.len()).filter(|index| public_destination(library.locks.get(*index)));
        let current = open.clone().map(|index| {
            (
                library.folder_ids[index],
                library.folders[index].as_str(),
                library.icons.get(index).and_then(Option::as_deref),
            )
        });
        if self.folders.iter().map(|(id, name, icon)| (*id, name.as_str(), icon.as_deref())).eq(current) {
            return;
        }
        let chosen = self.selected_folder();
        self.folder.removeAllItems();
        self.folder.addItemWithTitle(&widgets::ns("Unfiled"));
        for index in open.clone() {
            let item = NSMenuItem::new(self.folder.mtm());
            item.setTitle(&widgets::raw(&library.folders[index]));
            item.setImage(library.folder_image(index).or_else(|| widgets::symbol("folder", 12.0)).as_deref());
            if let Some(menu) = self.folder.menu() {
                menu.addItem(&item);
            }
        }
        self.folders = open
            .map(|index| {
                (library.folder_ids[index], library.folders[index].clone(), library.icons.get(index).cloned().flatten())
            })
            .collect();
        let at = chosen.and_then(|id| self.folders.iter().position(|(folder, _, _)| *folder == id));
        self.folder.selectItemAtIndex(at.and_then(|at| isize::try_from(at + 1).ok()).unwrap_or(0));
    }

    pub fn find(&mut self) {
        self.restore_query = false;
        self.restore_scroll = None;
        let words = self.search.stringValue().to_string().trim().to_string();
        let retyped = words != self.query.text;
        // Pick a useful default on the first search, but don't overwrite a user's date/popularity sort.
        let sort = choice(&SORTS, &self.sort).unwrap_or_default();
        if retyped && words.is_empty() && sort == Sort::Relevance {
            self.sort.selectItemAtIndex(1);
        } else if retyped && self.query.text.is_empty() && sort == Sort::Trending {
            self.sort.selectItemAtIndex(0);
        }
        let category = category_at(self.category.indexOfSelectedItem());
        self.query = Query {
            text: words,
            kind: choice(&KINDS, &self.kind).unwrap_or_default(),
            category: category.to_string(),
            sort: choice(&SORTS, &self.sort).unwrap_or_default(),
            mature: self.query.mature,
            page: 1,
        };
        self.request();
    }

    pub fn turn(&mut self, step: isize) {
        let page = self.page.page.saturating_add_signed(i32::try_from(step).unwrap_or(0)).max(1);
        if page <= self.page.pages {
            self.restore_scroll = None;
            self.query.page = page;
            self.request();
        }
    }

    fn request(&mut self) {
        let serial = SEARCH_SERIAL.fetch_add(1, Ordering::Relaxed);
        self.search_attempt = Some(serial);
        unsafe { self.spinner.startAnimation(None) };
        self.turns.iter().for_each(|button| button.setEnabled(false));
        let Query { text, kind, category, sort, mature, page } = self.query.clone();
        submit(move |app| {
            app.submit_workshop_search(Request::WorkshopSearch { text, kind, category, sort, mature, page }, serial);
            return None;
        });
    }

    pub fn answer(
        &mut self,
        mtm: MainThreadMarker,
        attempt: (Option<u64>, &Request),
        response: &Response,
        steam: &Steam,
        theme: &Theme,
        target: &AnyObject,
    ) {
        let (serial, request) = attempt;
        if !latest_search(self.search_attempt, serial, &self.query, request) {
            return;
        }
        self.search_attempt = None;
        unsafe { self.spinner.stopAnimation(None) };
        let answer = match &response.body {
            ResponseBody::Ok { data } => {
                serde_json::from_value::<Page>(data.clone()).map_err(|error| error.to_string())
            }
            ResponseBody::Err(body) => Err(body.message.clone()),
        };
        let message = match &answer {
            Ok(page) if page.entries.is_empty() => tr("Nothing found. Try different words or filters."),
            Ok(_) => String::new(),
            Err(error) => trf("Couldn’t load the Workshop: %@", &[text(crate::i18n::tr_error(error))]),
        };
        if answer.is_err() && !self.page.entries.is_empty() && same_search(&self.shown, &self.query) {
            // Only turning the page failed: the one that is shown stays, and turning can be tried again.
            self.query.page = self.page.page;
            self.show_pages();
            dialogs::notice(&message);
            return;
        }
        self.note.setStringValue(&widgets::raw(&message));
        self.shown = self.query.clone();
        self.page = answer.unwrap_or_default();
        let cards: Vec<_> = self.page.entries.iter().map(|entry| CardView::new(mtm, entry, theme, target)).collect();
        // A new result set invalidates queued or in-flight previews, even if an item ID is repeated.
        self.pending_images.clear();
        self.failed_images.clear();
        self.desired.clear();
        self.browser.fill(cards);
        if let Some(position) = self.restore_scroll.take() {
            self.browser.ivars().document.scrollPoint(position);
        }
        self.reconcile_previews();
        self.show_pages();
        self.sync(steam);
    }

    fn show_pages(&self) {
        let number = |value: u64| Arg::Int(i64::try_from(value).unwrap_or(i64::MAX));
        let (page, pages, total) = (u64::from(self.page.page), u64::from(self.page.pages), self.page.total);
        let label = if self.page.entries.is_empty() {
            String::new()
        } else {
            trf("Page %ld of %ld · %ld wallpapers", &[number(page), number(pages.max(1)), number(total)])
        };
        self.pages.setStringValue(&widgets::raw(&label));
        self.turns[0].setEnabled(self.page.page > 1);
        self.turns[1].setEnabled(self.page.page < self.page.pages);
    }

    pub fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        if active {
            self.reconcile_previews();
            self.prepare_detail();
        } else {
            self.pending_images.clear();
            self.failed_images.clear();
            self.desired.clear();
            // Release every layer reference as well as the cache. Hiding an NSView alone retains its contents.
            for card in self.browser.ivars().cards.borrow().iter() {
                card.placeholder(false);
            }
            self.images.clear();
            if let Some(detail) = &mut self.detail {
                detail.reset();
            }
        }
    }

    fn reconcile_previews(&mut self) {
        if !self.active {
            return;
        }
        let next = self.browser.preview_keys();
        if next == self.desired {
            return;
        }
        let visible: HashSet<_> = next.iter().cloned().collect();
        self.pending_images.retain(|key, _| visible.contains(key));
        self.failed_images.retain(|key| visible.contains(key));
        self.desired = next;
        for card in self.browser.ivars().cards.borrow().iter() {
            let id = card.ivars().entry.id;
            if let Some(key) = self.desired.iter().find(|key| key.id == id) {
                if let Some(image) = self.images.get(key) {
                    card.show_image(image, key.pixels);
                    continue;
                }
                card.placeholder(self.failed_images.contains(key));
            } else {
                card.placeholder(false);
            }
        }
        self.pump_images();
    }

    fn pump_images(&mut self) {
        while self.active && self.pending_images.len() < PREVIEW_REQUESTS {
            let next = self.desired.iter().find(|key| {
                !self.images.contains(key)
                    && !self.pending_images.contains_key(key)
                    && !self.failed_images.contains(key)
            });
            let Some(key) = next.cloned() else { break };
            if let Some(pending) = fetch_preview(&key, false) {
                self.pending_images.insert(key, pending);
            } else {
                self.mark_failed(key);
            }
        }
    }

    fn mark_failed(&mut self, key: Key) {
        if let Some(card) = self.browser.card(key.id) {
            card.placeholder(true);
        }
        self.failed_images.insert(key);
    }

    fn picture(&mut self, serial: u64, key: Key, pixels: Option<super::raster::Pixels>) {
        // A cancelled or superseded request cannot resurrect hidden or changed content.
        if !self.active || !pending_matches(self.pending_images.get(&key).map(|pending| pending.serial), serial) {
            return;
        }
        self.pending_images.remove(&key);
        if self.desired.contains(&key) {
            let visible: HashSet<_> = self.desired.iter().cloned().collect();
            let saved = pixels.is_some_and(|image| self.images.insert(key.clone(), image.0, image.1, &visible));
            if saved {
                if let Some(image) = self.images.get(&key) {
                    if let Some(card) = self.browser.card(key.id) {
                        card.show_image(image, key.pixels);
                    }
                    if let Some(detail) = &mut self.detail
                        && !detail.has_image
                        && detail.key.as_ref().is_some_and(|wanted| wanted.id == key.id && wanted.url == key.url)
                    {
                        detail.show_image(image);
                    }
                }
            } else {
                self.mark_failed(key);
            }
        }
        self.pump_images();
    }

    fn open_detail(&mut self, id: u64) {
        if !self.active {
            return;
        }
        let Some(window) = self.view.window() else { return };
        if window.attachedSheet().is_some() {
            return;
        }
        let Some(entry) = self.page.entries.iter().find(|entry| entry.id == id) else { return };
        let mtm = self.view.mtm();
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(NSAlertStyle::Informational);
        alert.setMessageText(&widgets::raw(&clipped(&entry.title, 100)));
        alert.setInformativeText(&widgets::raw(&detail_text(entry)));
        let sheet = next_preview_serial();
        let pixels = preview::detail_pixels(DETAIL_SIZE.width, window.backingScaleFactor());
        let key = entry.preview.as_ref().map(|url| Key { id, url: url.clone(), pixels });
        let detail = DetailPreview::new(mtm, sheet, key, alert.window());
        alert.setAccessoryView(Some(&detail.view));
        let close = alert.addButtonWithTitle(&widgets::ns("Close"));
        detail.view.addSubview(&widgets::escape_for(&close));
        let manage = alert.addButtonWithTitle(&widgets::ns("Subscribe / Unsubscribe on Steam…"));
        manage.setToolTip(Some(&widgets::ns("Opens this item in Steam Workshop. Downloads in LiveWall are separate.")));
        let done = RcBlock::new(move |response| {
            later(move |ui, _| {
                if let Some(workshop) = &mut ui.workshop {
                    workshop.close_detail(sheet);
                }
            });
            if response == NSAlertSecondButtonReturn {
                open_page(id);
            }
        });
        self.detail = Some(detail);
        self.prepare_detail();
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&done));
    }

    fn prepare_detail(&mut self) {
        if !self.active {
            return;
        }
        let Some(detail) = &mut self.detail else { return };
        if detail.finished || detail.pending.is_some() {
            return;
        }
        let Some(key) = detail.key.clone() else { return };
        // Show the existing card pixels immediately, then fetch only this larger detail if necessary.
        if let Some(card) = self.desired.iter().find(|card| card.id == key.id && card.url == key.url)
            && let Some(image) = self.images.get(card)
        {
            detail.show_image(image);
            if card.pixels >= key.pixels {
                detail.finished = true;
                return;
            }
        }
        detail.pending = fetch_preview(&key, true);
        if detail.pending.is_none() {
            detail.failed();
        }
    }

    fn detail_picture(&mut self, serial: u64, key: &Key, pixels: Option<super::raster::Pixels>) {
        let Some(detail) = &mut self.detail else { return };
        if !self.active
            || detail.key.as_ref() != Some(key)
            || !pending_matches(detail.pending.as_ref().map(|pending| pending.serial), serial)
        {
            return;
        }
        detail.pending = None;
        detail.finished = true;
        match pixels {
            Some(image) if image.1 <= 8 * 1_048_576 => detail.show_image(&image.0),
            _ => detail.failed(),
        }
    }

    fn close_detail(&mut self, sheet: u64) {
        if self.detail.as_ref().is_some_and(|detail| detail.sheet == sheet)
            && let Some(mut detail) = self.detail.take()
        {
            detail.reset();
        }
    }

    pub fn sync(&self, steam: &Steam) {
        for (entry, card) in self.page.entries.iter().zip(self.browser.ivars().cards.borrow().iter()) {
            card.sync(entry, steam, self.asked.contains(&entry.id));
        }
        let fetching = steam.fetches_files();
        self.banner.setHidden(steam.files);
        let line = fetching.map_or_else(
            || tr("Scenes need files from Wallpaper Engine (about 70 MB). They are downloaded once, with your Steam account."),
            |job| trf("Wallpaper Engine files: %@", &[text(stage(job))]),
        );
        self.banner_text.setStringValue(&widgets::raw(&line));
        self.banner_buttons.iter().for_each(|button| button.setHidden(fetching.is_some()));
    }

    pub fn get(&mut self, tag: isize, steam: &Steam) {
        // The asynchronous action must not download whatever now occupies the old card's index.
        let Ok(id) = u64::try_from(tag) else { return };
        if !self.page.entries.iter().any(|entry| entry.id == id) {
            return;
        }
        let request = if let Some(job) = steam.job(id) {
            if job.state == Phase::Importing {
                return;
            }
            Request::DownloadCancel { id: job.id.clone() }
        } else {
            if steam.owned.contains(&id) || !self.asked.insert(id) {
                return;
            }
            let folder = self.selected_folder().map(|folder| folder.to_string());
            // Destination belongs to this request/job, never the next item with the same Workshop ID.
            Request::WorkshopDownload { item: id.to_string(), consent: false, again: false, folder }
        };
        self.sync(steam);
        if app::with(|app| app.submit(request)).is_none() {
            self.asked.remove(&id);
            self.sync(steam);
        }
    }

    // No destination is stored here. This only releases the pending button after a reply or consent dismissal.
    pub fn settle(&mut self, item: &str, response: Option<&Response>, steam: &Steam) {
        if clear_pending(&mut self.asked, item, response) {
            self.sync(steam);
        }
    }
}

struct Pending {
    _owner: Arc<()>,
    serial: u64,
    abort: AbortHandle,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

fn next_preview_serial() -> u64 {
    return PREVIEW_SERIAL.fetch_add(1, Ordering::Relaxed);
}

fn pending_matches(pending: Option<u64>, returned: u64) -> bool {
    return pending == Some(returned);
}

fn fetch_preview(key: &Key, detail: bool) -> Option<Pending> {
    if crate::staging_active() {
        return None;
    }
    let serial = next_preview_serial();
    let key = key.clone();
    let url = sized_preview(&key.url, key.pixels);
    let owner = Arc::new(());
    let ticket = Arc::downgrade(&owner);
    let finish = move |key: Key, pixels| {
        super::deliver(move |ui| {
            if let Some(workshop) = &mut ui.workshop {
                if detail {
                    workshop.detail_picture(serial, &key, pixels);
                } else {
                    workshop.picture(serial, key, pixels);
                }
            }
        });
    };
    let task = app::with(|app| {
        app.fetch(url, move |bytes| {
            let copy = key.clone();
            if !super::raster::submit(&ticket, move || {
                let pixels = bytes
                    .as_deref()
                    .and_then(|data| preview::decode(data, copy.pixels))
                    .map(|(image, bytes)| super::raster::Pixels(image, bytes));
                finish(copy, pixels);
            }) {
                finish(key, None);
            }
        })
    })?;
    return Some(Pending { _owner: owner, serial, abort: task.abort_handle() });
}

struct DetailPreview {
    sheet: u64,
    key: Option<Key>,
    window: Retained<NSWindow>,
    view: Retained<NSImageView>,
    note: Retained<NSTextField>,
    has_image: bool,
    finished: bool,
    pending: Option<Pending>,
}

impl DetailPreview {
    fn new(mtm: MainThreadMarker, sheet: u64, key: Option<Key>, window: Retained<NSWindow>) -> Self {
        let view = NSImageView::new(mtm);
        view.setFrameSize(DETAIL_SIZE);
        view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        let note = widgets::label(mtm, "", 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        note.setAlignment(NSTextAlignment::Center);
        note.setFrame(CGRect::new(
            CGPoint::new(0.0, (DETAIL_SIZE.height - 18.0) / 2.0),
            CGSize::new(DETAIL_SIZE.width, 18.0),
        ));
        view.addSubview(&note);
        let mut detail = Self { sheet, key, window, view, note, has_image: false, finished: false, pending: None };
        detail.reset();
        return detail;
    }

    fn show_image(&mut self, image: &CGImage) {
        let image = NSImage::initWithCGImage_size(NSImage::alloc(), image, CGSize::ZERO);
        self.view.setImage(Some(&image));
        self.note.setHidden(true);
        self.has_image = true;
    }

    fn failed(&mut self) {
        self.finished = true;
        if !self.has_image {
            self.note.setStringValue(&widgets::ns("Preview unavailable"));
            self.note.setHidden(false);
        }
    }

    fn reset(&mut self) {
        self.pending = None;
        self.view.setImage(None);
        self.has_image = false;
        self.finished = self.key.is_none();
        let message = if self.finished { "Preview unavailable" } else { "Loading preview…" };
        self.note.setStringValue(&widgets::ns(message));
        self.note.setHidden(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_thumbnail_completion_cannot_replace_the_new_attempt() {
        assert!(!pending_matches(None, 1));
        assert!(!pending_matches(Some(2), 1));
        assert!(pending_matches(Some(2), 2));
    }

    #[test]
    fn only_known_public_folders_are_available_to_workshop_downloads() {
        assert!(public_destination(Some(&FolderLock { locked: false, hidden: false })));
        assert!(!public_destination(Some(&FolderLock { locked: true, hidden: false })));
        assert!(!public_destination(Some(&FolderLock { locked: true, hidden: true })));
        assert!(!public_destination(None));
    }

    #[test]
    fn pending_download_button_is_released_after_consent_decline_or_failure() {
        let mut asked = HashSet::from([42]);
        let consent = Response::err(proto::ErrorCode::ConsentRequired, "consent required");
        assert!(!clear_pending(&mut asked, "42", Some(&consent)));
        assert!(asked.contains(&42));
        assert!(clear_pending(&mut asked, "42", None));
        assert!(asked.is_empty());
        assert!(!clear_pending(&mut asked, "42", None));
        asked.insert(42);
        let failure = Response::err(proto::ErrorCode::Internal, "error");
        assert!(!clear_pending(
            &mut asked,
            "https://steamcommunity.com/sharedfiles/filedetails/?id=42",
            Some(&failure)
        ));
        assert!(clear_pending(&mut asked, "42", Some(&failure)));
        assert!(asked.is_empty());
        asked.insert(42);
        let queued = Response::ok(serde_json::json!({"id": "job-42", "state": "queued"}));
        assert!(clear_pending(&mut asked, "42", Some(&queued)));
        assert!(asked.is_empty());
    }

    #[test]
    fn category_indices_map_to_steam_tags_not_localized_labels() {
        assert_eq!(category_at(-1), "");
        assert_eq!(category_at(0), "");
        assert_eq!(category_at(1), "Abstract");
        assert_eq!(category_at(isize::MAX), "");
        assert_eq!(choice_index(&KINDS, Kind::Video), 2);
        assert_eq!(choice_index(&SORTS, Sort::Updated), 4);
    }

    #[test]
    fn same_query_retried_after_another_search_cannot_accept_older_response() {
        let query = Query { text: "rain".into(), page: 1, ..Query::default() };
        let request = Request::WorkshopSearch {
            text: query.text.clone(),
            kind: query.kind,
            category: query.category.clone(),
            sort: query.sort,
            mature: query.mature,
            page: query.page,
        };
        // A1 -> B -> A2: same fields, different attempt.
        assert!(!latest_search(Some(3), Some(1), &query, &request));
        assert!(latest_search(Some(3), Some(3), &query, &request));
        assert!(!latest_search(None, Some(3), &query, &request), "completed attempt cannot reapply");
        assert!(!latest_search(Some(3), None, &query, &request));
    }

    #[test]
    fn latest_search_includes_sort_category_and_page() {
        let q = Query { category: "Landscape".into(), sort: Sort::Updated, page: 2, ..Query::default() };
        let request = Request::WorkshopSearch {
            text: q.text.clone(),
            kind: q.kind,
            sort: q.sort,
            category: q.category.clone(),
            mature: q.mature,
            page: q.page,
        };
        assert!(requested(&q, &request));
        assert!(!requested(&Query { category: String::new(), ..q.clone() }, &request));
        assert!(!requested(&Query { page: 1, ..q.clone() }, &request));
        assert!(!requested(&Query { sort: Sort::Newest, ..q }, &request));
    }

    #[test]
    fn only_turning_the_page_keeps_what_is_shown() {
        let shown = Query { text: "rain".into(), page: 2, ..Query::default() };
        assert!(same_search(&shown, &Query { page: 3, ..shown.clone() }));
        assert!(!same_search(&shown, &Query { text: "snow".into(), page: 3, ..shown.clone() }));
        assert!(!same_search(&shown, &Query { mature: true, ..shown.clone() }));
    }

    #[test]
    fn preview_bounds_untrusted_text_without_breaking_unicode() {
        assert_eq!(clipped("  夜   夜\n😊 ", 5), "夜 夜 😊");
        assert_eq!(clipped("  夜   夜\n😊 ", 3), "夜 夜…");
        assert!(date(None).is_none());
        assert!(date(Some(u64::MAX)).is_none());
    }

    #[test]
    fn preview_uses_author_name_then_profile_id_and_handles_missing_fields() {
        let mut entry: Entry = serde_json::from_value(serde_json::json!({
            "id": 13, "title": "Sky", "kind": "video", "preview": null,
            "bytes": 0, "subscriptions": 0, "mature": false, "author_id": 76_561_190_123_456_789_u64,
        }))
        .expect("fixture");
        let preview = detail_text(&entry);
        assert!(preview.contains("76561190123456789"));
        assert!(!preview.contains("0.0 MB"));
        entry.author = Some("Sky maker".into());
        entry.description = Some("Blue   clouds".into());
        let preview = detail_text(&entry);
        assert!(preview.contains("Sky maker") && preview.contains("Blue clouds"));
        assert!(!preview.contains("76561190123456789"));
    }

    #[test]
    fn counts_are_short() {
        assert_eq!(count_text(158_872), "158K");
        assert_eq!(count_text(2_340_000), "2.3M");
        assert_eq!(count_text(912), "912");
    }
}
