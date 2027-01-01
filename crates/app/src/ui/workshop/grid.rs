use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    sel,
};
use objc2_app_kit::{
    NSButton, NSCollectionView, NSCollectionViewDataSource, NSCollectionViewFlowLayout,
    NSCollectionViewItem, NSColor, NSControlSize, NSFont, NSFontAttributeName, NSFontWeightMedium,
    NSForegroundColorAttributeName, NSImage, NSIndexPathNSCollectionViewAdditions,
    NSLayoutAttribute, NSLayoutConstraintOrientation, NSLineBreakMode, NSMenu, NSProgressIndicator,
    NSProgressIndicatorStyle, NSScrollView, NSStackView, NSTextField, NSTrackingArea,
    NSTrackingAreaOptions, NSUserInterfaceLayoutOrientation, NSView, NSViewController,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSDictionary, NSEdgeInsets, NSIndexPath,
    NSObject, NSObjectProtocol, NSSet,
};

use crate::ui::thumb::Thumb;
use crate::ui::workshop::preview::{Images, cached};
use crate::ui::workshop::state::Phase;
use crate::ui::workshop::{card_clicked, card_menu, escape, target};
use crate::ui::{controls, layout, ns};

const PAD: CGFloat = 16.0;
const BADGE_PAD: CGFloat = 6.0;
const AHEAD: CGFloat = 1.5;
const FOOTER_NEAR: CGFloat = 24.0;
const STALE_ALPHA: CGFloat = 0.35;
const GAP: CGFloat = 16.0;
const LINE_GAP: CGFloat = 18.0;
const MIN_CARD: CGFloat = 188.0;
const TITLE_GAP: CGFloat = 8.0;
const RING: CGFloat = 3.0;
const BADGE_HEIGHT: f64 = 20.0;
const BADGE_RADIUS: f64 = 6.0;
const BADGE_INSET: CGFloat = 8.0;
const EMPTY_GAP: CGFloat = 10.0;
const EMPTY_PAD: CGFloat = 16.0;
const CARD: &str = "workshop-card";

#[derive(Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct CardModel {
    pub id: u64,
    pub title: String,
    pub meta: String,
    pub preview: String,
    pub badge: String,
    pub keep: bool,
    pub accent: bool,
    pub green: bool,
    pub clickable: bool,
    pub selected: bool,
}

impl PartialEq for CardModel {
    fn eq(&self, other: &Self) -> bool {
        return self.id == other.id
            && self.title == other.title
            && self.meta == other.meta
            && self.preview == other.preview
            && self.badge == other.badge
            && self.keep == other.keep
            && self.accent == other.accent
            && self.green == other.green
            && self.clickable == other.clickable
            && self.selected == other.selected;
    }
}

fn title_font() -> Retained<NSFont> {
    return NSFont::systemFontOfSize(13.0);
}

fn meta_font() -> Retained<NSFont> {
    return NSFont::systemFontOfSize(11.0);
}

fn text_height(mtm: MainThreadMarker) -> CGFloat {
    let probe = |font: &NSFont| {
        let label = controls::label(mtm, "Ag");
        label.setFont(Some(font));
        return label.fittingSize().height;
    };
    return (probe(&title_font()) + probe(&meta_font()) + 2.0).ceil();
}

fn tile_size(width: CGFloat, text: CGFloat) -> CGSize {
    let available = (width - 2.0 * PAD).max(MIN_CARD);
    let columns = ((available + GAP) / (MIN_CARD + GAP)).floor().max(1.0);
    let tile = ((available - GAP * (columns - 1.0)) / columns).floor();
    return CGSize::new(tile, tile + TITLE_GAP + text);
}

