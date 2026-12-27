use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSButton, NSCollectionView, NSCollectionViewDataSource,
    NSCollectionViewDelegate, NSCollectionViewFlowLayout, NSCollectionViewItem,
    NSCollectionViewScrollDirection, NSColor, NSDragOperation, NSDraggingImageComponent, NSEvent,
    NSFont, NSFontWeightRegular, NSImage, NSImageView, NSIndexPathNSCollectionViewAdditions,
    NSMenu, NSPasteboardWriting, NSResponder, NSScrollElasticity, NSScrollView, NSScrollerStyle,
    NSTextAlignment, NSTextField, NSView, NSViewController,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSEdgeInsets, NSIndexPath, NSObject, NSObjectProtocol, NSSet};

use super::INSET;
use crate::i18n::tr;
use crate::model::ItemId;
use crate::playlist::{EntryId, PlaylistId};
use crate::ui::controls::{
    self, KEY_COMMA, KEY_DELETE, KEY_ESCAPE, KEY_FORWARD_DELETE, KEY_PERIOD, KEY_SPACE,
};
use crate::ui::corner::Corner;
use crate::ui::thumb::Thumb;
use crate::ui::{context, frame, layout, motion, ns, toggle_play, update};

const CHIP: &str = "chip";
const SIZE: CGSize = CGSize::new(86.0, 54.0);
const HEIGHT: CGFloat = SIZE.height;
const RADIUS: CGFloat = 6.0;
const RING: CGFloat = 2.5;
const GAP: CGFloat = 8.0;
const CAPTION_GAP: CGFloat = 3.0;
const CAPTION: CGFloat = 13.0;
const CLOSE: CGFloat = 15.0;
const CLOSE_INSET: CGFloat = 3.0;
const MARK: CGSize = CGSize::new(20.0, 16.0);
const MARK_INSET: CGFloat = 4.0;
const MARKER: CGFloat = 3.0;
const EDGE: CGFloat = 40.0;
const NUDGE: CGFloat = 12.0;

#[derive(Clone, PartialEq)]
pub(super) struct Slot {
    pub(super) id: EntryId,
    pub(super) item: ItemId,
    pub(super) title: String,
    pub(super) image: Option<Retained<NSImage>>,
    pub(super) caption: Option<String>,
    pub(super) showing: bool,
}

define_class!(
    #[unsafe(super(NSCollectionViewItem, NSViewController, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Chip;

    unsafe impl NSObjectProtocol for Chip {}

    impl Chip {
        #[unsafe(method(loadView))]
        fn load_view(&self) {
            self.build();
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            let changed = self.isSelected() != selected;
            let _: () = unsafe { msg_send![super(self), setSelected: selected] };
            self.paint(changed);
        }

        #[unsafe(method(remove:))]
        fn remove(&self, _sender: Option<&AnyObject>) {
            let index = self
                .collectionView()
                .and_then(|view| view.indexPathForItem(self))
                .and_then(|path| usize::try_from(path.item()).ok());
            if let Some(index) = index {
                remove(index);
            }
        }

        #[unsafe(method_id(draggingImageComponents))]
        fn components(&self) -> Retained<NSArray<NSDraggingImageComponent>> {
            let base = unsafe { msg_send![super(self), draggingImageComponents] };
            match Thumb::within(&self.view()) {
                Some(thumb) => thumb.drag_image(base, RADIUS),
                None => base,
            }
        }
    }
);

