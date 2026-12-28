use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSBox, NSButton, NSColor, NSImage, NSLineBreakMode, NSTextField, NSView};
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
struct SaveBanner {
    view: Retained<NSView>,
    message: Retained<NSTextField>,
    retry: Retained<NSButton>,
}

fn save_banner_visible(status: crate::app::PersistenceStatus) -> bool {
    status.library_dirty || status.settings_dirty || status.recovery_required
}

fn save_retry_enabled(status: crate::app::PersistenceStatus, busy: bool) -> bool {
    save_banner_visible(status) && !status.recovery_required && !busy
}

impl SaveBanner {
    fn new(mtm: MainThreadMarker, theme: &Theme, target: &AnyObject) -> Self {
        let icon = widgets::symbol_view(mtm, "exclamationmark.triangle.fill", 18.0, &NSColor::systemOrangeColor());
        let message = widgets::label(mtm, "", 12.0, &widgets::Weight::Semibold, &NSColor::labelColor());
        message.setMaximumNumberOfLines(3);
        message.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        let retry = widgets::compact(mtm, "Retry Saving", Some(objc2::sel!(retrySave:)), Some(target));
        let content = widgets::stack(mtm, &[&icon, &message, &retry], false, 8.0);
        content.setEdgeInsets(widgets::insets(11.0, 13.0, 11.0, 13.0));
        let view = widgets::surface(mtm, &content, 13.0, &theme.chrome, None);
        view.setHidden(true);
        Self { view, message, retry }
    }

    fn sync(&self, status: crate::app::PersistenceStatus, busy: bool) {
        let visible = save_banner_visible(status);
        self.view.setHidden(!visible);
        if visible {
            let message = status.error.unwrap_or("Changes could not be saved. Retry saving before closing LiveWall.");
            self.message.setStringValue(&widgets::ns(message));
            self.message.setToolTip(Some(&widgets::ns(message)));
            self.retry.setHidden(status.recovery_required);
            self.retry.setEnabled(save_retry_enabled(status, busy));
        } else {
            self.message.setStringValue(&widgets::raw(""));
            self.message.setToolTip(None);
        }
    }
}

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
    save: SaveBanner,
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
        let banner = SaveBanner::new(mtm, theme, target);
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
        // An unsaved-state warning is a real overlay, only while the persistence
        // service reports dirty/recovery. It never replaces a normal page.
        view.addSubview(&banner.view);
        banner.view.setTranslatesAutoresizingMaskIntoConstraints(false);
        banner.view.centerXAnchor().constraintEqualToAnchor(&safe.centerXAnchor()).setActive(true);
        banner.view.topAnchor().constraintEqualToAnchor_constant(&safe.topAnchor(), 12.0).setActive(true);
        banner
            .view
            .widthAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&safe.widthAnchor(), -24.0)
            .setActive(true);
        let banner_width = banner.view.widthAnchor().constraintEqualToConstant(520.0);
        banner_width.setPriority(700.0);
        banner_width.setActive(true);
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
            save: banner,
            page: Page::Library,
        };
        this.arrange();
        return this;
    }

    pub fn show(&mut self, page: Page) {
        if self.page == page {
            return;
        }
        match self.page {
            Page::Stage => self.stage.clear(),
            Page::Library => self.wall.release_artwork(),
            Page::Desks => self.desks.release_artwork(),
            Page::Workshop => {}
        }
        if page == Page::Stage {
            self.player.release_artwork();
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

    pub fn discard_recovery_projection(&mut self) {
        self.wall.discard_playlist_projection();
        self.desks.discard_projection();
        self.shelf.discard_projection();
        self.player.discard_projection();
        self.stage.clear();
        self.hide_for_recovery();
    }

    pub fn hide_for_recovery(&mut self) {
        self.page = Page::Library;
        self.wall.setHidden(true);
        self.desks.setHidden(true);
        self.workshop.setHidden(true);
        self.stage.view.setHidden(true);
        self.player.view.setHidden(true);
        self.shelf.view.setHidden(true);
    }

    pub fn resume_after_recovery(&self) {
        self.arrange();
    }

    pub fn sync_persistence(&self, status: crate::app::PersistenceStatus, busy: bool) {
        self.save.sync(status, busy);
    }

    pub fn paint(&self, theme: &Theme) {
        self.canvas.setFillColor(&theme.canvas);
        self.wall.paint(theme);
        self.player.paint(theme);
        self.shelf.paint(theme);
        self.stage.paint(theme);
        widgets::retint(&self.save.view, &theme.chrome, None);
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

#[cfg(test)]
mod persistence_banner_tests {
    use super::*;
    use crate::app::PersistenceStatus;
    #[test]
    fn dirty_recovery_and_busy_state_control_actual_retry() {
        let clean = PersistenceStatus::default();
        assert!(!save_banner_visible(clean));
        assert!(!save_retry_enabled(clean, false));
        let dirty = PersistenceStatus { library_dirty: true, ..clean };
        assert!(save_banner_visible(dirty));
        assert!(save_retry_enabled(dirty, false));
        assert!(!save_retry_enabled(dirty, true));
        let recovery = PersistenceStatus { recovery_required: true, ..dirty };
        assert!(save_banner_visible(recovery));
        assert!(!save_retry_enabled(recovery, false));
    }
}