define_class!(
    #[unsafe(super(NSCollectionViewItem, NSViewController, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct CardItem;

    unsafe impl NSObjectProtocol for CardItem {}

    impl CardItem {
        #[unsafe(method(loadView))]
        fn load_view(&self) {
            self.build();
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &AnyObject) {
            self.set_hovered(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &AnyObject) {
            self.set_hovered(false);
        }
    }
);

impl CardItem {
    fn thumb(&self) -> Option<Retained<Thumb>> {
        return self
            .view()
            .subviews()
            .iter()
            .find_map(|view| view.downcast::<Thumb>().ok());
    }

    fn field(&self, tag: isize) -> Option<Retained<NSTextField>> {
        return self.view().subviews().iter().find_map(|view| {
            let field = view.downcast::<NSTextField>().ok()?;
            return (field.tag() == tag).then_some(field);
        });
    }

    fn badge(&self) -> Option<Retained<NSButton>> {
        return self
            .view()
            .subviews()
            .iter()
            .find_map(|view| view.downcast::<NSButton>().ok());
    }

    fn build(&self) {
        let mtm = self.mtm();
        let root = NSView::new(mtm);
        let thumb = Thumb::new(mtm, 11.0);
        let title = controls::label(mtm, "");
        title.setTag(1);
        title.setFont(Some(&title_font()));
        title.setTextColor(Some(&NSColor::labelColor()));
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        title.setMaximumNumberOfLines(1);
        title.setContentCompressionResistancePriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let meta = controls::label(mtm, "");
        meta.setTag(2);
        meta.setFont(Some(&meta_font()));
        meta.setTextColor(Some(&NSColor::secondaryLabelColor()));
        meta.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        meta.setMaximumNumberOfLines(1);
        meta.setContentCompressionResistancePriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let badge = crate::ui::workshop::button(
            &ns(""),
            Some(&target(mtm)),
            Some(sel!(cardDownload:)),
            mtm,
        );
        badge.setControlSize(NSControlSize::Small);
        badge.setFont(Some(&NSFont::systemFontOfSize(11.5)));
        badge.setBordered(false);
        badge.setWantsLayer(true);
        if let Some(layer) = badge.layer() {
            layer.setCornerRadius(BADGE_RADIUS);
        }
        badge
            .heightAnchor()
            .constraintEqualToConstant(BADGE_HEIGHT)
            .setActive(true);
        layout::fixed_width(&badge, 0.0);
        badge.setHidden(true);
        for view in [&*title as &NSView, &meta, &*thumb as &NSView, &badge] {
            view.setTranslatesAutoresizingMaskIntoConstraints(false);
            root.addSubview(view);
        }
        layout::pin_horizontal(&thumb, &root, 0.0);
        thumb
            .topAnchor()
            .constraintEqualToAnchor(&root.topAnchor())
            .setActive(true);
        layout::aspect_ratio(&thumb, 1.0);
        title
            .topAnchor()
            .constraintEqualToAnchor_constant(&thumb.bottomAnchor(), TITLE_GAP)
            .setActive(true);
        layout::pin_horizontal(&title, &root, 0.0);
        meta.topAnchor()
            .constraintEqualToAnchor(&title.bottomAnchor())
            .setActive(true);
        layout::pin_horizontal(&meta, &root, 0.0);
        badge
            .topAnchor()
            .constraintEqualToAnchor_constant(&thumb.topAnchor(), BADGE_INSET)
            .setActive(true);
        badge
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&thumb.trailingAnchor(), -BADGE_INSET)
            .setActive(true);
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                CGRect::ZERO,
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveInKeyWindow
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(self),
                None,
            )
        };
        root.addTrackingArea(&area);
        self.setView(&root);
    }

    fn set_hovered(&self, hovered: bool) {
        let badge = self.badge();
        let Some(badge) = badge else {
            return;
        };
        let key = badge.tag();
        let always = badge_always(key);
        badge.setHidden(!hovered && !always);
    }

    fn fill(&self, card: &CardModel, image: Option<&NSImage>) {
        if let Some(thumb) = self.thumb() {
            thumb.show(image);
            thumb.ring(RING, card.selected, false);
        }
        if let Some(title) = self.field(1) {
            title.setStringValue(&ns(&card.title));
            title.setToolTip(Some(&ns(&card.title)));
        }
        if let Some(meta) = self.field(2) {
            meta.setStringValue(&ns(&card.meta));
        }
        if let Some(badge) = self.badge() {
            badge.setTag(isize::try_from(card.id).unwrap_or(0));
            badge.setHidden(!card.keep);
            badge.setEnabled(card.green || card.clickable);
            let color = if card.green {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.45, 0.2, 1.0)
            } else if card.accent || card.clickable {
                NSColor::controlAccentColor()
            } else {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.65)
            };
            if let Some(layer) = badge.layer() {
                layer.setBackgroundColor(Some(&color.CGColor()));
            }
            let key: &NSAttributedStringKey = unsafe { NSForegroundColorAttributeName };
            let white = NSColor::whiteColor();
            let font_key: &NSAttributedStringKey = unsafe { NSFontAttributeName };
            let font = NSFont::systemFontOfSize_weight(11.0, unsafe { NSFontWeightMedium });
            let attributes = NSDictionary::from_slices(
                &[key, font_key],
                &[&*white as &AnyObject, &*font as &AnyObject],
            );
            let title = unsafe {
                NSAttributedString::initWithString_attributes(
                    NSAttributedString::alloc(),
                    &ns(&card.badge),
                    Some(&attributes),
                )
            };
            badge.setAttributedTitle(&title);
            let width = badge.constraints().iter().find(|constraint| {
                return constraint.firstAttribute() == NSLayoutAttribute::Width;
            });
            let size = badge.cell().map(|cell| cell.cellSize());
            if let (Some(width), Some(size)) = (width, size) {
                width.setConstant(size.width.ceil() + 2.0 * BADGE_PAD);
            }
        }
    }

    fn set_image(&self, image: &NSImage) {
        if let Some(thumb) = self.thumb() {
            thumb.reveal(image);
        }
    }
}

