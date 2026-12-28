//! Compact native status-item surface. It uses existing application commands and
//! only retains the current public thumbnail while the popover is visible.

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::SystemTime;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSButton, NSColor, NSEventMask, NSEventModifierFlags, NSEventType, NSImage, NSImageScaling,
    NSImageView, NSLayoutAttribute, NSMenu, NSPopover, NSPopoverBehavior, NSPopoverDelegate, NSSlider,
    NSStatusBarButton, NSTextField, NSView, NSViewController,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSRectEdge};
use serde_json::{Value, json};

use crate::app::{Event, post};
use crate::menu::MenuAction;
use crate::ui::widgets::{self, Weight};

const WIDTH: f64 = 384.0;
const HEIGHT: f64 = 252.0;
const MAX_THUMB_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Thumbnail {
    path: PathBuf,
    stamp: SystemTime,
}

impl Thumbnail {
    pub(crate) fn existing(path: PathBuf) -> Option<Self> {
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_THUMB_BYTES {
            return None;
        }
        Some(Self { path, stamp: meta.modified().ok()? })
    }
}

/// Don't even invoke the thumbnail lookup for private items, including while unlocked.
pub(crate) fn public_art(private: bool, lookup: impl FnOnce() -> Option<Thumbnail>) -> Option<Thumbnail> {
    if private { None } else { lookup() }
}

