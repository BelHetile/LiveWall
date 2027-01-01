use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearanceCustomization, NSButton, NSClipView, NSColor, NSEvent, NSImage, NSScrollView, NSTextField, NSView,
};
use objc2_av_foundation::{AVLayerVideoGravityResize, AVPlayerItem, AVPlayerLayer, AVPlayerLooper, AVQueuePlayer};
use objc2_core_foundation::{CFDictionary, CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::NSArray;
use objc2_image_io::CGImageSource;
use objc2_quartz_core::{CAGradientLayer, CALayer, CATransaction, kCAGravityResize, kCAGravityResizeAspectFill};

use crate::engine::video::preview_asset;
use crate::model::{ItemId, ItemKind};
use crate::tint::TintView;
use crate::ui::later;
use crate::ui::palette::Theme;
use crate::ui::preview_geometry::{Crop, local_playback_allowed, screen_size, source_matches};
use crate::ui::view::{Item, Library};
use crate::ui::wall::{TILE_ASPECT, meta_line};
use crate::ui::widgets::{self, Weight};

const MARGIN: CGFloat = 14.0;
const STRIP: CGFloat = 116.0;
const THUMB: CGFloat = 132.0;
const GAP: CGFloat = 10.0;
const RADIUS: CGFloat = 20.0;
const TEXT: CGFloat = 28.0;

fn same_image(a: Option<&Retained<NSImage>>, b: Option<&Retained<NSImage>>) -> bool {
    a.map(Retained::as_ptr) == b.map(Retained::as_ptr)
}

// A stable item ID is not a content revision. Rotation, optimization and late thumbnails
// can change the media behind an already-open stage.
struct PreviewRevision {
    id: ItemId,
    kind: ItemKind,
    path: PathBuf,
    source: Option<crate::model::SourceFingerprint>,
    managed: Option<super::preview_geometry::SourceStamp>,
    playable: bool,
    thumbnail: Option<Retained<NSImage>>,
}

impl PreviewRevision {
    fn capture(item: &Item) -> Self {
        return Self {
            id: item.id,
            kind: item.kind,
            path: item.path.clone(),
            source: item.source_fingerprint,
            managed: (!item.reference).then(|| super::preview_geometry::managed_stamp(&item.path)).flatten(),
            playable: item.playable,
            thumbnail: if item.kind == ItemKind::Video { None } else { item.image.clone() },
        };
    }

    fn matches(&self, item: &Item) -> bool {
        return self.id == item.id
            && self.kind == item.kind
            && self.path == item.path
            && self.source == item.source_fingerprint
            && self.managed == (!item.reference).then(|| super::preview_geometry::managed_stamp(&item.path)).flatten()
            && self.playable == item.playable
            && (item.kind == ItemKind::Video || same_image(self.thumbnail.as_ref(), item.image.as_ref()));
    }
}

pub struct ThumbIvars {
    ident: ItemId,
    image: RefCell<Option<Retained<NSImage>>>,
    title: RefCell<String>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ThumbIvars]
    struct ThumbView;

    impl ThumbView {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            let id = self.ivars().ident;
            later(move |ui, mtm| {
                // The library may have changed before this queued click is handled.
                if let Some(index) = ui.library.position(id) {
                    ui.stage(mtm, index);
                }
            });
        }
    }
);

impl ThumbView {
    fn new(mtm: MainThreadMarker, item: &Item) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ThumbIvars {
            ident: item.id,
            image: RefCell::new(None),
            title: RefCell::new(String::new()),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        if let Some(layer) = this.layer() {
            layer.setCornerRadius(10.0);
            layer.setMasksToBounds(true);
            layer.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
            layer.setBackgroundColor(Some(&widgets::cg(mtm, &NSColor::quaternaryLabelColor())));
            layer.setBorderColor(Some(&widgets::cg(mtm, &NSColor::whiteColor())));
        }
        this.content(item);
        return this;
    }