thread_local! {
    static ALWAYS: RefCell<std::collections::HashSet<u64>> = RefCell::new(std::collections::HashSet::new());
}

fn badge_always(id: isize) -> bool {
    return u64::try_from(id).is_ok_and(|id| ALWAYS.with(|set| set.borrow().contains(&id)));
}

define_class!(
    #[unsafe(super(NSCollectionView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<(CGFloat, CGFloat)>]
    struct GridCollection;

    unsafe impl NSObjectProtocol for GridCollection {}

    impl GridCollection {
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: CGSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.resize(size.width);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &objc2_app_kit::NSEvent) {
            card_clicked(self.index_at(event));
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for(&self, event: &objc2_app_kit::NSEvent) -> Option<Retained<NSMenu>> {
            self.index_at(event).and_then(card_menu)
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            escape();
        }
    }
);

impl GridCollection {
    fn index_at(&self, event: &objc2_app_kit::NSEvent) -> Option<usize> {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        return self
            .indexPathForItemAtPoint(point)
            .and_then(|path| usize::try_from(path.item()).ok());
    }

    fn resize(&self, width: CGFloat) {
        let (text, _) = self.ivars().get();
        if width <= 0.0 {
            return;
        }
        let tile = tile_size(width, text);
        if let Some(layout) = self
            .collectionViewLayout()
            .and_then(|layout| layout.downcast::<NSCollectionViewFlowLayout>().ok())
            && layout.itemSize() != tile
        {
            layout.setItemSize(tile);
        }
    }
}

struct SourceIvars {
    cards: RefCell<Vec<CardModel>>,
    images: Images,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SourceIvars]
    struct GridSource;

    unsafe impl NSObjectProtocol for GridSource {}

    unsafe impl NSCollectionViewDataSource for GridSource {
        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn count(&self, _view: &NSCollectionView, _section: isize) -> isize {
            return isize::try_from(self.ivars().cards.borrow().len()).unwrap_or(0);
        }

        #[unsafe(method_id(collectionView:itemForRepresentedObjectAtIndexPath:))]
        fn item(
            &self,
            view: &NSCollectionView,
            path: &NSIndexPath,
        ) -> Retained<NSCollectionViewItem> {
            let item = view.makeItemWithIdentifier_forIndexPath(&ns(CARD), path);
            let card = usize::try_from(path.item())
                .ok()
                .and_then(|index| self.ivars().cards.borrow().get(index).cloned());
            if let (Some(card), Ok(cell)) = (card, item.clone().downcast::<CardItem>()) {
                let image = cached(&self.ivars().images, &card.preview);
                cell.fill(&card, image.as_deref());
            }
            item
        }
    }
);