impl Chip {
    fn build(&self) {
        let mtm = self.mtm();
        let root = Corner::new(mtm);
        let thumb = Thumb::new(mtm, RADIUS);
        let caption = NSTextField::labelWithString(&ns(""), mtm);
        caption.setFont(Some(&caption_font()));
        caption.setTextColor(Some(&NSColor::secondaryLabelColor()));
        caption.setAlignment(NSTextAlignment::Center);
        caption.setTranslatesAutoresizingMaskIntoConstraints(false);
        let mark = mark(mtm);
        for view in [&*thumb as &NSView, &caption, &mark] {
            root.addSubview(view);
        }
        layout::fixed_width(&thumb, SIZE.width);
        layout::pin_horizontal(&caption, &root, 0.0);
        for constraint in [
            thumb.heightAnchor().constraintEqualToConstant(SIZE.height),
            thumb.topAnchor().constraintEqualToAnchor(&root.topAnchor()),
            thumb
                .centerXAnchor()
                .constraintEqualToAnchor(&root.centerXAnchor()),
            caption
                .topAnchor()
                .constraintEqualToAnchor_constant(&thumb.bottomAnchor(), CAPTION_GAP),
            mark.leadingAnchor()
                .constraintEqualToAnchor_constant(&thumb.leadingAnchor(), MARK_INSET),
            mark.bottomAnchor()
                .constraintEqualToAnchor_constant(&thumb.bottomAnchor(), -MARK_INSET),
        ] {
            constraint.setActive(true);
        }
        let title = ns(&tr("Remove from Playlist"));
        let glyph = controls::glyph(
            "xmark.circle.fill",
            CLOSE,
            &[&NSColor::whiteColor(), &NSColor::systemRedColor()],
        )
        .unwrap_or_default();
        let close = unsafe {
            NSButton::buttonWithImage_target_action(&glyph, Some(self), Some(sel!(remove:)), mtm)
        };
        close.setBordered(false);
        close.setToolTip(Some(&title));
        close.setAccessibilityLabel(Some(&title));
        root.attach(&close, &thumb, CLOSE_INSET);
        self.setView(&root);
        self.setTextField(Some(&caption));
    }

    fn fill(&self, slot: &Slot) {
        let view = self.view();
        view.setToolTip(Some(&ns(&slot.title)));
        if let Some(thumb) = Thumb::within(&view) {
            thumb.show(slot.image.as_deref());
        }
        if let Some(caption) = self.textField() {
            caption.setStringValue(&ns(slot.caption.as_deref().unwrap_or_default()));
            caption.setAccessibilityLabel(Some(&ns(&slot.title)));
        }
        if let Some(mark) = view.subviews().iter().nth(2) {
            mark.setHidden(!slot.showing);
        }
        self.paint(false);
    }

    fn paint(&self, animated: bool) {
        if let Some(thumb) = Thumb::within(&self.view()) {
            thumb.ring(RING, self.isSelected(), animated);
        }
    }
}

fn caption_font() -> Retained<NSFont> {
    return NSFont::monospacedDigitSystemFontOfSize_weight(10.0, unsafe { NSFontWeightRegular });
}

fn mark(mtm: MainThreadMarker) -> Retained<NSView> {
    let back = NSView::new(mtm);
    back.setWantsLayer(true);
    if let Some(layer) = back.layer() {
        layer.setCornerRadius(MARK_INSET);
        layer.setBackgroundColor(Some(
            &NSColor::blackColor()
                .colorWithAlphaComponent(0.55)
                .CGColor(),
        ));
    }
    back.setTranslatesAutoresizingMaskIntoConstraints(false);
    let glyph =
        controls::glyph("desktopcomputer", 10.0, &[&NSColor::whiteColor()]).unwrap_or_default();
    let icon = NSImageView::imageViewWithImage(&glyph, mtm);
    icon.setTranslatesAutoresizingMaskIntoConstraints(false);
    back.addSubview(&icon);
    layout::center(&icon, &back);
    layout::fixed_width(&back, MARK.width);
    back.heightAnchor()
        .constraintEqualToConstant(MARK.height)
        .setActive(true);
    return back;
}