    fn content(&self, item: &Item) {
        let ivars = self.ivars();
        let mut known = ivars.image.borrow_mut();
        if !same_image(known.as_ref(), item.image.as_ref()) {
            if let Some(layer) = self.layer() {
                unsafe {
                    if let Some(image) = &item.image {
                        layer.setContents(Some(image));
                    } else {
                        layer.setContents(None);
                    }
                }
            }
            known.clone_from(&item.image);
        }
        drop(known);
        let mut title = ivars.title.borrow_mut();
        if *title != item.title {
            self.setToolTip(Some(&widgets::raw(&item.title)));
            title.clone_from(&item.title);
        }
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
    clip: Retained<CALayer>,
    media: RefCell<Option<Retained<CALayer>>>,
    crop: Cell<Option<Crop>>,
    shade: Retained<CAGradientLayer>,
}

impl StageIvars {
    fn layout_media(&self) {
        if let Some((crop, media)) = self.crop.get().zip(self.media.borrow().as_ref()) {
            crop.apply(&self.clip, media, self.host.bounds().size);
        }
    }
}

static STRIP_PENDING: AtomicBool = AtomicBool::new(false);
const MAX_STRIP_VIEWS: usize = 64;

fn strip_window(count: usize, left: f64, width: f64) -> Range<usize> {
    let count_f64 = f64::from(u32::try_from(count).unwrap_or(u32::MAX));
    let stride = THUMB + GAP;
    let left = if left.is_finite() { left.max(0.0) } else { 0.0 };
    let width = if width.is_finite() { width.max(0.0) } else { 0.0 };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let start = ((left - 16.0) / stride - 2.0).floor().clamp(0.0, count_f64) as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let end = ((left + width - 16.0) / stride + 2.0).ceil().clamp(0.0, count_f64) as usize;
    start..end.min(start.saturating_add(MAX_STRIP_VIEWS)).max(start)
}

define_class!(
    #[unsafe(super(NSScrollView))]
    #[thread_kind = MainThreadOnly]
    struct StripScroll;

    impl StripScroll {
        #[unsafe(method(reflectScrolledClipView:))]
        fn reflect(&self, clip: &NSClipView) {
            let () = unsafe { msg_send![super(self), reflectScrolledClipView: clip] };
            if STRIP_PENDING.swap(true, Ordering::SeqCst) { return }
            later(|ui, _| {
                STRIP_PENDING.store(false, Ordering::SeqCst);
                if ui.seen && ui.pages.page == super::state::Page::Stage {
                    let selected = ui.selected.and_then(|index| ui.library.items.get(index)).map(|item| item.id);
                    ui.pages.stage.reflow(&ui.library, selected);
                    ui.check_visible_references();
                    ui.update_artwork_demand();
                }
            });
        }
    }
);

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
            self.ivars().layout_media();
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
    scroll: Retained<StripScroll>,
    order: RefCell<Vec<ItemId>>,
    thumbs: RefCell<HashMap<ItemId, Retained<ThumbView>>>,
    player: Option<(Retained<AVQueuePlayer>, Retained<AVPlayerLooper>)>,
    shown: Option<PreviewRevision>,
    seen: Cell<bool>,
    reference_cursor: Cell<usize>,
}

fn over(mtm: MainThreadMarker, size: CGFloat, weight: &Weight) -> Retained<NSTextField> {
    return widgets::label(mtm, "", size, weight, &NSColor::whiteColor());
}

