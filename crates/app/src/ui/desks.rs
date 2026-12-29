use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSDragOperation, NSDraggingInfo, NSEvent, NSImage, NSScrollView, NSStackView,
    NSStackViewGravity, NSTextAlignment, NSTextField, NSView,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::NSArray;
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResizeAspectFill};

use crate::i18n::{Arg, text, tr, trf};
use crate::ui::monitor_inventory::{Inventory, Panel};
use crate::ui::palette::Theme;
use crate::ui::player;
use crate::ui::state::{NATIVE_LOCK_UNAVAILABLE, Scope, ScopeTicket};
use crate::ui::view::{Library, Target};
use crate::ui::wall::{TILE_ASPECT, duration};
use crate::ui::widgets::{self, Weight};
use crate::ui::{drop, later};

const PADDING: CGFloat = 20.0;
const GAP: CGFloat = 20.0;
const MIN_CARD: CGFloat = 340.0;
const MAX_CARD: CGFloat = 620.0;
const CAPTION: CGFloat = 58.0;
const BUTTON: CGSize = CGSize::new(118.0, 26.0);
const SMALL: CGSize = CGSize::new(104.0, 92.0);
const SHELF_RADIUS: CGFloat = 24.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DeskIntent {
    Desktop(ScopeTicket),
    LockPreview,
}

impl DeskIntent {
    fn capture(target: Target, library: &Library) -> Option<Self> {
        match target {
            Target::Lock => Some(Self::LockPreview),
            Target::All => library.scope_ticket(Scope::All).map(Self::Desktop),
            Target::Desktop(index) => library.scope_ticket(Scope::Space(index)).map(Self::Desktop),
        }
    }

    fn visual_target(&self, library: &Library) -> Option<Target> {
        match self {
            Self::LockPreview => Some(Target::Lock),
            Self::Desktop(ticket) => match library.resolve_scope_ticket(ticket)? {
                Scope::All => Some(Target::All),
                Scope::Space(index) => Some(Target::Desktop(index)),
            },
        }
    }
}

pub struct DeskIvars {
    target: Target,
    intent: Option<DeskIntent>,
    large: bool,
    art: Retained<CALayer>,
    ring: Retained<CALayer>,
    name: Retained<NSTextField>,
    note: Retained<NSTextField>,
    time: Retained<NSTextField>,
    change: Retained<NSButton>,
    reset: Retained<NSButton>,
    shown: RefCell<Option<Retained<NSImage>>>,
}

define_class!(
    // A desktop or the lock screen: shows what is on it and takes wallpapers dropped on it.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DeskIvars]
    pub struct DeskView;

    impl DeskView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(layout))]
        fn layout(&self) {
            let () = unsafe { msg_send![super(self), layout] };
            self.arrange();
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            if self.ivars().large
                && let Some(intent) = self.ivars().intent.clone()
            {
                later(move |ui, mtm| {
                    if let Some(target) = intent.visual_target(&ui.library) {
                        ui.choose_desk(mtm, target);
                    }
                });
            }
        }

        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let welcome = self.ivars().intent.is_some() && drop::carried(info).is_some();
            self.light(welcome);
            if welcome { NSDragOperation::Copy } else { NSDragOperation::None }
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.light(false);
        }

        #[unsafe(method(draggingEnded:))]
        fn dragging_ended(&self, _info: &ProtocolObject<dyn NSDraggingInfo>) {
            self.light(false);
        }

        #[unsafe(method(prepareForDragOperation:))]
        fn prepare_drag(&self, _info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            true
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            if let (Some(item), Some(intent)) = (drop::carried(info), self.ivars().intent.clone()) {
                later(move |ui, _| ui.put(item, intent));
                true
            } else {
                false
            }
        }
    }
);

fn title(target: Target) -> String {
    return match target {
        Target::All => tr("Default Wallpaper"),
        Target::Desktop(space) => {
            trf("Saved Legacy Desktop %ld", &[Arg::Int(i64::try_from(space + 1).unwrap_or_default())])
        }
        Target::Lock => tr("Lock Preview"),
    };
}