pub struct GridView {
    pub controller: Retained<NSViewController>,
    pub scroll: Retained<NSScrollView>,
    source: Retained<GridSource>,
    collection: Retained<GridCollection>,
    overlay: Retained<NSStackView>,
    spinner: Retained<NSProgressIndicator>,
    heading: Retained<NSTextField>,
    detail: Retained<NSTextField>,
    action: Retained<NSButton>,
    footer: Retained<NSStackView>,
    footer_spinner: Retained<NSProgressIndicator>,
    footer_label: Retained<NSTextField>,
    footer_button: Retained<NSButton>,
    stale: Cell<bool>,
    more: Cell<bool>,
}

fn spinner(mtm: MainThreadMarker) -> Retained<NSProgressIndicator> {
    let spinner = NSProgressIndicator::new(mtm);
    spinner.setStyle(NSProgressIndicatorStyle::Spinning);
    spinner.setControlSize(NSControlSize::Small);
    spinner.setIndeterminate(true);
    spinner.setDisplayedWhenStopped(false);
    spinner.setTranslatesAutoresizingMaskIntoConstraints(false);
    return spinner;
}

impl GridView {
    pub fn new(mtm: MainThreadMarker, images: Images) -> Self {
        let text = text_height(mtm);
        let layout = NSCollectionViewFlowLayout::new(mtm);
        layout.setMinimumInteritemSpacing(GAP);
        layout.setMinimumLineSpacing(LINE_GAP);
        layout.setSectionInset(NSEdgeInsets {
            top: PAD,
            left: PAD,
            bottom: PAD + 28.0,
            right: PAD,
        });
        layout.setItemSize(tile_size(900.0, text));
        let collection = GridCollection::alloc(mtm).set_ivars(Cell::new((text, MIN_CARD)));
        let collection: Retained<GridCollection> = unsafe { msg_send![super(collection), init] };
        let view: Retained<NSCollectionView> = Retained::into_super(collection.clone());
        view.setCollectionViewLayout(Some(&layout));
        view.setSelectable(false);
        view.setAllowsEmptySelection(true);
        let background = NSArray::from_retained_slice(&[NSColor::clearColor()]);
        view.setBackgroundColors(Some(&background));
        unsafe { view.registerClass_forItemWithIdentifier(Some(CardItem::class()), &ns(CARD)) };
        let source = GridSource::alloc(mtm).set_ivars(SourceIvars {
            cards: RefCell::new(Vec::new()),
            images,
        });
        let source: Retained<GridSource> = unsafe { msg_send![super(source), init] };
        view.setDataSource(Some(ProtocolObject::from_ref(&*source)));
        let scroll = NSScrollView::new(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setDocumentView(Some(&view));

        let root = NSView::new(mtm);
        scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.addSubview(&scroll);
        layout::pin(&scroll, &root, 0.0);

        let spinner_view = spinner(mtm);
        let heading = NSTextField::labelWithString(&ns(""), mtm);
        heading.setFont(Some(&NSFont::systemFontOfSize(15.0)));
        heading.setTextColor(Some(&NSColor::secondaryLabelColor()));
        heading.setAlignment(objc2_app_kit::NSTextAlignment::Center);
        let detail = NSTextField::labelWithString(&ns(""), mtm);
        detail.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        detail.setTextColor(Some(&NSColor::secondaryLabelColor()));
        detail.setAlignment(objc2_app_kit::NSTextAlignment::Center);
        detail.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        detail.setMaximumNumberOfLines(3);
        detail.setPreferredMaxLayoutWidth(380.0);
        let action =
            crate::ui::workshop::button(&ns(""), Some(&target(mtm)), Some(sel!(gridAction:)), mtm);
        let overlay = NSStackView::new(mtm);
        overlay.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        overlay.setAlignment(NSLayoutAttribute::CenterX);
        overlay.setSpacing(EMPTY_GAP);
        overlay.addArrangedSubview(&spinner_view);
        overlay.addArrangedSubview(&heading);
        overlay.addArrangedSubview(&detail);
        overlay.addArrangedSubview(&action);
        overlay.setEdgeInsets(NSEdgeInsets {
            top: EMPTY_PAD,
            left: EMPTY_PAD,
            bottom: EMPTY_PAD,
            right: EMPTY_PAD,
        });
        overlay.setHidden(true);
        overlay.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.addSubview(&overlay);
        layout::center(&overlay, &root);

        let footer_spinner = spinner(mtm);
        let footer_label = NSTextField::labelWithString(&ns(""), mtm);
        footer_label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        footer_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        let footer_button =
            crate::ui::workshop::button(&ns(""), Some(&target(mtm)), Some(sel!(moreRetry:)), mtm);
        footer_button.setControlSize(NSControlSize::Small);
        let footer = NSStackView::new(mtm);
        footer.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        footer.setAlignment(NSLayoutAttribute::CenterY);
        footer.setSpacing(8.0);
        footer.addArrangedSubview(&footer_spinner);
        footer.addArrangedSubview(&footer_label);
        footer.addArrangedSubview(&footer_button);
        footer.setHidden(true);
        footer.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.addSubview(&footer);
        footer
            .centerXAnchor()
            .constraintEqualToAnchor(&root.centerXAnchor())
            .setActive(true);
        footer
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&root.bottomAnchor(), -12.0)
            .setActive(true);

        let controller = NSViewController::new(mtm);
        controller.setView(&root);
        return Self {
            controller,
            scroll,
            source,
            collection,
            overlay,
            spinner: spinner_view,
            heading,
            detail,
            action,
            footer,
            footer_spinner,
            footer_label,
            footer_button,
            stale: Cell::new(false),
            more: Cell::new(false),
        };
    }