impl Stage {
    pub fn new(mtm: MainThreadMarker, theme: &Theme, target: &AnyObject, parent: &NSView) -> Self {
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
        let clip = CALayer::new();
        clip.setMasksToBounds(true);
        host.addSublayer(&clip);
        let view = StageView::alloc(mtm).set_ivars(StageIvars {
            host,
            clip,
            media: RefCell::new(None),
            crop: Cell::new(None),
            shade,
        });
        let view: Retained<StageView> = unsafe { msg_send![super(view), init] };
        parent.addSubview(&view);
        widgets::pin(&view, parent, 0.0);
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
        let lock = widgets::button(mtm, "Lock Preview", Some("lock"), sel!(setLock:), target);
        lock.setEnabled(!crate::staging_active());
        lock.setToolTip(Some(&widgets::ns(super::state::NATIVE_LOCK_UNAVAILABLE)));
        let close = widgets::button(mtm, "Close", Some("xmark"), sel!(leaveStage:), target);
        let buttons = widgets::stack(mtm, &[&apply, &lock, &close], false, 10.0);
        let words = widgets::stack(mtm, &[&meta, &title, &buttons], true, 6.0);
        words.setAlignment(objc2_app_kit::NSLayoutAttribute::Leading);
        words.setCustomSpacing_afterView(14.0, &title);

        let scroll: Retained<StripScroll> = unsafe { msg_send![StripScroll::alloc(mtm), init] };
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
        // The wallpaper bleeds under the floating sidebar/inspector, but the controls
        // must remain clickable in the unobscured content area of the split item.
        let safe = parent.safeAreaLayoutGuide();
        strip.leadingAnchor().constraintEqualToAnchor_constant(&safe.leadingAnchor(), MARGIN).setActive(true);
        strip.trailingAnchor().constraintEqualToAnchor_constant(&safe.trailingAnchor(), -MARGIN).setActive(true);
        strip.bottomAnchor().constraintEqualToAnchor_constant(&view.bottomAnchor(), -MARGIN).setActive(true);
        strip.heightAnchor().constraintEqualToConstant(STRIP).setActive(true);
        words.leadingAnchor().constraintEqualToAnchor_constant(&safe.leadingAnchor(), TEXT).setActive(true);
        words
            .trailingAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&safe.trailingAnchor(), -TEXT)
            .setActive(true);
        words.bottomAnchor().constraintEqualToAnchor_constant(&strip.topAnchor(), -20.0).setActive(true);
        return Self {
            view,
            tint,
            title,
            meta,
            apply,
            document,
            scroll,
            order: RefCell::new(Vec::new()),
            thumbs: RefCell::new(HashMap::new()),
            player: None,
            shown: None,
            seen: Cell::new(false),
            reference_cursor: Cell::new(0),
        };
    }

    pub fn paint(&self, theme: &Theme) {
        self.tint.set_style(theme.wallpaper_tint);
        widgets::prominent(&self.apply, theme);
    }

    pub fn show(&mut self, library: &Library, visible: &[usize], index: usize) {
        let Some(item) = library.items.get(index) else { return };
        let selected_changed = self.shown.as_ref().is_none_or(|revision| revision.id != item.id);
        let available = source_matches(item);
        if !available {
            self.shown = None;
            self.set_layer(None);
        } else if self.shown.as_ref().is_none_or(|revision| !revision.matches(item)) {
            self.shown = Some(PreviewRevision::capture(item));
            widgets::fade(&self.view);
            self.play(item);
        }
        self.view.ivars().crop.set(Some(Crop::from_item(item, screen_size(self.view.mtm()))));
        self.view.ivars().layout_media();
        self.title.setStringValue(&widgets::raw(&item.title));
        let mut meta = meta_line(item);
        if let Some(badge) = super::storage_ui::storage_badge(item) {
            meta.push_str(" · ");
            meta.push_str(&crate::i18n::tr(badge));
        }
        if matches!(item.kind, ItemKind::Gif | ItemKind::Scene | ItemKind::Web) {
            meta.push_str(" · ");
            meta.push_str(&crate::i18n::tr("Preview image"));
        }
        self.meta.setStringValue(&widgets::raw(&meta));
        self.apply.setEnabled(!crate::staging_active() && item.playable && available);
        self.line_up(library, visible, index, selected_changed);
    }

    pub fn clear(&mut self) {
        self.seen.set(false);
        self.shown = None;
        self.set_layer(None);
        // A dismissed stage must not retain an entire strip of private images or old labels.
        self.title.setStringValue(&widgets::raw(""));
        self.meta.setStringValue(&widgets::raw(""));
        for (_, thumb) in self.thumbs.get_mut().drain() {
            thumb.removeFromSuperview();
        }
        self.order.get_mut().clear();
        self.document.setFrameSize(CGSize::ZERO);
    }

    // Temporary, public-only occlusion: keep the current position, never decode or play while covered.
    pub fn cover(&mut self) {
        self.seen.set(false);
        if let Some((player, _)) = &self.player {
            unsafe { player.pause() };
        }
    }

    // The window is covered or closed: nobody sees the video, so it rests.
    pub fn set_seen(&mut self, seen: bool) {
        if self.seen.replace(seen) == seen {
            return;
        }
        if !seen {
            self.clear();
        } else if let Some((player, _)) = &self.player {
            if local_playback_allowed() {
                unsafe { player.play() };
            } else {
                unsafe { player.pause() };
            }
        }
    }

    fn set_layer(&mut self, layer: Option<&CALayer>) {
        if let Some((player, _)) = self.player.take() {
            unsafe { player.pause() };
        }
        let ivars = self.view.ivars();
        unsafe { ivars.clip.setSublayers(None) };
        *ivars.media.borrow_mut() = layer.map(objc2::Message::retain);
        if let Some(layer) = layer {
            ivars.clip.addSublayer(layer);
            ivars.layout_media();
        } else {
            ivars.crop.set(None);
        }
    }

    fn play(&mut self, item: &Item) {
        let mtm = self.view.mtm();
        let asset = (local_playback_allowed() && item.kind == ItemKind::Video && item.playable && source_matches(item))
            .then(|| preview_asset(&item.path))
            .flatten();
        let Some(asset) = asset else {
            // Scenes, pages and unavailable videos show their preview; never loop a bad video.
            let whole = ((item.kind == ItemKind::Image || (!crate::staging_active() && item.kind == ItemKind::Gif))
                && source_matches(item))
            .then(|| static_preview(&item.path))
            .flatten();
            let layer = CALayer::new();
            layer.setContentsGravity(unsafe { kCAGravityResize });
            if let Some(image) = whole.as_ref().or(item.image.as_ref()) {
                unsafe { layer.setContents(Some(image)) };
            }
            self.set_layer(Some(&layer));
            return;
        };
        let player = unsafe { AVQueuePlayer::new(mtm) };
        let template = unsafe { AVPlayerItem::playerItemWithAsset(&asset, mtm) };
        let looper = unsafe { AVPlayerLooper::playerLooperWithPlayer_templateItem(&player, &template) };
        let layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(Some(&player)) };
        if let Some(gravity) = unsafe { AVLayerVideoGravityResize } {
            unsafe { layer.setVideoGravity(gravity) };
        }
        unsafe {
            player.setMuted(true);
            if self.seen.get() {
                player.play();
            }
        }
        self.set_layer(Some(&layer));
        self.player = Some((player, looper));
    }

    fn line_up(&self, library: &Library, visible: &[usize], index: usize, selected_changed: bool) {
        let wanted: Vec<ItemId> = visible.iter().map(|index| library.items[*index].id).collect();
        let changed = *self.order.borrow() != wanted;
        *self.order.borrow_mut() = wanted;
        if changed {
            let count = f64::from(u32::try_from(visible.len()).unwrap_or(u32::MAX));
            self.document.setFrameSize(CGSize::new((32.0 + count * (THUMB + GAP) - GAP).max(0.0), STRIP));
        }
        if (changed || selected_changed)
            && let Some(at) = visible.iter().position(|candidate| *candidate == index)
        {
            let frame = thumb_frame(at);
            let margin = THUMB + GAP;
            self.document.scrollRectToVisible(CGRect::new(
                CGPoint::new((frame.origin.x - margin).max(0.0), 0.0),
                CGSize::new(frame.size.width + margin * 2.0, 1.0),
            ));
        }
        self.reflow(library, Some(library.items[index].id));
    }

    pub fn visible_reference_ids(&self, library: &Library) -> Vec<ItemId> {
        let order = self.order.borrow();
        let viewport = self.scroll.contentView().bounds();
        let range = strip_window(order.len(), viewport.origin.x, viewport.size.width);
        let candidates: Vec<_> = range
            .filter_map(|index| {
                let rect = thumb_frame(index);
                if rect.origin.x >= viewport.origin.x + viewport.size.width
                    || rect.origin.x + rect.size.width <= viewport.origin.x
                {
                    return None;
                }
                let id = order[index];
                library
                    .position(id)
                    .and_then(|index| library.items.get(index))
                    .filter(|item| item.reference)
                    .map(|item| (item.id, item.availability))
            })
            .collect();
        let mut cursor = self.reference_cursor.get();
        let result = super::state::viewport_reference_candidates(&candidates, &mut cursor, 48);
        self.reference_cursor.set(cursor);
        result
    }

    pub fn artwork_ids(&self, margin: bool) -> Vec<ItemId> {
        let order = self.order.borrow();
        let viewport = self.scroll.contentView().bounds();
        strip_window(order.len(), viewport.origin.x, viewport.size.width)
            .filter(|at| {
                let frame = thumb_frame(*at);
                margin
                    || (frame.origin.x < viewport.origin.x + viewport.size.width
                        && frame.origin.x + frame.size.width > viewport.origin.x)
            })
            .map(|at| order[at])
            .collect()
    }

    pub fn sync_artwork(
        &mut self,
        library: &Library,
        selected: Option<usize>,
        changed: &std::collections::HashSet<ItemId>,
    ) {
        let selected = selected.and_then(|index| library.items.get(index));
        if let Some(item) = selected
            && changed.contains(&item.id)
            && self.shown.as_ref().is_some_and(|revision| revision.id == item.id)
            && source_matches(item)
        {
            // Actual still/GIF preview already owns its bounded frame, and
            // a looping video never restarts merely because art arrived.
            if self.player.is_none()
                && let Some(layer) = self.view.ivars().media.borrow().as_ref()
                && (matches!(item.kind, ItemKind::Scene | ItemKind::Web | ItemKind::Video)
                    || unsafe { layer.contents().is_none() })
            {
                unsafe {
                    match item.image.as_deref() {
                        Some(image) => layer.setContents(Some(image)),
                        None => layer.setContents(None),
                    }
                }
            }
            self.shown = Some(PreviewRevision::capture(item));
        }
        self.reflow(library, selected.map(|item| item.id));
    }

    pub fn reflow(&self, library: &Library, selected: Option<ItemId>) {
        let order = self.order.borrow();
        let viewport = self.scroll.contentView().bounds();
        let range = strip_window(order.len(), viewport.origin.x, viewport.size.width);
        let mut thumbs = self.thumbs.borrow_mut();
        let mut previous = std::mem::take(&mut *thumbs);
        for at in range.clone() {
            let id = order[at];
            let Some(item) = library.position(id).and_then(|index| library.items.get(index)) else { continue };
            let thumb = previous.remove(&id).unwrap_or_else(|| {
                let thumb = ThumbView::new(self.view.mtm(), item);
                self.document.addSubview(&thumb);
                thumb
            });
            thumb.setFrame(thumb_frame(at));
            thumb.content(item);
            thumb.mark(selected == Some(id));
            thumbs.insert(id, thumb);
        }
        for thumb in previous.into_values() {
            thumb.removeFromSuperview();
        }
        // Keep accessibility traversal aligned with visual order, including
        // after filtering or moving the selected wallpaper.
        let ordered: Vec<_> =
            order[range].iter().filter_map(|id| thumbs.get(id)).map(|thumb| widgets::view(thumb)).collect();
        self.document.setSubviews(&NSArray::from_retained_slice(&ordered));
    }
}