struct SourceIvars {
    slots: RefCell<Vec<Slot>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SourceIvars]
    struct Source;

    unsafe impl NSObjectProtocol for Source {}

    unsafe impl NSCollectionViewDataSource for Source {
        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn count(&self, _view: &NSCollectionView, _section: isize) -> isize {
            isize::try_from(self.ivars().slots.borrow().len()).unwrap_or(0)
        }

        #[unsafe(method_id(collectionView:itemForRepresentedObjectAtIndexPath:))]
        fn item(
            &self,
            view: &NSCollectionView,
            path: &NSIndexPath,
        ) -> Retained<NSCollectionViewItem> {
            let item = view.makeItemWithIdentifier_forIndexPath(&ns(CHIP), path);
            if let (Some(slot), Ok(chip)) = (self.slot(path), item.clone().downcast::<Chip>()) {
                chip.fill(&slot);
            }
            item
        }
    }

    unsafe impl NSCollectionViewDelegate for Source {
        #[unsafe(method(collectionView:didSelectItemsAtIndexPaths:))]
        fn did_select(&self, _view: &NSCollectionView, paths: &NSSet<NSIndexPath>) {
            if let Some(slot) = paths.anyObject().and_then(|path| self.slot(&path)) {
                update(|ui, _| ui.choose(Some(slot.item), true));
            }
        }

        #[unsafe(method(collectionView:canDragItemsAtIndexPaths:withEvent:))]
        fn can_drag(
            &self,
            _view: &NSCollectionView,
            _paths: &NSSet<NSIndexPath>,
            _event: &NSEvent,
        ) -> bool {
            true
        }

        #[unsafe(method_id(collectionView:pasteboardWriterForItemAtIndexPath:))]
        fn writer(
            &self,
            _view: &NSCollectionView,
            path: &NSIndexPath,
        ) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            self.slot(path).map(|slot| context::entry_writer(slot.id))
        }
    }
);

impl Source {
    fn slot(&self, path: &NSIndexPath) -> Option<Slot> {
        let index = usize::try_from(path.item()).ok()?;
        return self.ivars().slots.borrow().get(index).cloned();
    }
}

define_class!(
    #[unsafe(super(NSCollectionView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Chips;

    unsafe impl NSObjectProtocol for Chips {}

    impl Chips {
        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            self.menu_at(point)
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            match event.keyCode() {
                KEY_DELETE | KEY_FORWARD_DELETE => {
                    let chosen = self.selectionIndexPaths().anyObject();
                    if let Some(index) = chosen.and_then(|path| usize::try_from(path.item()).ok()) {
                        remove(index);
                    }
                }
                KEY_SPACE => toggle_play(),
                KEY_COMMA => frame(-1),
                KEY_PERIOD => frame(1),
                KEY_ESCAPE => crate::ui::select(None),
                _ => {
                    let _: () = unsafe { msg_send![super(self), keyDown: event] };
                }
            }
        }
    }
);

impl Chips {
    fn menu_at(&self, point: CGPoint) -> Option<Retained<NSMenu>> {
        let path = self.indexPathForItemAtPoint(point)?;
        let chip = self.itemAtIndexPath(&path)?;
        let menu = NSMenu::new(self.mtm());
        menu.addItem(&controls::menu_item(
            self.mtm(),
            &tr("Remove from Playlist"),
            Some(sel!(remove:)),
            Some(&chip),
        ));
        return Some(menu);
    }
}

fn remove(index: usize) {
    super::loaded(|_, list| {
        if let Some(entry) = list.entries.get(index) {
            super::remove(list.model.id, vec![entry.id]);
        }
    });
}

pub(super) struct Row {
    pub(super) scroll: Retained<NSScrollView>,
    chips: Retained<Chips>,
    source: Retained<Source>,
    marker: Retained<NSView>,
    playlist: Cell<Option<PlaylistId>>,
}

pub(super) fn height(slots: &[Slot]) -> CGFloat {
    return if slots.iter().any(|slot| slot.caption.is_some()) {
        HEIGHT + CAPTION_GAP + CAPTION
    } else {
        HEIGHT
    };
}

pub(super) fn picture(image: Retained<NSImage>) -> Retained<NSImage> {
    return controls::filled(image, SIZE, RADIUS);
}

fn path(index: usize) -> Retained<NSIndexPath> {
    return NSIndexPath::indexPathForItem_inSection(isize::try_from(index).unwrap_or(0), 0);
}