fn local_preview_media(
    availability: crate::model::Availability,
    reference: bool,
    playable: bool,
) -> Option<&'static str> {
    use crate::model::Availability::{Unavailable, Unknown};
    if reference && availability == Unknown {
        return Some("Checking original…");
    }
    if availability == Unavailable || !playable {
        return Some("Wallpaper media is unavailable.");
    }
    None
}

fn note(library: &Library, target: Target) -> String {
    let own = if target == Target::Lock { library.lock_explicit } else { library.find(target).is_some() };
    if target == Target::Lock && own && library.lock.is_none() {
        return tr("Saved private Lock preview");
    }
    let item = library.shown(target).and_then(|index| library.items.get(index));
    if target == Target::Lock
        && own
        && let Some(item) = item
        && let Some(reason) = local_preview_media(item.availability, item.reference, item.playable)
    {
        return trf("%@ · %@", &[text(item.title.clone()), text(tr(reason))]);
    }
    let name = item.map(|item| item.title.clone());
    match library.effective_binding(target) {
        super::view::PlaylistBinding::Sealed => return tr("Private Playlist Locked"),
        super::view::PlaylistBinding::Visible(id) => {
            if let Some(list) = library.playlist(id) {
                let name = name.unwrap_or_else(|| tr("No wallpaper scheduled"));
                return trf("%@ · %@", &[text(list.name.clone()), text(name)]);
            }
        }
        super::view::PlaylistBinding::Unbound => {}
    }
    let Some(name) = name else { return tr("No wallpaper") };
    return match target {
        Target::Lock if !own && !library.primary_scope_available => tr("Local Lock preview follows the saved default"),
        Target::Lock if !own => tr("Local preview follows the desktop"),
        Target::Lock => match library.lock.as_ref() {
            Some(lock) if lock.image.is_none() => {
                trf("%@ · saved preview frame %@ (open Inspector)", &[text(name), text(duration(lock.time))])
            }
            Some(lock) if lock.time > 0.0 => {
                trf("%@ · local preview frame at %@", &[text(name), text(duration(lock.time))])
            }
            _ => trf("%@ · local preview only", &[text(name)]),
        },
        Target::Desktop(_) if !own => trf("%@ · inherited from default", &[text(name)]),
        _ => name,
    };
}

