use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSAlertStyle, NSButton, NSColor, NSControlSize, NSControlStateValueOn, NSEvent,
    NSImage, NSImageView, NSLayoutAttribute, NSLayoutConstraintOrientation, NSLineBreakMode, NSMenuItem, NSPopUpButton,
    NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView, NSSearchField, NSStackView, NSStackViewDistribution,
    NSTextAlignment, NSTextField, NSView, NSWorkspace,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSData, NSString, NSURL};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResizeAspectFill};
use proto::{Request, Response, ResponseBody};
use workshop::link;
use workshop::search::{Entry, Kind, Page, Query, Sort, small_preview};

use uuid::Uuid;

use crate::app;
use crate::i18n::{Arg, text, tr, trf};
use crate::steam::{JobReport, Phase};
use crate::ui::palette::Theme;
use crate::ui::player;
use crate::ui::view::{FolderLock, Library, Steam};
use crate::ui::wall::TILE_ASPECT;
use crate::ui::widgets::{self, Weight};
use crate::ui::{later, submit};

const PADDING: CGFloat = 18.0;
const GAP: CGFloat = 16.0;
const MIN_CARD: CGFloat = 220.0;
const CAPTION: CGFloat = 84.0;
const BUTTON: CGFloat = 104.0;
const RADIUS: CGFloat = 12.0;
const SEARCH_WIDTH: CGFloat = 180.0;
const MIN_BROWSER: CGFloat = 200.0;
const PREVIEW_REQUESTS: usize = 6;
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
    enlarged: Retained<NSImageView>,
    image_note: Retained<NSTextField>,
    enlarged_note: RefCell<Option<Retained<NSTextField>>>,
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
    if let Some(url) = NSURL::URLWithString(&widgets::raw(&link::page(id))) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

pub struct BrowserIvars {
    scroll: Retained<NSScrollView>,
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
        }
    }
);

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
    page: Page,
    images: HashMap<u64, (String, Retained<NSImage>)>,
    pending_images: HashSet<(u64, String)>,
    image_queue: VecDeque<(u64, String)>,
    asked: HashSet<u64>,
}

fn size_text(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let megabytes = bytes as f64 / 1_048_576.0;
    return if megabytes < 10.0 { format!("{megabytes:.1} MB") } else { format!("{megabytes:.0} MB") };
}