impl Row {
    pub(super) fn new(mtm: MainThreadMarker) -> Self {
        let layout = NSCollectionViewFlowLayout::new(mtm);
        layout.setScrollDirection(NSCollectionViewScrollDirection::Horizontal);
        layout.setMinimumLineSpacing(GAP);
        layout.setMinimumInteritemSpacing(GAP);
        layout.setItemSize(SIZE);
        layout.setSectionInset(NSEdgeInsets {
            top: 0.0,
            left: INSET,
            bottom: 0.0,
            right: INSET,
        });
        let source = Source::alloc(mtm).set_ivars(SourceIvars {
            slots: RefCell::new(Vec::new()),
        });
        let source: Retained<Source> = unsafe { msg_send![super(source), init] };
        let chips: Retained<Chips> = unsafe { msg_send![Chips::alloc(mtm), init] };
        chips.setCollectionViewLayout(Some(&layout));
        chips.setSelectable(true);
        chips.setAllowsEmptySelection(true);
        chips.setBackgroundColors(Some(&NSArray::from_retained_slice(
            &[NSColor::clearColor()],
        )));
        chips.setDraggingSourceOperationMask_forLocal(NSDragOperation::Move, true);
        chips.setDraggingSourceOperationMask_forLocal(NSDragOperation::None, false);
        unsafe {
            chips.registerClass_forItemWithIdentifier(Some(Chip::class()), &ns(CHIP));
            chips.setDataSource(Some(ProtocolObject::from_ref(&*source)));
            chips.setDelegate(Some(ProtocolObject::from_ref(&*source)));
        }
        let marker = NSView::new(mtm);
        marker.setWantsLayer(true);
        if let Some(layer) = marker.layer() {
            layer.setCornerRadius(MARKER / 2.0);
            layer.setBackgroundColor(Some(&NSColor::controlAccentColor().CGColor()));
            layer.setZPosition(1.0);
        }
        marker.setHidden(true);
        chips.addSubview(&marker);
        let scroll = NSScrollView::new(mtm);
        scroll.setHasHorizontalScroller(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setVerticalScrollElasticity(NSScrollElasticity::None);
        scroll.setDrawsBackground(false);
        scroll.setDocumentView(Some(&chips));
        scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
        return Self {
            scroll,
            chips,
            source,
            marker,
            playlist: Cell::new(None),
        };
    }

    fn frame(&self, index: usize) -> Option<CGRect> {
        return self
            .chips
            .collectionViewLayout()
            .and_then(|layout| layout.layoutAttributesForItemAtIndexPath(&path(index)))
            .map(|attributes| attributes.frame());
    }

    fn visible(&self) -> Vec<(EntryId, Retained<NSView>)> {
        let slots = self.source.ivars().slots.borrow();
        return self
            .chips
            .visibleItems()
            .iter()
            .filter_map(|item| {
                let path = self.chips.indexPathForItem(&item)?;
                let slot = slots.get(usize::try_from(path.item()).ok()?)?;
                return Some((slot.id, item.view()));
            })
            .collect();
    }

    pub(super) fn reload(
        &self,
        playlist: Option<PlaylistId>,
        slots: Vec<Slot>,
        selected: Option<ItemId>,
    ) {
        let same_list = self.playlist.replace(playlist) == playlist;
        let kept = {
            let old = self.source.ivars().slots.borrow();
            old.iter()
                .map(|slot| slot.id)
                .eq(slots.iter().map(|slot| slot.id))
        };
        let before: HashMap<EntryId, motion::Seen> = self
            .visible()
            .into_iter()
            .filter_map(|(id, view)| Some((id, motion::seen(&*view.layer()?))))
            .collect();
        self.resize(&slots);
        let old = self.source.ivars().slots.replace(slots);
        if kept {
            self.refill(&old);
            self.select(selected);
            return;
        }
        if !same_list {
            motion::crossfade(&self.scroll);
        }
        let chosen = self.chosen(&old);
        self.chips.reloadData();
        self.scroll.layoutSubtreeIfNeeded();
        if let Some(index) = chosen.and_then(|id| self.index(|slot| slot.id == id)) {
            self.choose(Some(index));
        }
        self.select(selected);
        if same_list && motion::live(&self.scroll) {
            self.slide(&before);
        }
        if same_list
            && let Some(added) = self.index(|slot| !old.iter().any(|other| other.id == slot.id))
            && !old.is_empty()
        {
            self.reveal(added);
        }
    }

    fn resize(&self, slots: &[Slot]) {
        let probe = NSTextField::labelWithString(&ns(""), self.chips.mtm());
        probe.setFont(Some(&caption_font()));
        let width = slots
            .iter()
            .filter_map(|slot| slot.caption.as_deref())
            .map(|caption| {
                probe.setStringValue(&ns(caption));
                return probe.fittingSize().width.ceil();
            })
            .fold(SIZE.width, CGFloat::max);
        let size = CGSize::new(width, height(slots));
        if let Some(layout) = self
            .chips
            .collectionViewLayout()
            .and_then(|layout| layout.downcast::<NSCollectionViewFlowLayout>().ok())
            && layout.itemSize() != size
        {
            layout.setItemSize(size);
        }
    }

    fn refill(&self, old: &[Slot]) {
        let slots = self.source.ivars().slots.borrow();
        for item in &self.chips.visibleItems() {
            let index = self
                .chips
                .indexPathForItem(&item)
                .and_then(|path| usize::try_from(path.item()).ok());
            if let Some(index) = index
                && let Some(slot) = slots.get(index)
                && old.get(index) != Some(slot)
                && let Ok(chip) = item.downcast::<Chip>()
            {
                chip.fill(slot);
            }
        }
    }

    fn slide(&self, before: &HashMap<EntryId, motion::Seen>) {
        for (id, view) in self.visible() {
            let Some(layer) = view.layer() else {
                continue;
            };
            motion::settle(&layer);
            match before.get(&id) {
                Some(seen) => motion::slide(&layer, seen.frame),
                None => motion::opacity(&layer, 0.0),
            }
        }
    }

    fn index(&self, found: impl Fn(&Slot) -> bool) -> Option<usize> {
        return self.source.ivars().slots.borrow().iter().position(found);
    }

    fn chosen(&self, slots: &[Slot]) -> Option<EntryId> {
        let path = self.chips.selectionIndexPaths().anyObject()?;
        return slots
            .get(usize::try_from(path.item()).ok()?)
            .map(|slot| slot.id);
    }

    fn choose(&self, index: Option<usize>) {
        let paths = index.map_or_else(NSSet::new, |index| {
            NSSet::from_retained_slice(&[path(index)])
        });
        self.chips.setSelectionIndexPaths(&paths);
    }

    pub(super) fn select(&self, item: Option<ItemId>) {
        let chosen = self.chosen(&self.source.ivars().slots.borrow());
        let held = item.is_some()
            && self
                .index(|slot| Some(slot.id) == chosen && Some(slot.item) == item)
                .is_some();
        if held {
            return;
        }
        let index = item.and_then(|item| self.index(|slot| slot.item == item));
        self.choose(index);
        if let Some(index) = index {
            self.reveal(index);
        }
    }

    fn reveal(&self, index: usize) {
        if let Some(mut frame) = self.frame(index) {
            frame.origin.x -= INSET;
            frame.size.width += 2.0 * INSET;
            self.chips.scrollRectToVisible(frame);
        }
    }

    pub(super) fn place(&self, location: CGPoint) -> usize {
        let point = self.chips.convertPoint_fromView(location, None);
        let count = self.source.ivars().slots.borrow().len();
        return (0..count)
            .find(|index| {
                self.frame(*index)
                    .is_some_and(|frame| point.x < frame.origin.x + frame.size.width / 2.0)
            })
            .unwrap_or(count);
    }

    pub(super) fn mark(&self, location: CGPoint) {
        self.follow(location);
        let index = self.place(location);
        let before = index.checked_sub(1).and_then(|index| self.frame(index));
        let x = match (before, self.frame(index)) {
            (Some(before), _) => before.origin.x + before.size.width + GAP / 2.0,
            (None, Some(after)) => after.origin.x - GAP / 2.0,
            (None, None) => {
                self.unmark();
                return;
            }
        };
        self.marker.setFrame(CGRect::new(
            CGPoint::new(x - MARKER / 2.0, 0.0),
            CGSize::new(MARKER, SIZE.height),
        ));
        self.marker.setHidden(false);
    }

    fn follow(&self, location: CGPoint) {
        let clip = self.scroll.contentView();
        let point = self.scroll.convertPoint_fromView(location, None);
        let width = self.scroll.bounds().size.width;
        let shift = if point.x < EDGE {
            -NUDGE
        } else if point.x > width - EDGE {
            NUDGE
        } else {
            return;
        };
        let mut bounds = clip.bounds();
        bounds.origin.x += shift;
        clip.scrollToPoint(clip.constrainBoundsRect(bounds).origin);
        self.scroll.reflectScrolledClipView(&clip);
    }

    pub(super) fn unmark(&self) {
        self.marker.setHidden(true);
    }
}