impl DeskView {
    fn new(
        mtm: MainThreadMarker,
        target: Target,
        library: &Library,
        large: bool,
        theme: &Theme,
        actions: &AnyObject,
    ) -> Retained<Self> {
        let radius = if large { 16.0 } else { 9.0 };
        let art = CALayer::new();
        art.setCornerRadius(radius);
        art.setMasksToBounds(true);
        art.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
        art.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::quaternaryLabelColor())));
        art.setBorderWidth(0.5);
        art.setBorderColor(Some(&widgets::cg(mtm, &theme.hairline)));
        let ring = CALayer::new();
        ring.setCornerRadius(radius + 4.0);
        ring.setBorderWidth(3.0);
        ring.setBorderColor(Some(&widgets::cg(mtm, &theme.accent)));
        ring.setOpacity(0.0);
        let size = if large { 14.0 } else { 11.0 };
        let name = widgets::raw_label(mtm, &title(target), size, &Weight::Semibold, &NSColor::labelColor());
        let note = widgets::raw_label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        let clock = if large { 44.0 } else { 15.0 };
        let time = widgets::raw_label(mtm, "", clock, &Weight::Semibold, &NSColor::whiteColor());
        time.setAlignment(NSTextAlignment::Center);
        if !large {
            name.setAlignment(NSTextAlignment::Center);
        }
        let button = |title: &str, action| {
            let button = widgets::compact(mtm, title, Some(action), Some(actions));
            button.setHidden(true);
            return button;
        };
        let this = Self::alloc(mtm).set_ivars(DeskIvars {
            target,
            intent: DeskIntent::capture(target, library),
            large,
            art,
            ring,
            name,
            note,
            time,
            change: button("Change…", sel!(deskChange:)),
            reset: button(
                if target == Target::Lock { "Follow Desktop Preview" } else { "As the Others" },
                sel!(deskReset:),
            ),
            shown: RefCell::new(None),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        let ivars = this.ivars();
        if let Some(layer) = this.layer() {
            layer.addSublayer(&ivars.art);
            layer.addSublayer(&ivars.ring);
        }
        for view in [&*ivars.name as &NSView, &ivars.note, &ivars.time, &ivars.change, &ivars.reset] {
            this.addSubview(view);
        }
        this.registerForDraggedTypes(&NSArray::from_retained_slice(&[drop::wallpaper()]));
        return this;
    }

    fn arrange(&self) {
        let ivars = self.ivars();
        let bounds = self.bounds().size;
        let inset = if ivars.large { 4.0 } else { 5.0 };
        let width = bounds.width - inset * 2.0;
        let art = CGRect::new(CGPoint::new(inset, inset), CGSize::new(width, width * TILE_ASPECT));
        let ring = CGRect::new(
            CGPoint::new(art.origin.x - 4.0, art.origin.y - 4.0),
            CGSize::new(art.size.width + 8.0, art.size.height + 8.0),
        );
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        ivars.art.setFrame(art);
        ivars.ring.setFrame(ring);
        CATransaction::commit();
        let below = art.origin.y + art.size.height;
        let place = |view: &NSView, x: CGFloat, y: CGFloat, width: CGFloat, height: CGFloat| {
            view.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(width, height)));
        };
        if !ivars.large {
            place(&ivars.name, 0.0, below + 5.0, bounds.width, 15.0);
            place(&ivars.time, inset, inset + 10.0, width, 20.0);
            return;
        }
        let buttons = [&ivars.change, &ivars.reset];
        let shown = buttons.iter().filter(|button| !button.isHidden()).count();
        #[allow(clippy::cast_precision_loss)]
        let taken = shown as CGFloat * (BUTTON.width + 8.0);
        let mut right = bounds.width - inset;
        for button in buttons.into_iter().filter(|button| !button.isHidden()) {
            right -= BUTTON.width;
            place(button, right, below + 15.0, BUTTON.width, BUTTON.height);
            right -= 8.0;
        }
        place(&ivars.name, inset + 2.0, below + 10.0, (width - taken).max(80.0), 19.0);
        place(&ivars.note, inset + 2.0, below + 30.0, (width - taken).max(80.0), 16.0);
        place(&ivars.time, inset, inset + 26.0, width, 54.0);
    }

    fn light(&self, on: bool) {
        CATransaction::begin();
        CATransaction::setAnimationDuration(0.15);
        self.ivars().ring.setOpacity(if on { 1.0 } else { 0.0 });
        CATransaction::commit();
    }

    fn release_artwork(&self) {
        let ivars = self.ivars();
        crate::engine::layer::without_actions(|| unsafe { ivars.art.setContents(None) });
        ivars.shown.borrow_mut().take();
    }

    fn sync(&self, library: &Library) {
        let ivars = self.ivars();
        let picture = library.picture(ivars.target);
        let known = ivars.shown.borrow().as_ref().map(Retained::as_ptr);
        if picture.map(std::ptr::from_ref) != known {
            unsafe {
                match picture {
                    Some(image) => ivars.art.setContents(Some(image)),
                    None => ivars.art.setContents(None),
                }
            }
            *ivars.shown.borrow_mut() = picture.map(Retained::from);
        }
        if ivars.target == Target::Lock {
            let now = jiff::Zoned::now();
            ivars.time.setStringValue(&widgets::raw(&now.strftime("%H:%M").to_string()));
        }
        let line = if ivars.intent.is_some() {
            note(library, ivars.target)
        } else {
            tr("Space identity unavailable; local preview only.")
        };
        let tip = if ivars.target == Target::Lock {
            format!("{}\n{}", line, tr(NATIVE_LOCK_UNAVAILABLE))
        } else {
            line.clone()
        };
        self.setToolTip(Some(&widgets::raw(&tip)));
        if ivars.large {
            ivars.note.setStringValue(&widgets::raw(&line));
            ivars.change.setHidden(false);
            ivars.change.setEnabled(ivars.intent.is_some());
            ivars.reset.setEnabled(ivars.intent.is_some());
            ivars.reset.setHidden(
                !(ivars.target == Target::Lock && library.lock_explicit)
                    && library.find(ivars.target).is_none()
                    && library.playlist_for(ivars.target) == super::view::PlaylistBinding::Unbound,
            );
        }
        self.setNeedsLayout(true);
    }

    fn paint(&self, theme: &Theme) {
        self.ivars().ring.setBorderColor(Some(&widgets::cg(self.mtm(), &theme.accent)));
    }
}