fn count_text(count: u64) -> String {
    return match count {
        1_000_000.. => format!("{}.{}M", count / 1_000_000, count / 100_000 % 10),
        10_000.. => format!("{}K", count / 1000),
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
        parts.push(size_text(entry.bytes));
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
    return Some(stamp.to_zoned(jiff::tz::TimeZone::system()).strftime("%-d.%m.%Y").to_string());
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
    card.clip.setBorderColor(Some(&widgets::cg(mtm, &theme.hairline)));
    card.clip.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::quaternaryLabelColor())));
    card.image.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
    card.bar.setBackgroundColor(Some(&widgets::cg(mtm, &theme.accent)));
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
        let enlarged = NSImageView::new(mtm);
        enlarged.setFrameSize(CGSize::new(380.0, 164.0));
        let message = if entry.preview.is_some() { "Loading preview…" } else { "Preview unavailable" };
        let image_note = widgets::label(mtm, message, 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        image_note.setAlignment(NSTextAlignment::Center);
        let name = widgets::raw_label(mtm, &entry.title, 13.0, &Weight::Medium, &NSColor::labelColor());
        let ivars = CardIvars {
            entry: entry.clone(),
            details,
            enlarged,
            image_note,
            enlarged_note: RefCell::new(None),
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

    fn show_image(&self, image: Option<&NSImage>) {
        let ivars = self.ivars();
        if let Some(image) = image {
            unsafe { ivars.image.setContents(Some(image)) };
        }
        ivars.enlarged.setImage(image);
        let patch_note = |label: &NSTextField| {
            if image.is_none() {
                label.setStringValue(&widgets::ns("Preview unavailable"));
            }
            label.setHidden(image.is_some());
        };
        patch_note(&ivars.image_note);
        if let Some(label) = ivars.enlarged_note.borrow().as_ref() {
            patch_note(label);
        }
    }

    fn preview(&self) {
        let Some(window) = self.window() else { return };
        if window.attachedSheet().is_some() {
            return;
        }
        let ivars = self.ivars();
        let entry = &ivars.entry;
        let alert = NSAlert::new(self.mtm());
        alert.setAlertStyle(NSAlertStyle::Informational);
        alert.setMessageText(&widgets::raw(&clipped(&entry.title, 100)));
        alert.setInformativeText(&widgets::raw(&detail_text(entry)));
        // A sheet opened before the thumbnail arrives must update too, including on failure.
        if ivars.enlarged_note.borrow().is_none() {
            let note = widgets::raw_label(
                self.mtm(),
                &ivars.image_note.stringValue().to_string(),
                12.0,
                &Weight::Regular,
                &NSColor::secondaryLabelColor(),
            );
            note.setAlignment(NSTextAlignment::Center);
            note.setFrame(CGRect::new(CGPoint::new(0.0, 73.0), CGSize::new(380.0, 18.0)));
            note.setHidden(ivars.image_note.isHidden());
            ivars.enlarged.addSubview(&note);
            *ivars.enlarged_note.borrow_mut() = Some(note);
        }
        alert.setAccessoryView(Some(&ivars.enlarged));
        alert.addButtonWithTitle(&widgets::ns("Close"));
        let manage = alert.addButtonWithTitle(&widgets::ns("Subscribe / Unsubscribe on Steam…"));
        manage.setToolTip(Some(&widgets::ns("Opens this item in Steam Workshop. Downloads in LiveWall are separate.")));
        let id = entry.id;
        let done = RcBlock::new(move |response| {
            if response == NSAlertSecondButtonReturn {
                open_page(id);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&done));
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
        let scroll = NSScrollView::new(mtm);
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
            card.removeFromSuperview();
        }
        for card in &cards {
            ivars.document.addSubview(card);
        }
        *ivars.cards.borrow_mut() = cards;
        self.arrange(true);
        ivars.document.scrollPoint(CGPoint::ZERO);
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
                Some(sel!(workshopSearch:)),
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
            page: Page::default(),
            images: HashMap::new(),
            pending_images: HashSet::new(),
            image_queue: VecDeque::new(),
            asked: HashSet::new(),
        };
    }

    pub fn open(&mut self) {
        if !std::mem::replace(&mut self.opened, true) || self.page.entries.is_empty() {
            self.find();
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
        let chosen = usize::try_from(self.folder.indexOfSelectedItem()).ok().and_then(|index| index.checked_sub(1));
        let chosen = chosen.and_then(|index| self.folders.get(index)).map(|(id, _, _)| *id);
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
            mature: self.mature.state() == NSControlStateValueOn,
            page: 1,
        };
        self.request();
    }

    pub fn turn(&mut self, step: isize) {
        let page = self.page.page.saturating_add_signed(i32::try_from(step).unwrap_or(0)).max(1);
        if page <= self.page.pages {
            self.query.page = page;
            self.request();
        }
    }

    fn request(&self) {
        unsafe { self.spinner.startAnimation(None) };
        self.turns.iter().for_each(|button| button.setEnabled(false));
        let Query { text, kind, category, sort, mature, page } = self.query.clone();
        submit(move |app| {
            app.submit(Request::WorkshopSearch { text, kind, category, sort, mature, page });
            return None;
        });
    }

    pub fn answer(
        &mut self,
        mtm: MainThreadMarker,
        request: &Request,
        response: &Response,
        steam: &Steam,
        theme: &Theme,
        target: &AnyObject,
    ) {
        if !requested(&self.query, request) {
            return;
        }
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
            Err(error) => trf("Couldn’t load the Workshop: %@", &[text(tr(error))]),
        };
        self.note.setStringValue(&widgets::raw(&message));
        self.page = answer.unwrap_or_default();
        let cards: Vec<_> = self.page.entries.iter().map(|entry| CardView::new(mtm, entry, theme, target)).collect();
        self.images.retain(|id, (url, _)| {
            self.page.entries.iter().any(|entry| entry.id == *id && entry.preview.as_ref() == Some(url))
        });
        self.image_queue.clear();
        for (entry, card) in self.page.entries.iter().zip(&cards) {
            if let Some((_, image)) = self.images.get(&entry.id) {
                card.show_image(Some(image));
            } else if let Some(url) = &entry.preview {
                self.image_queue.push_back((entry.id, url.clone()));
            }
        }
        self.browser.fill(cards);
        self.pump_images();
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

    fn pump_images(&mut self) {
        while self.pending_images.len() < PREVIEW_REQUESTS {
            let Some((id, url)) = self.image_queue.pop_front() else { break };
            if !self.images.contains_key(&id) && self.pending_images.insert((id, url.clone())) {
                fetch(id, url);
            }
        }
    }

    fn picture(&mut self, id: u64, url: String, bytes: Option<&[u8]>) {
        self.pending_images.remove(&(id, url.clone()));
        // Don't decode removed results, or show an old thumbnail after a creator replaced it.
        let position =
            self.page.entries.iter().position(|entry| entry.id == id && entry.preview.as_ref() == Some(&url));
        if let Some(card) = position.and_then(|index| self.browser.ivars().cards.borrow().get(index).cloned()) {
            let image = bytes.and_then(|bytes| NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes)));
            card.show_image(image.as_deref());
            if let Some(image) = image {
                self.images.insert(id, (url, image));
            }
        }
        self.pump_images();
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
            let folder = usize::try_from(self.folder.indexOfSelectedItem()).ok().and_then(|index| index.checked_sub(1));
            let folder = folder.and_then(|index| self.folders.get(index)).map(|(folder, _, _)| folder.to_string());
            // Destination belongs to this request/job, never the next item with the same Workshop ID.
            Request::WorkshopDownload { item: id.to_string(), consent: false, folder }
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

fn fetch(id: u64, url: String) {
    submit(move |app| {
        app.fetch(small_preview(&url), move |bytes| {
            later(move |ui, _| {
                if let Some(workshop) = &mut ui.workshop {
                    workshop.picture(id, url, bytes.as_deref());
                }
            });
        });
        return None;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn sizes_and_counts_are_short() {
        assert_eq!(size_text(14_892_923), "14 MB");
        assert_eq!(size_text(1_600_000), "1.5 MB");
        assert_eq!(count_text(158_872), "158K");
        assert_eq!(count_text(2_340_000), "2.3M");
        assert_eq!(count_text(912), "912");
    }
}