    pub fn id_at(&self, index: usize) -> Option<u64> {
        if self.stale.get() {
            return None;
        }
        return self
            .source
            .ivars()
            .cards
            .borrow()
            .get(index)
            .map(|card| card.id);
    }

    pub fn visible_indices(&self) -> Vec<usize> {
        self.collection.layoutSubtreeIfNeeded();
        return self
            .collection
            .visibleItems()
            .iter()
            .filter_map(|item| self.collection.indexPathForItem(&item))
            .filter_map(|path| usize::try_from(path.item()).ok())
            .collect();
    }

    pub fn preview_url_at(&self, index: usize) -> Option<String> {
        return self
            .source
            .ivars()
            .cards
            .borrow()
            .get(index)
            .map(|card| card.preview.clone());
    }

    pub fn fill_visible(&self) {
        for (index, cell) in self.visible_cells() {
            let image = self
                .preview_url_at(index)
                .and_then(|url| cached(&self.source.ivars().images, &url));
            if let Some(image) = image {
                cell.set_image(&image);
            }
        }
    }

    fn visible_cells(&self) -> Vec<(usize, Retained<CardItem>)> {
        return self
            .collection
            .visibleItems()
            .iter()
            .filter_map(|item| {
                let path = self.collection.indexPathForItem(&item)?;
                let index = usize::try_from(path.item()).ok()?;
                return Some((index, item.downcast::<CardItem>().ok()?));
            })
            .collect();
    }

    pub fn near_bottom(&self) -> bool {
        return !self.source.ivars().cards.borrow().is_empty()
            && self.below() <= self.scroll.contentView().bounds().size.height * AHEAD;
    }

    fn below(&self) -> CGFloat {
        let bounds = self.scroll.contentView().bounds();
        let content = self.collection.frame().size.height;
        return content - bounds.origin.y - bounds.size.height;
    }

    pub fn sync_hover(&self) {
        let hovered = self
            .collection
            .window()
            .filter(|window| window.isKeyWindow())
            .and_then(|window| {
                let point = self
                    .collection
                    .convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
                let shown = self.collection.visibleRect();
                let inside =
                    point.y >= shown.origin.y && point.y < shown.origin.y + shown.size.height;
                let path = self.collection.indexPathForItemAtPoint(point)?;
                return inside.then(|| usize::try_from(path.item()).ok())?;
            });
        for (index, cell) in self.visible_cells() {
            cell.set_hovered(hovered == Some(index));
        }
    }

    pub fn sync_footer(&self) {
        self.footer
            .setHidden(!self.more.get() || self.below() > FOOTER_NEAR);
    }