pub(crate) fn visible_playlist_name(unlocked: bool, private: bool, name: &str) -> Option<String> {
    (unlocked || !private).then(|| name.to_string())
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct State {
    pub title: Option<String>,
    pub status: Option<String>,
    pub destination: String,
    pub playlist: Option<String>,
    pub paused: bool,
    pub muted: bool,
    pub volume_percent: f64,
    pub transport: bool,
    pub thumbnail: Option<Thumbnail>,
}

fn popover_action(tag: isize) -> Option<MenuAction> {
    MenuAction::from_tag(tag).filter(|action| {
        matches!(
            action,
            MenuAction::TogglePause
                | MenuAction::Next
                | MenuAction::Previous
                | MenuAction::Random
                | MenuAction::ToggleMute
                | MenuAction::OpenLibrary
                | MenuAction::OpenSettings
        )
    })
}

fn volume_patch(value: f64) -> Option<Value> {
    value.is_finite().then(|| json!({ "volume": value.clamp(0.0, 100.0) / 100.0 }))
}

struct Content {
    art: Retained<NSImageView>,
    title: Retained<NSTextField>,
    meta: Retained<NSTextField>,
    status: Retained<NSTextField>,
    prev: Retained<NSButton>,
    pause: Retained<NSButton>,
    next: Retained<NSButton>,
    random: Retained<NSButton>,
    mute: Retained<NSButton>,
    volume: Retained<NSSlider>,
    volume_label: Retained<NSTextField>,
    library: Retained<NSButton>,
    settings: Retained<NSButton>,
    menu: Retained<NSButton>,
    updates: Retained<NSButton>,
    last: RefCell<Option<State>>,
}

fn button(mtm: MainThreadMarker, title: &str, action: MenuAction, target: &AnyObject) -> Retained<NSButton> {
    let result = widgets::compact(mtm, title, Some(sel!(popoverAction:)), Some(target));
    result.setTag(action as isize);
    result
}

impl Content {
    fn new(mtm: MainThreadMarker, popover: &NSPopover, target: &Target) -> Self {
        let art = NSImageView::new(mtm);
        art.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        art.widthAnchor().constraintEqualToConstant(76.0).setActive(true);
        art.heightAnchor().constraintEqualToConstant(56.0).setActive(true);
        let title = widgets::label(mtm, "", 15.0, &Weight::Semibold, &NSColor::labelColor());
        let meta = widgets::label(mtm, "", 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        let status = widgets::label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        let text = widgets::stack(mtm, &[&title, &meta, &status], true, 2.0);
        text.setAlignment(NSLayoutAttribute::Leading);
        let top = widgets::stack(mtm, &[&art, &text, &widgets::spacer(mtm)], false, 10.0);
        let prev = button(mtm, "Previous", MenuAction::Previous, target);
        let pause = button(mtm, "Pause", MenuAction::TogglePause, target);
        let next = button(mtm, "Next", MenuAction::Next, target);
        let random = button(mtm, "Random", MenuAction::Random, target);
        let transport = widgets::stack(mtm, &[&prev, &pause, &next, &random], false, 6.0);
        let mute = button(mtm, "Mute", MenuAction::ToggleMute, target);
        let volume = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                100.0,
                0.0,
                100.0,
                Some(target),
                Some(sel!(popoverVolume:)),
                mtm,
            )
        };
        volume.setContinuous(false);
        volume.setToolTip(Some(&widgets::ns("Default Volume")));
        volume.widthAnchor().constraintEqualToConstant(145.0).setActive(true);
        let volume_label = widgets::label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        let sound = widgets::stack(mtm, &[&mute, &volume, &volume_label], false, 8.0);
        let library = button(mtm, "Open library", MenuAction::OpenLibrary, target);
        let settings = button(mtm, "Settings…", MenuAction::OpenSettings, target);
        let menu = widgets::compact(mtm, "Menu…", Some(sel!(popoverMenu:)), Some(target));
        let actions = widgets::stack(mtm, &[&library, &settings, &menu], false, 6.0);
        let updates = widgets::compact(mtm, "Check for Updates…", Some(sel!(popoverCheckUpdates:)), Some(target));
        let stack = widgets::stack(mtm, &[&top, &transport, &sound, &actions, &updates], true, 9.0);
        stack.setAlignment(NSLayoutAttribute::Leading);
        let body = NSView::new(mtm);
        body.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(WIDTH, HEIGHT)));
        body.addSubview(&stack);
        stack.setTranslatesAutoresizingMaskIntoConstraints(false);
        stack.leadingAnchor().constraintEqualToAnchor_constant(&body.leadingAnchor(), 14.0).setActive(true);
        stack.trailingAnchor().constraintEqualToAnchor_constant(&body.trailingAnchor(), -14.0).setActive(true);
        stack.topAnchor().constraintEqualToAnchor_constant(&body.topAnchor(), 12.0).setActive(true);
        top.leadingAnchor().constraintEqualToAnchor(&stack.leadingAnchor()).setActive(true);
        top.trailingAnchor().constraintEqualToAnchor(&stack.trailingAnchor()).setActive(true);
        for row in [&transport, &sound, &actions] {
            row.trailingAnchor().constraintLessThanOrEqualToAnchor(&stack.trailingAnchor()).setActive(true);
        }
        let controller = NSViewController::new(mtm);
        controller.setView(&body);
        popover.setContentViewController(Some(&controller));
        popover.setContentSize(CGSize::new(WIDTH, HEIGHT));
        Self {
            art,
            title,
            meta,
            status,
            prev,
            pause,
            next,
            random,
            mute,
            volume,
            volume_label,
            library,
            settings,
            menu,
            updates,
            last: RefCell::new(None),
        }
    }

    fn update(&self, mtm: MainThreadMarker, state: &State) {
        // Refresh the Sparkle gate on each visible interaction; the click path
        // revalidates it again, including if an automatic check became busy.
        let available = crate::updater::available(mtm);
        self.updates.setEnabled(available && crate::updater::can_check(mtm));
        let note = if available { "Check for Updates…" } else { "Updates are not configured for this build." };
        self.updates.setToolTip(Some(&widgets::ns(note)));
        if self.last.borrow().as_ref() == Some(state) {
            return;
        }
        let title = state.title.clone().unwrap_or_else(|| crate::i18n::tr("No wallpaper"));
        self.title.setStringValue(&widgets::raw(&title));
        self.title.setToolTip(Some(&widgets::raw(&title)));
        let metadata = state
            .playlist
            .as_ref()
            .map_or_else(|| state.destination.clone(), |list| format!("{} · {list}", state.destination));
        self.meta.setStringValue(&widgets::raw(&metadata));
        self.meta.setToolTip(Some(&widgets::raw(&metadata)));
        self.status.setStringValue(&widgets::raw(state.status.as_deref().unwrap_or("")));
        self.status.setToolTip(state.status.as_deref().map(widgets::raw).as_deref());
        for control in [&self.prev, &self.next, &self.random] {
            control.setEnabled(state.transport);
        }
        self.pause.setEnabled(state.title.is_some() || state.transport);
        let value = state.volume_percent.clamp(0.0, 100.0);
        self.volume.setDoubleValue(value);
        self.volume_label.setStringValue(&widgets::raw(&format!("{value:.0}%")));
        // Only a changed public thumbnail is decoded. Nothing else is fetched,
        // played, preloaded or kept in memory behind a hidden popover.
        let art_changed = self.last.borrow().as_ref().is_none_or(|old| old.thumbnail != state.thumbnail);
        if art_changed {
            let image = state
                .thumbnail
                .as_ref()
                .and_then(|thumb| thumb.path.to_str())
                .and_then(|path| NSImage::initWithContentsOfFile(NSImage::alloc(), &widgets::raw(path)));
            let artwork = image.or_else(|| widgets::symbol("photo.on.rectangle", 22.0));
            self.art.setImage(artwork.as_deref());
        }
        self.localize(state);
        self.last.replace(Some(state.clone()));
    }

    fn localize(&self, state: &State) {
        self.prev.setTitle(&widgets::ns("Previous"));
        self.pause.setTitle(&widgets::ns(if state.paused { "Resume" } else { "Pause" }));
        self.next.setTitle(&widgets::ns("Next"));
        self.random.setTitle(&widgets::ns("Random"));
        self.mute.setTitle(&widgets::ns(if state.muted { "Unmute" } else { "Mute" }));
        self.library.setTitle(&widgets::ns("Open library"));
        self.settings.setTitle(&widgets::ns("Settings…"));
        self.menu.setTitle(&widgets::ns("Menu…"));
        self.updates.setTitle(&widgets::ns("Check for Updates…"));
    }

    fn clear(&self) {
        self.art.setImage(None);
        for label in [&self.title, &self.meta, &self.status] {
            label.setStringValue(&widgets::raw(""));
            label.setToolTip(None);
        }
        self.last.take();
    }
}

