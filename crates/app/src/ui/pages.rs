use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSBox, NSImage, NSView};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGInterpolationQuality,
};
use objc2_quartz_core::{CATransaction, kCAGravityResize};

use crate::ui::desks::{DeskGrid, Shelf};
use crate::ui::palette::{Theme, is_dark};
use crate::ui::player::{self, Player};
use crate::ui::stage::Stage;
use crate::ui::state::Page;
use crate::ui::view::{Library, Target};
use crate::ui::wall::WallView;
use crate::ui::widgets;

// So small that stretching it over the window leaves nothing but its colours.
const WASH: (usize, usize) = (12, 8);
const WASH_LIGHT: f32 = 0.20;
const WASH_DARK: f32 = 0.34;

// The middle of the window: one page at a time, the player floating above all of them.
pub struct Pages {
    pub view: Retained<NSView>,
    canvas: Retained<NSBox>,
    wash: Retained<widgets::Passive>,
    tinted: RefCell<Option<Retained<NSImage>>>,
    pub wall: Retained<WallView>,
    pub desks: Retained<DeskGrid>,
    pub workshop: Retained<NSView>,
    pub stage: Stage,
    pub player: Player,
    pub shelf: Shelf,
    pub page: Page,
}

impl Pages {
    pub fn new(mtm: MainThreadMarker, theme: &Theme, target: &AnyObject) -> Self {
        let view = NSView::new(mtm);
        let canvas = widgets::card(mtm, &theme.canvas, 0.0);
        let wash = widgets::Passive::new(mtm);
        wash.setWantsLayer(true);
        if let Some(layer) = wash.layer() {
            layer.setContentsGravity(unsafe { kCAGravityResize });
        }
        let wall = WallView::new(mtm, theme, target);
        let desks = DeskGrid::new(mtm);
        let workshop = NSView::new(mtm);
        let player = Player::new(mtm, theme, target);
        let shelf = Shelf::new(mtm, theme);
        for back in [&*canvas as &NSView, &wash] {
            view.addSubview(back);
            widgets::pin(back, &view, 0.0);
        }
        // The panels on both sides float above the canvas, so pages keep clear of them but reach under the toolbar.
        let safe = view.safeAreaLayoutGuide();
        for page in [&*wall as &NSView, &desks, &workshop] {
            view.addSubview(page);
            page.setTranslatesAutoresizingMaskIntoConstraints(false);
            page.leadingAnchor().constraintEqualToAnchor(&safe.leadingAnchor()).setActive(true);
            page.trailingAnchor().constraintEqualToAnchor(&safe.trailingAnchor()).setActive(true);
            page.topAnchor().constraintEqualToAnchor(&view.topAnchor()).setActive(true);
            page.bottomAnchor().constraintEqualToAnchor(&view.bottomAnchor()).setActive(true);
        }
        let stage = Stage::new(mtm, theme, target, &view);
        for float in [&*player.view as &NSView, &shelf.view] {
            view.addSubview(float);
            float.setTranslatesAutoresizingMaskIntoConstraints(false);
            float.centerXAnchor().constraintEqualToAnchor(&safe.centerXAnchor()).setActive(true);
            float
                .bottomAnchor()
                .constraintEqualToAnchor_constant(&view.bottomAnchor(), -player::MARGIN)
                .setActive(true);
            let room = float.widthAnchor().constraintLessThanOrEqualToAnchor_constant(&safe.widthAnchor(), -24.0);
            room.setActive(true);
        }
        let wide = player.view.widthAnchor().constraintEqualToConstant(player::MAX_WIDTH);
        wide.setPriority(700.0);
        wide.setActive(true);
        let this = Self {
            view,
            canvas,
            wash,
            tinted: RefCell::new(None),
            wall,
            desks,
            workshop,
            stage,
            player,
            shelf,
            page: Page::Library,
        };
        this.arrange();
        return this;
    }

    pub fn show(&mut self, page: Page) {
        if self.page == page {
            return;
        }
        if self.page == Page::Stage {
            self.stage.clear();
        }
        self.page = page;
        widgets::fade(&self.view);
        self.arrange();
    }

    fn arrange(&self) {
        self.wall.setHidden(self.page != Page::Library);
        self.desks.setHidden(self.page != Page::Desks);
        self.workshop.setHidden(self.page != Page::Workshop);
        self.stage.view.setHidden(self.page != Page::Stage);
        self.player.view.setHidden(self.page == Page::Stage);
    }

    pub fn release_artwork(&mut self) {
        self.wall.release_artwork();
        self.desks.release_artwork();
        self.player.release_artwork();
        self.shelf.release_artwork();
        self.stage.clear();
        if let Some(layer) = self.wash.layer() {
            crate::engine::layer::without_actions(|| unsafe { layer.setContents(None) });
        }
        self.tinted.borrow_mut().take();
    }

    pub fn paint(&self, theme: &Theme) {
        self.canvas.setFillColor(&theme.canvas);
        self.wall.paint(theme);
        self.player.paint(theme);
        self.shelf.paint(theme);
        self.stage.paint(theme);
    }

    // The window takes a hint of colour from the wallpaper on the desktop in view.
    pub fn tint(&self, library: &Library, on: bool) {
        let mtm = self.view.mtm();
        let image = library.picture(Target::Desktop(library.current)).filter(|_| on);
        let dark = is_dark(&objc2_app_kit::NSApplication::sharedApplication(mtm).effectiveAppearance());
        let Some(layer) = self.wash.layer() else { return };
        layer.setOpacity(if dark { WASH_DARK } else { WASH_LIGHT });
        let known = self.tinted.borrow().as_ref().map(Retained::as_ptr);
        if image.map(std::ptr::from_ref) == known {
            return;
        }
        let colours = image.and_then(shrink);
        CATransaction::begin();
        CATransaction::setAnimationDuration(0.6);
        unsafe {
            match &colours {
                Some(colours) => layer.setContents(Some((**colours).as_ref())),
                None => layer.setContents(None),
            }
        }
        CATransaction::commit();
        *self.tinted.borrow_mut() = image.map(Retained::from);
    }
}

#[allow(clippy::cast_precision_loss)]
fn shrink(image: &NSImage) -> Option<objc2_core_foundation::CFRetained<CGImage>> {
    let mut whole = CGRect::new(CGPoint::ZERO, image.size());
    let source = unsafe { image.CGImageForProposedRect_context_hints(&raw mut whole, None, None) }?;
    let space = CGColorSpace::new_device_rgb()?;
    let info = CGImageAlphaInfo::PremultipliedLast.0;
    let (width, height) = WASH;
    let context = unsafe { CGBitmapContextCreate(std::ptr::null_mut(), width, height, 8, 0, Some(&space), info) }?;
    CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
    let room = CGRect::new(CGPoint::ZERO, CGSize::new(width as CGFloat, height as CGFloat));
    CGContext::draw_image(Some(&context), room, Some(&source));
    return CGBitmapContextCreateImage(Some(&context));
}