    fn apply(&self, cards: Vec<CardModel>) {
        let source = self.source.ivars();
        let old = source.cards.replace(cards);
        let (count, grown) = {
            let new = source.cards.borrow();
            let grown = !old.is_empty()
                && old.len() <= new.len()
                && old.iter().zip(new.iter()).all(|(a, b)| a.id == b.id);
            (new.len(), grown)
        };
        if grown {
            if count > old.len() {
                let paths: Vec<Retained<NSIndexPath>> = (old.len()..count)
                    .filter_map(|index| isize::try_from(index).ok())
                    .map(|index| NSIndexPath::indexPathForItem_inSection(index, 0))
                    .collect();
                self.collection
                    .insertItemsAtIndexPaths(&NSSet::from_retained_slice(&paths));
            }
            for (index, cell) in self.visible_cells() {
                let card = source.cards.borrow().get(index).cloned();
                if let Some(card) = card
                    && old.get(index).is_some_and(|before| *before != card)
                {
                    let image = cached(&source.images, &card.preview);
                    cell.fill(&card, image.as_deref());
                }
            }
        } else if !old.is_empty() || count > 0 {
            self.collection.reloadData();
            let clip = self.scroll.contentView();
            clip.scrollToPoint(CGPoint::ZERO);
            self.scroll.reflectScrolledClipView(&clip);
        }
    }

    pub fn reload(&self, cards: Vec<CardModel>, phase: &Phase, narrowed: bool) {
        let ids = cards
            .iter()
            .filter(|card| card.keep)
            .map(|card| card.id)
            .collect();
        ALWAYS.with(|set| *set.borrow_mut() = ids);
        let stale = *phase == Phase::Loading
            && cards.is_empty()
            && !self.source.ivars().cards.borrow().is_empty();
        self.stale.set(stale);
        self.collection
            .setAlphaValue(if stale { STALE_ALPHA } else { 1.0 });
        if !stale {
            self.apply(cards);
        }
        let empty = self.source.ivars().cards.borrow().is_empty();
        match phase {
            Phase::Loading => {
                self.overlay.setHidden(false);
                self.spinner.setHidden(false);
                unsafe { self.spinner.startAnimation(None) };
                self.heading
                    .setStringValue(&ns(&crate::i18n::tr("Loading wallpapers…")));
                self.detail.setStringValue(&ns(""));
                self.detail.setHidden(true);
                self.action.setHidden(true);
            }
            Phase::Failed(failure) => {
                self.overlay.setHidden(false);
                self.spinner.setHidden(true);
                unsafe { self.spinner.stopAnimation(None) };
                self.heading
                    .setStringValue(&ns(&crate::i18n::tr("Couldn’t load the Workshop")));
                self.detail.setStringValue(&ns(&failure.text()));
                self.detail.setHidden(false);
                self.action.setTitle(&ns(&crate::i18n::tr("Try Again")));
                self.action.setHidden(false);
            }
            Phase::Ready if empty => {
                self.overlay.setHidden(false);
                self.spinner.setHidden(true);
                unsafe { self.spinner.stopAnimation(None) };
                let text = if narrowed {
                    crate::i18n::tr("No wallpapers match these filters.")
                } else {
                    crate::i18n::tr("Nothing here yet.")
                };
                self.heading.setStringValue(&ns(&text));
                self.detail.setStringValue(&ns(""));
                self.detail.setHidden(true);
                self.action.setTitle(&ns(&crate::i18n::tr("Clear Filters")));
                self.action.setHidden(!narrowed);
            }
            _ => {
                self.overlay.setHidden(true);
                unsafe { self.spinner.stopAnimation(None) };
            }
        }
        self.more
            .set(matches!(phase, Phase::LoadingMore | Phase::MoreFailed(_)));
        match phase {
            Phase::LoadingMore => {
                self.footer_spinner.setHidden(false);
                unsafe { self.footer_spinner.startAnimation(None) };
                self.footer_label
                    .setStringValue(&ns(&crate::i18n::tr("Loading more…")));
                self.footer_button.setHidden(true);
            }
            Phase::MoreFailed(failure) => {
                self.footer_spinner.setHidden(true);
                unsafe { self.footer_spinner.stopAnimation(None) };
                self.footer_label.setStringValue(&ns(&failure.text()));
                self.footer_button
                    .setTitle(&ns(&crate::i18n::tr("Try Again")));
                self.footer_button.setHidden(false);
            }
            _ => unsafe { self.footer_spinner.stopAnimation(None) },
        }
        self.sync_footer();
        self.sync_hover();
    }
}