struct Ivars {
    anchor: Retained<NSStatusBarButton>,
    fallback: Retained<NSMenu>,
    popover: Retained<NSPopover>,
    content: RefCell<Option<Content>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    unsafe impl NSPopoverDelegate for Target {
        #[unsafe(method(popoverWillClose:))]
        fn will_close(&self, _notification: &NSNotification) {
            if let Some(content) = self.ivars().content.borrow().as_ref() {
                content.clear();
            }
        }
    }

    impl Target {
        #[unsafe(method(statusPopoverClick:))]
        fn status_click(&self, _sender: &NSStatusBarButton) {
            let fallback = NSApplication::sharedApplication(self.mtm()).currentEvent().is_some_and(|event| {
                event.r#type() == NSEventType::RightMouseUp || event.modifierFlags().contains(NSEventModifierFlags::Control)
            });
            if fallback {
                self.native_menu();
            } else if self.ivars().popover.isShown() {
                self.ivars().popover.close();
            } else {
                self.open();
            }
        }

        #[unsafe(method(popoverAction:))]
        fn action(&self, button: &NSButton) {
            let Some(action) = popover_action(button.tag()) else { return };
            if matches!(action, MenuAction::OpenLibrary | MenuAction::OpenSettings) {
                self.ivars().popover.close();
            }
            post(Event::Menu(action));
        }

        #[unsafe(method(popoverVolume:))]
        fn volume(&self, slider: &NSSlider) {
            if let Some(patch) = volume_patch(slider.doubleValue()) {
                crate::ui::patch(patch);
            }
        }

        #[unsafe(method(popoverMenu:))]
        fn menu(&self, _sender: &NSButton) {
            self.native_menu();
        }

        #[unsafe(method(popoverCheckUpdates:))]
        fn updates(&self, _sender: &NSButton) {
            self.ivars().popover.close();
            crate::ui::updates::check(self.mtm());
        }
    }
);

