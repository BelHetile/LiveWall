use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearanceCustomization, NSButton, NSColor, NSEvent, NSImage, NSScrollView, NSTextField, NSView,
};
use objc2_av_foundation::{
    AVLayerVideoGravityResizeAspectFill, AVPlayerItem, AVPlayerLayer, AVPlayerLooper, AVQueuePlayer, AVURLAsset,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::NSArray;
use objc2_quartz_core::{CAAutoresizingMask, CAGradientLayer, CALayer, CATransaction, kCAGravityResizeAspectFill};

use crate::cf::file_url;
use crate::model::{ItemId, ItemKind};
use crate::tint::TintView;
use crate::ui::later;
use crate::ui::palette::Theme;
use crate::ui::view::{Item, Library};
use crate::ui::wall::{TILE_ASPECT, meta_line};
use crate::ui::widgets::{self, Weight};

const MARGIN: CGFloat = 14.0;
const STRIP: CGFloat = 116.0;
const THUMB: CGFloat = 132.0;
const GAP: CGFloat = 10.0;
const RADIUS: CGFloat = 20.0;
const TEXT: CGFloat = 28.0;

pub struct ThumbIvars {
    index: Cell<usize>,
    ident: ItemId,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ThumbIvars]
    struct ThumbView;

    impl ThumbView {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            let index = self.ivars().index.get();
            later(move |ui, mtm| ui.stage(mtm, index));
        }
    }
);

impl ThumbView {
    fn new(mtm: MainThreadMarker, index: usize, item: &Item) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ThumbIvars { index: Cell::new(index), ident: item.id });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        if let Some(layer) = this.layer() {
            layer.setCornerRadius(10.0);
            layer.setMasksToBounds(true);
            layer.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
            layer.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::quaternaryLabelColor())));
            layer.setBorderColor(Some(&widgets::cg(mtm, &NSColor::whiteColor())));
            if let Some(image) = &item.image {
                unsafe { layer.setContents(Some(image)) };
            }
        }
        this.setToolTip(Some(&widgets::raw(&item.title)));
        return this;
    }

    fn mark(&self, on: bool) {
        if let Some(layer) = self.layer() {
            layer.setBorderWidth(if on { 3.0 } else { 0.0 });
        }
    }
}

mod keys {
    pub const LEFT: u16 = 123;
    pub const RIGHT: u16 = 124;
    pub const RETURN: u16 = 36;
    pub const ENTER: u16 = 76;
    pub const ESCAPE: u16 = 53;
}

pub struct StageIvars {
    host: Retained<CALayer>,
    shade: Retained<CAGradientLayer>,
}

define_class!(
    // One wallpaper across the whole window, with the others in a strip below it.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StageIvars]
    pub struct StageView;

    impl StageView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(layout))]
        fn layout(&self) {
            let () = unsafe { msg_send![super(self), layout] };
            let bounds = self.bounds();
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.ivars().host.setFrame(bounds);
            let height = (bounds.size.height * 0.6).min(460.0);
            self.ivars().shade.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(bounds.size.width, height)));
            CATransaction::commit();
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            match event.keyCode() {
                keys::LEFT => later(|ui, mtm| ui.stage_step(mtm, -1)),
                keys::RIGHT => later(|ui, mtm| ui.stage_step(mtm, 1)),
                keys::RETURN | keys::ENTER => crate::ui::actions::apply_selection(),
                keys::ESCAPE => later(super::Ui::leave_stage),
                _ => {
                    let () = unsafe { msg_send![super(self), keyDown: event] };
                }
            }
        }
    }
);

pub struct Stage {
    pub view: Retained<StageView>,
    tint: Retained<TintView>,
    title: Retained<NSTextField>,
    meta: Retained<NSTextField>,
    apply: Retained<NSButton>,
    document: Retained<NSView>,
    thumbs: RefCell<Vec<Retained<ThumbView>>>,
    player: Option<(Retained<AVQueuePlayer>, Retained<AVPlayerLooper>)>,
    pub shown: Option<ItemId>,
}

fn over(mtm: MainThreadMarker, size: CGFloat, weight: &Weight) -> Retained<NSTextField> {
    return widgets::label(mtm, "", size, weight, &NSColor::whiteColor());
}