fn targets(library: &Library, all: bool) -> Vec<Target> {
    let first = all.then_some(Target::All);
    return first.into_iter().chain((0..library.desktops).map(Target::Desktop)).chain([Target::Lock]).collect();
}

pub struct GridIvars {
    scroll: Retained<NSScrollView>,
    document: Retained<widgets::Flipped>,
    cards: RefCell<Vec<Retained<DeskView>>>,
    inventory: Panel,
    width: Cell<CGFloat>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = GridIvars]
    pub struct DeskGrid;

    impl DeskGrid {
        #[unsafe(method(layout))]
        fn layout(&self) {
            let () = unsafe { msg_send![super(self), layout] };
            self.arrange(false);
        }
    }
);

// The page with everything that is on the screens now.
impl DeskGrid {
    pub fn discard_projection(&self) {
        for card in self.ivars().cards.borrow_mut().drain(..) {
            card.removeFromSuperview();
        }
        self.ivars().inventory.clear();
        self.ivars().document.setFrameSize(CGSize::ZERO);
    }

    pub fn release_artwork(&self) {
        for card in self.ivars().cards.borrow().iter() {
            card.release_artwork();
        }
    }

    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let scroll = NSScrollView::new(mtm);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(true);
        let document = widgets::Flipped::new(mtm);
        scroll.setDocumentView(Some(&document));
        let inventory = Panel::new(mtm);
        document.addSubview(&inventory.view);
        let ivars = GridIvars { scroll, document, cards: RefCell::new(Vec::new()), inventory, width: Cell::new(0.0) };
        let this = Self::alloc(mtm).set_ivars(ivars);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.addSubview(&this.ivars().scroll);
        widgets::pin(&this.ivars().scroll, &this, 0.0);
        return this;
    }

    pub(super) fn intent_for(&self, sender: &NSButton, reset: bool) -> Option<DeskIntent> {
        self.ivars().cards.borrow().iter().find_map(|card| {
            let ivars = card.ivars();
            let button = if reset { &ivars.reset } else { &ivars.change };
            if std::ptr::eq(sender, &raw const **button) { ivars.intent.clone() } else { None }
        })
    }

    pub fn sync_artwork(&self, library: &Library) {
        for card in self.ivars().cards.borrow().iter() {
            card.sync(library);
        }
    }

    pub fn sync(&self, library: &Library, inventory: &Inventory, theme: &Theme, actions: &AnyObject) {
        let ivars = self.ivars();
        let changed_inventory = ivars.inventory.sync(inventory, theme, actions);
        let wanted = targets(library, false);
        let fits = ivars.cards.borrow().len() == wanted.len()
            && ivars.cards.borrow().iter().zip(&wanted).all(|(card, target)| {
                card.ivars().target == *target && card.ivars().intent == DeskIntent::capture(*target, library)
            });
        if !fits {
            for card in ivars.cards.borrow_mut().drain(..) {
                card.removeFromSuperview();
            }
            let cards =
                wanted.into_iter().map(|target| DeskView::new(self.mtm(), target, library, true, theme, actions));
            *ivars.cards.borrow_mut() = cards.collect();
            for card in ivars.cards.borrow().iter() {
                ivars.document.addSubview(card);
            }
        }
        for card in ivars.cards.borrow().iter() {
            card.paint(theme);
            card.sync(library);
        }
        self.arrange(!fits || changed_inventory);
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
        // Match the existing minimum card/document width during transient
        // zero-width layout; the stack's inner label width is never negative.
        let panel_width = (room.width - PADDING * 2.0).max(MIN_CARD);
        let panel_height = ivars.inventory.height(panel_width);
        ivars
            .inventory
            .view
            .setFrame(CGRect::new(CGPoint::new(PADDING, PADDING), CGSize::new(panel_width, panel_height)));
        let card_top = PADDING + if panel_height > 0.0 { panel_height + GAP } else { 0.0 };
        let usable = (room.width - PADDING * 2.0).max(MIN_CARD);
        let columns = ((usable + GAP) / (MIN_CARD + GAP)).floor().clamp(1.0, 3.0);
        let width = ((usable - GAP * (columns - 1.0)) / columns).min(MAX_CARD);
        let height = width * TILE_ASPECT + CAPTION;
        let left = ((room.width - width * columns - GAP * (columns - 1.0)) / 2.0).max(PADDING);
        let columns = columns as usize;
        for (position, card) in cards.iter().enumerate() {
            let (column, row) = ((position % columns) as CGFloat, (position / columns) as CGFloat);
            let origin = CGPoint::new(left + column * (width + GAP), card_top + row * (height + GAP));
            card.setFrame(CGRect::new(origin, CGSize::new(width, height)));
        }
        let rows = cards.len().div_ceil(columns) as CGFloat;
        let total = card_top + rows * (height + GAP) + player::ROOM;
        ivars.document.setFrameSize(CGSize::new(room.width, total));
    }
}