impl Target {
    fn open(&self) {
        let ivars = self.ivars();
        if ivars.anchor.window().is_none() {
            return;
        }
        let Some(state) = crate::app::with(|app| app.status_popover_state(true)) else {
            self.native_menu();
            return;
        };
        if ivars.content.borrow().is_none() {
            ivars.content.replace(Some(Content::new(self.mtm(), &ivars.popover, self)));
        }
        if let Some(content) = ivars.content.borrow().as_ref() {
            content.update(self.mtm(), &state);
        }
        ivars.popover.showRelativeToRect_ofView_preferredEdge(ivars.anchor.bounds(), &ivars.anchor, NSRectEdge::MinY);
        if !ivars.popover.isShown() {
            if let Some(content) = ivars.content.borrow().as_ref() {
                content.clear();
            }
            self.native_menu();
        }
    }

    fn native_menu(&self) {
        let ivars = self.ivars();
        if ivars.popover.isShown() {
            ivars.popover.close();
        }
        if ivars.anchor.window().is_some() {
            let _ = ivars.fallback.popUpMenuPositioningItem_atLocation_inView(None, CGPoint::ZERO, Some(&ivars.anchor));
        }
    }
}

pub(crate) struct Popover {
    target: Retained<Target>,
}

impl Popover {
    pub(crate) fn attach(mtm: MainThreadMarker, anchor: Retained<NSStatusBarButton>, fallback: &NSMenu) -> Self {
        let popover = NSPopover::new(mtm);
        popover.setBehavior(NSPopoverBehavior::Transient);
        let target = Target::alloc(mtm).set_ivars(Ivars {
            anchor,
            fallback: Retained::from(fallback),
            popover,
            content: RefCell::new(None),
        });
        let target: Retained<Target> = unsafe { msg_send![super(target), init] };
        let ivars = target.ivars();
        ivars.popover.setDelegate(Some(ProtocolObject::from_ref(&*target)));
        unsafe {
            ivars.anchor.setTarget(Some(&*target));
            ivars.anchor.setAction(Some(sel!(statusPopoverClick:)));
        }
        let _ = ivars.anchor.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
        ivars.anchor.setToolTip(Some(&widgets::ns("LiveWall")));
        Self { target }
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.target.ivars().popover.isShown()
    }

    pub(crate) fn update(&self, state: &State) {
        if self.is_visible()
            && let Some(content) = self.target.ivars().content.borrow().as_ref()
        {
            content.update(self.target.mtm(), state);
        }
    }

    pub(crate) fn close(&self) {
        let ivars = self.target.ivars();
        if ivars.popover.isShown() {
            ivars.popover.close();
        }
        if let Some(content) = ivars.content.borrow().as_ref() {
            content.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_art_does_not_read_or_retain_thumbnail_even_when_a_file_exists() {
        assert!(public_art(true, || panic!("private art must not be loaded")).is_none());
        assert!(public_art(false, || None).is_none());
        assert_eq!(visible_playlist_name(false, true, "Private list"), None);
        assert_eq!(visible_playlist_name(true, true, "Unlocked list"), Some("Unlocked list".to_string()));
        assert_eq!(visible_playlist_name(false, false, "Public list"), Some("Public list".to_string()));
    }

    #[test]
    fn compact_actions_only_dispatch_existing_transport_and_navigation_commands() {
        for action in [
            MenuAction::TogglePause,
            MenuAction::Next,
            MenuAction::Previous,
            MenuAction::Random,
            MenuAction::ToggleMute,
            MenuAction::OpenLibrary,
            MenuAction::OpenSettings,
        ] {
            assert_eq!(popover_action(action as isize), Some(action));
        }
        for tag in [0, -1, 9, MenuAction::Quit as isize, MenuAction::ToggleLaunchAtLogin as isize] {
            assert_eq!(popover_action(tag), None);
        }
        assert!(volume_patch(f64::NAN).is_none());
        assert_eq!(volume_patch(37.5), Some(json!({"volume":0.375})));
        assert_eq!(volume_patch(-1.0), Some(json!({"volume":0.0})));
        assert_eq!(volume_patch(150.0), Some(json!({"volume":1.0})));
    }
}