impl Stage {
    pub fn new(mtm: MainThreadMarker, theme: &Theme, target: &AnyObject) -> Self {
        let host = CALayer::new();
        host.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::blackColor())));
        host.setMasksToBounds(true);
        let shade = CAGradientLayer::new();
        shade.setStartPoint(CGPoint::new(0.5, 0.0));
        shade.setEndPoint(CGPoint::new(0.5, 1.0));
        let colors: Vec<_> = [0.72, 0.0]
            .iter()
            .map(|alpha| widgets::cg(mtm, &NSColor::blackColor().colorWithAlphaComponent(*alpha)))
            .collect();
        let objects: Vec<&AnyObject> =
            colors.iter().map(|color| unsafe { &*std::ptr::from_ref(&**color).cast::<AnyObject>() }).collect();
        unsafe { shade.setColors(Some(&NSArray::from_slice(&objects))) };
        let view = StageView::alloc(mtm).set_ivars(StageIvars { host, shade });
        let view: Retained<StageView> = unsafe { msg_send![super(view), init] };
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.addSublayer(&view.ivars().host);
        }
        let tint = TintView::attach(mtm, &view);
        tint.set_style(theme.wallpaper_tint);
        if let Some(layer) = view.layer() {
            layer.addSublayer(&view.ivars().shade);
        }

        let title = over(mtm, 36.0, &Weight::Semibold);
        let meta = over(mtm, 13.0, &Weight::Medium);
        let apply = widgets::button(mtm, "Set as Wallpaper", Some("photo.on.rectangle"), sel!(setWallpaper:), target);
        widgets::prominent(&apply, theme);
        let lock = widgets::button(mtm, "Lock Screen", Some("lock"), sel!(setLock:), target);
        let close = widgets::button(mtm, "Close", Some("xmark"), sel!(leaveStage:), target);
        let buttons = widgets::stack(mtm, &[&apply, &lock, &close], false, 10.0);
        let words = widgets::stack(mtm, &[&meta, &title, &buttons], true, 6.0);
        words.setAlignment(objc2_app_kit::NSLayoutAttribute::Leading);
        words.setCustomSpacing_afterView(14.0, &title);

        let scroll = NSScrollView::new(mtm);
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(false);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        let document = NSView::new(mtm);
        scroll.setDocumentView(Some(&document));
        let strip = widgets::surface(mtm, &scroll, RADIUS, &NSColor::colorWithWhite_alpha(0.12, 0.7), None);

        for part in [&*words as &NSView, &strip] {
            // Keep controls legible, but let the rendered wallpaper follow the desktop appearance.
            part.setAppearance(widgets::dark().as_deref());
            view.addSubview(part);
            part.setTranslatesAutoresizingMaskIntoConstraints(false);
        }
        strip.leadingAnchor().constraintEqualToAnchor_constant(&view.leadingAnchor(), MARGIN).setActive(true);
        strip.trailingAnchor().constraintEqualToAnchor_constant(&view.trailingAnchor(), -MARGIN).setActive(true);
        strip.bottomAnchor().constraintEqualToAnchor_constant(&view.bottomAnchor(), -MARGIN).setActive(true);
        strip.heightAnchor().constraintEqualToConstant(STRIP).setActive(true);
        words.leadingAnchor().constraintEqualToAnchor_constant(&view.leadingAnchor(), TEXT).setActive(true);
        words
            .trailingAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&view.trailingAnchor(), -TEXT)
            .setActive(true);
        words.bottomAnchor().constraintEqualToAnchor_constant(&strip.topAnchor(), -20.0).setActive(true);
        return Self {
            view,
            tint,
            title,
            meta,
            apply,
            document,
            thumbs: RefCell::new(Vec::new()),
            player: None,
            shown: None,
        };
    }

    pub fn paint(&self, theme: &Theme) {
        self.tint.set_style(theme.wallpaper_tint);
        widgets::prominent(&self.apply, theme);
    }

    pub fn show(&mut self, library: &Library, visible: &[usize], index: usize) {
        let Some(item) = library.items.get(index) else { return };
        if self.shown != Some(item.id) {
            self.shown = Some(item.id);
            widgets::fade(&self.view);
            self.play(item);
        }
        self.title.setStringValue(&widgets::raw(&item.title));
        self.meta.setStringValue(&widgets::raw(&meta_line(item)));
        self.apply.setEnabled(item.playable);
        self.line_up(library, visible, index);
    }

    pub fn clear(&mut self) {
        self.shown = None;
        self.set_layer(None);
        // A dismissed stage must not retain an entire strip of private images or old labels.
        self.title.setStringValue(&widgets::raw(""));
        self.meta.setStringValue(&widgets::raw(""));
        for thumb in self.thumbs.get_mut().drain(..) {
            thumb.removeFromSuperview();
        }
        self.document.setFrameSize(CGSize::ZERO);
    }

    // The window is covered or closed: nobody sees the video, so it rests.
    pub fn set_seen(&self, seen: bool) {
        if let Some((player, _)) = &self.player {
            unsafe {
                if seen {
                    player.play();
                } else {
                    player.pause();
                }
            }
        }
    }

    fn set_layer(&mut self, layer: Option<&CALayer>) {
        if let Some((player, _)) = self.player.take() {
            unsafe { player.pause() };
        }
        let host = &self.view.ivars().host;
        unsafe { host.setSublayers(None) };
        if let Some(layer) = layer {
            layer.setFrame(host.bounds());
            layer.setAutoresizingMask(CAAutoresizingMask::LayerWidthSizable | CAAutoresizingMask::LayerHeightSizable);
            host.addSublayer(layer);
        }
    }

    fn play(&mut self, item: &Item) {
        let mtm = self.view.mtm();
        if item.kind != ItemKind::Video {
            // Scenes and pages show their preview: only the desktop draws them.
            let whole = matches!(item.kind, ItemKind::Image | ItemKind::Gif)
                .then(|| NSImage::initWithContentsOfFile(NSImage::alloc(), &widgets::raw(&item.path.to_string_lossy())))
                .flatten();
            let layer = CALayer::new();
            layer.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
            if let Some(image) = whole.as_ref().or(item.image.as_ref()) {
                unsafe { layer.setContents(Some(image)) };
            }
            self.set_layer(Some(&layer));
            return;
        }
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&file_url(&item.path), None) };
        let player = unsafe { AVQueuePlayer::new(mtm) };
        let template = unsafe { AVPlayerItem::playerItemWithAsset(&asset, mtm) };
        let looper = unsafe { AVPlayerLooper::playerLooperWithPlayer_templateItem(&player, &template) };
        let layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(Some(&player)) };
        if let Some(gravity) = unsafe { AVLayerVideoGravityResizeAspectFill } {
            unsafe { layer.setVideoGravity(gravity) };
        }
        unsafe {
            player.setMuted(true);
            player.play();
        }
        self.set_layer(Some(&layer));
        self.player = Some((player, looper));
    }

    fn line_up(&self, library: &Library, visible: &[usize], index: usize) {
        let wanted: Vec<ItemId> = visible.iter().map(|index| library.items[*index].id).collect();
        let fits = self.thumbs.borrow().iter().map(|thumb| thumb.ivars().ident).eq(wanted.iter().copied());
        let height = THUMB * TILE_ASPECT;
        if !fits {
            for thumb in self.thumbs.borrow_mut().drain(..) {
                thumb.removeFromSuperview();
            }
            let mut left = 16.0;
            for index in visible {
                let thumb = ThumbView::new(self.view.mtm(), *index, &library.items[*index]);
                let origin = CGPoint::new(left, (STRIP - height) / 2.0);
                thumb.setFrame(CGRect::new(origin, CGSize::new(THUMB, height)));
                self.document.addSubview(&thumb);
                self.thumbs.borrow_mut().push(thumb);
                left += THUMB + GAP;
            }
            self.document.setFrameSize(CGSize::new(left + 16.0 - GAP, STRIP));
        }
        for (thumb, position) in self.thumbs.borrow().iter().zip(visible) {
            thumb.ivars().index.set(*position);
            thumb.mark(*position == index);
            if *position == index {
                let frame = thumb.frame();
                let margin = THUMB + GAP;
                self.document.scrollRectToVisible(CGRect::new(
                    CGPoint::new(frame.origin.x - margin, 0.0),
                    CGSize::new(frame.size.width + margin * 2.0, 1.0),
                ));
            }
        }
    }
}