fn thumb_frame(index: usize) -> CGRect {
    let height = THUMB * TILE_ASPECT;
    let index = f64::from(u32::try_from(index).unwrap_or(u32::MAX));
    CGRect::new(CGPoint::new(16.0 + index * (THUMB + GAP), (STRIP - height) / 2.0), CGSize::new(THUMB, height))
}

fn static_preview(path: &std::path::Path) -> Option<Retained<NSImage>> {
    let url = crate::cf::cf_file_url(path)?;
    let source = unsafe { CGImageSource::with_url(&url, None) }?;
    let options = crate::media::av::thumbnail_options(2048);
    let options: &CFDictionary = unsafe { (*options).cast_unchecked() };
    let image = unsafe { source.thumbnail_at_index(0, Some(options)) }?;
    Some(NSImage::initWithCGImage_size(NSImage::alloc(), &image, CGSize::ZERO))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: ItemKind) -> Item {
        Item {
            id: uuid::Uuid::nil(),
            title: "Test wallpaper".into(),
            path: PathBuf::from("first"),
            kind,
            folder: None,
            image: None,
            added: jiff::Timestamp::UNIX_EPOCH,
            settings: crate::ui::view::Settings {
                volume: 1.0,
                muted: true,
                speed: 1.0,
                mode: proto::FillMode::default(),
                x: 0.0,
                y: 0.0,
                zoom: 1.0,
            },
            modes: std::collections::BTreeMap::new(),
            changed: false,
            playable: true,
            reference: false,
            availability: crate::model::Availability::Available,
            source_fingerprint: None,
            media_revision: None,
            optimizable: false,
            progress: None,
            width: 0,
            height: 0,
            fps: 0.0,
            codec: None,
            duration: 0.0,
            bytes: 42,
            modified: Some(std::time::SystemTime::UNIX_EPOCH),
            hotkey: None,
            hotkey_scope: proto::HotkeyScope::default(),
            hotkey_problem: None,
            sound: false,
            properties: std::collections::BTreeMap::new(),
            problem: None,
        }
    }

    #[test]
    fn filmstrip_keeps_visible_range_and_bounded_margin() {
        let start = strip_window(10_000, 0.0, 700.0);
        assert_eq!(start.start, 0);
        assert!(start.len() <= 10);
        let far = strip_window(10_000, 100_000.0, 700.0);
        assert!(far.start > 600);
        assert!(far.len() <= 12);
        assert!(strip_window(10_000, 0.0, 1_000_000.0).len() <= MAX_STRIP_VIEWS);
    }

    #[test]
    fn preview_reloads_changed_media_but_not_unchanged_video_on_progress() {
        let mut video = item(ItemKind::Video);
        let original = PreviewRevision::capture(&video);
        assert!(original.matches(&video));
        video.progress = Some(0.5);
        // A late thumbnail must not interrupt a playing video.
        video.image = Some(NSImage::initWithSize(NSImage::alloc(), CGSize::new(1.0, 1.0)));
        assert!(original.matches(&video));
        video.path = PathBuf::from("optimized");
        assert!(!original.matches(&video));
        let temp = tempfile::tempdir().unwrap();
        video.path = temp.path().join("optimized.mp4");
        std::fs::write(&video.path, [1]).unwrap();
        let optimized = PreviewRevision::capture(&video);
        // The size becomes known only after the first look at the library.
        (video.modified, video.bytes) = (Some(std::time::SystemTime::now()), 1);
        assert!(optimized.matches(&video));
        std::fs::write(&video.path, [1, 2]).unwrap();
        assert!(!optimized.matches(&video));
    }

    #[test]
    fn preview_reloads_static_content_when_thumbnail_arrives_or_changes() {
        let mut scene = item(ItemKind::Scene);
        let before = PreviewRevision::capture(&scene);
        scene.image = Some(NSImage::initWithSize(NSImage::alloc(), CGSize::new(1.0, 1.0)));
        assert!(!before.matches(&scene));
        let arrived = PreviewRevision::capture(&scene);
        assert!(arrived.matches(&scene));
        scene.image = Some(NSImage::initWithSize(NSImage::alloc(), CGSize::new(1.0, 1.0)));
        assert!(!arrived.matches(&scene));
        scene.image = None;
        assert!(!arrived.matches(&scene));
    }
}