// Appears instead of the player while a wallpaper is dragged.
pub struct Shelf {
    pub view: Retained<NSView>,
    row: Retained<NSStackView>,
    cards: RefCell<Vec<Retained<DeskView>>>,
}

impl Shelf {
    pub fn discard_projection(&self) {
        for card in self.cards.borrow_mut().drain(..) {
            self.row.removeArrangedSubview(&card);
            card.removeFromSuperview();
        }
        self.view.setHidden(true);
        self.view.setAlphaValue(0.0);
    }

    pub fn release_artwork(&self) {
        for card in self.cards.borrow().iter() {
            card.release_artwork();
        }
    }

    pub fn sync_artwork(&self, library: &Library) {
        if !self.view.isHidden() {
            for card in self.cards.borrow().iter() {
                card.sync(library);
            }
        }
    }

    pub fn new(mtm: MainThreadMarker, theme: &Theme) -> Self {
        let row = widgets::stack(mtm, &[], false, 6.0);
        row.setEdgeInsets(widgets::insets(8.0, 12.0, 6.0, 12.0));
        let view = widgets::surface(mtm, &row, SHELF_RADIUS, &theme.chrome, None);
        view.setHidden(true);
        view.setAlphaValue(0.0);
        return Self { view, row, cards: RefCell::new(Vec::new()) };
    }

    pub fn paint(&self, theme: &Theme) {
        widgets::retint(&self.view, &theme.chrome, None);
        for card in self.cards.borrow().iter() {
            card.paint(theme);
        }
    }

    pub fn show(&self, on: bool, library: &Library, theme: &Theme, actions: &AnyObject) {
        if on {
            let wanted = targets(library, true);
            let fits = self.cards.borrow().len() == wanted.len()
                && self.cards.borrow().iter().zip(&wanted).all(|(card, target)| {
                    card.ivars().target == *target && card.ivars().intent == DeskIntent::capture(*target, library)
                });
            if !fits {
                let mtm = self.row.mtm();
                let cards: Vec<Retained<DeskView>> = wanted
                    .into_iter()
                    .map(|target| DeskView::new(mtm, target, library, false, theme, actions))
                    .collect();
                for card in &cards {
                    card.widthAnchor().constraintEqualToConstant(SMALL.width).setActive(true);
                    card.heightAnchor().constraintEqualToConstant(SMALL.height).setActive(true);
                }
                let views: Vec<&NSView> = cards.iter().map(|card| &***card).collect();
                self.row.setViews_inGravity(&NSArray::from_slice(&views), NSStackViewGravity::Leading);
                *self.cards.borrow_mut() = cards;
            }
            for card in self.cards.borrow().iter() {
                card.sync(library);
            }
        }
        widgets::reveal(&self.view, on);
    }
}

#[cfg(test)]
mod local_preview_tests {
    use super::*;
    use crate::model::Availability::{Available, Unavailable, Unknown};

    #[test]
    fn local_preview_media_distinguishes_missing_source_from_unsampled_frame() {
        assert_eq!(local_preview_media(Unknown, true, false), Some("Checking original…"));
        assert_eq!(local_preview_media(Unavailable, true, false), Some("Wallpaper media is unavailable."));
        assert_eq!(local_preview_media(Unavailable, false, false), Some("Wallpaper media is unavailable."));
        assert_eq!(local_preview_media(Available, false, false), Some("Wallpaper media is unavailable."));
        assert_eq!(local_preview_media(Available, true, true), None);
        assert_eq!(local_preview_media(Unknown, false, true), None);
    }
}
