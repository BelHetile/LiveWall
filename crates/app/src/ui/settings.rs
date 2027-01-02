mod recorder_input;
mod rule_editor;

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSColor, NSColorWell, NSColorWellStyle, NSControlSize, NSControlStateValueOff,
    NSControlStateValueOn, NSEvent, NSEventModifierFlags, NSLayoutAttribute, NSLayoutConstraintOrientation,
    NSPopUpButton, NSScrollView, NSScrollerStyle, NSSegmentSwitchTracking, NSSegmentedControl, NSSlider, NSStackView,
    NSSwitch, NSTabViewController, NSTabViewControllerTabStyle, NSTabViewItem, NSTextAlignment, NSTextField, NSView,
    NSViewController, NSViewControllerTransitionOptions, NSWindow, NSWindowButton, NSWindowDidResignKeyNotification,
    NSWindowStyleMask, NSWindowToolbarStyle,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect};
use objc2_foundation::{NSArray, NSNotification, NSNotificationCenter, NSString};
use proto::{HotkeyAction, KeyCombo};
use serde_json::{Value, json};

use crate::hotkey;
use crate::i18n::{Arg, text, tr, trf};
use crate::model::{ItemId, PlaylistId, SCENE_FPS};
use crate::ui::palette::{Look, Rgb, Theme};
use crate::ui::state::frame_rate;
use crate::ui::view::Steam;
use crate::ui::widgets::{self, NumberField, Units, Weight};

pub(super) const RECORDER_HINT: &str = "Click or press Space to record a shortcut. Delete clears it; Escape cancels.";
const WIDTH: CGFloat = 540.0;
const CORNER: CGFloat = 6.0;
const ESCAPE: u32 = 53;
const DELETE: u32 = 51;
const FORWARD_DELETE: u32 = 117;
pub const ROTATE: isize = 1;
pub const TRANSITION: isize = 2;
pub const PAUSE: isize = 3;
const SCREEN_MARGIN: CGFloat = 16.0;
const CARD_RADIUS: CGFloat = 12.0;
const MIN_HEIGHT: CGFloat = 320.0;
const LOGIN: isize = 4;
const OPEN_LIBRARY: isize = 5;
const FULLSCREEN: isize = 7;
const COVERED: isize = 8;
const HOT: isize = 9;
const OPTIMIZE: isize = 10;
const SOUND: isize = 11;
const SHUFFLE: isize = 12;
const LANGUAGE: isize = 13;
const FRAME_RATE: isize = 14;
const RELEASE: isize = 15;
const STYLE: isize = 16;
const EVERY: isize = 17;
const LOCK_SCREEN: isize = 18;
const LOCK_DISPLAY: isize = 19;
const LOCK_IDLE: isize = 22;
const IDLE_AFTER: isize = 23;
const HIDE_DESKTOP: isize = 24;
pub const DOCK: isize = 25;
const VOLUME: isize = 20;
const DURATION: isize = 21;
pub const ACCENT: isize = 1;
pub const CANVAS: isize = 2;

const LANGUAGES: [(&str, Option<&str>); 3] = [("System", None), ("English", Some("en")), ("Русский", Some("ru"))];
const FRAME_RATES: [u32; 6] = [24, 30, 48, 60, 90, 120];
const SCENE_RATE: isize = 26;
const LISTEN: isize = 27;
const WALLPAPER_TINT: isize = 28;
const ADAPTIVE_FPS: isize = 29;
const FOCUSED: isize = 30;
const LOW_POWER: isize = 31;
const WINDOW_TINT: isize = 32;
const MATURE_RESULTS: isize = 33;
const COPY_ADDED: isize = 34;
const TINT_OPTIONS: [(&str, &str); 3] =
    [("Original Colors", "original"), ("macOS Accent", "macos-accent"), ("LiveWall Theme", "theme")];
const RELEASES: [(&str, u32); 5] = [
    ("Never", 0),
    ("After 15 Seconds", 15),
    ("After 30 Seconds", 30),
    ("After 1 Minute", 60),
    ("After 5 Minutes", 300),
];
const STYLES: [(&str, &str); 13] = [
    ("Fade", "fade"),
    ("Simple Fade", "simple"),
    ("Wipe", "wipe"),
    ("Grow", "grow"),
    ("Wave", "wave"),
    ("Wipe Left", "left"),
    ("Wipe Right", "right"),
    ("Wipe Up", "top"),
    ("Wipe Down", "bottom"),
    ("Center Reveal", "center"),
    ("Random Reveal Point", "any"),
    ("Outer Reveal", "outer"),
    ("Random", "random"),
];
const INTERVALS: [(&str, u32); 6] =
    [("1 Minute", 1), ("5 Minutes", 5), ("15 Minutes", 15), ("30 Minutes", 30), ("1 Hour", 60), ("Daily", 1440)];
const IDLE_MINUTES: [(&str, u32); 5] =
    [("1 Minute", 1), ("5 Minutes", 5), ("15 Minutes", 15), ("30 Minutes", 30), ("1 Hour", 60)];
const PAUSE_KEYS: [&str; 5] =
    ["pause_when_fullscreen", "pause_when_maximized", "pause_when_hot", "pause_when_focused", "pause_when_low_power"];

type Knob = (Retained<NSSlider>, Retained<NumberField>);

pub enum Input {
    Flag(bool),
    Index(usize),
    Number(f64),
}

pub enum Change {
    Patch(Value),
    Login(bool),
}

pub fn change(tag: isize, input: &Input) -> Option<Change> {
    let patch = |value: Value| Some(Change::Patch(value));
    return match (tag, input) {
        (LOGIN, Input::Flag(on)) => Some(Change::Login(*on)),
        (OPEN_LIBRARY, Input::Flag(on)) => patch(json!({ "open_library_at_launch": on })),
        (DOCK, Input::Flag(on)) => patch(json!({ "dock_icon": on })),
        (FULLSCREEN, Input::Flag(on)) => patch(json!({ "pause_when_fullscreen": on })),
        (COVERED, Input::Flag(on)) => patch(json!({ "pause_when_maximized": on })),
        (HOT, Input::Flag(on)) => patch(json!({ "pause_when_hot": on })),
        (FOCUSED, Input::Flag(on)) => patch(json!({ "pause_when_focused": on })),
        (LOW_POWER, Input::Flag(on)) => patch(json!({ "pause_when_low_power": on })),
        (WINDOW_TINT, Input::Flag(on)) => patch(json!({ "appearance": { "tint_window": on } })),
        (MATURE_RESULTS, Input::Flag(on)) => patch(json!({ "workshop_show_mature_results": on })),
        (COPY_ADDED, Input::Flag(on)) => patch(json!({ "copy_added_files": on })),
        (OPTIMIZE, Input::Flag(on)) => patch(json!({ "optimize_on_import": on })),
        (SOUND, Input::Flag(on)) => patch(json!({ "muted": !on })),
        (SHUFFLE, Input::Flag(on)) => patch(json!({ "shuffle": on })),
        (LOCK_SCREEN, Input::Flag(on)) => patch(json!({ "privacy": { "lock_on_screen_lock": on } })),
        (LOCK_DISPLAY, Input::Flag(on)) => patch(json!({ "privacy": { "lock_on_display": on } })),
        (LOCK_IDLE, Input::Flag(on)) => patch(json!({ "privacy": { "lock_on_idle": on } })),
        (HIDE_DESKTOP, Input::Flag(on)) => patch(json!({ "privacy": { "hide_desktop": on } })),
        (ROTATE, Input::Flag(on)) => patch(json!({ "auto_rotate": on })),
        (LISTEN, Input::Flag(on)) => patch(json!({ "scenes": { "listen": on } })),
        (ADAPTIVE_FPS, Input::Flag(on)) => patch(json!({ "adaptive_fps": on })),
        (PAUSE, Input::Flag(on)) => {
            let mut map = serde_json::Map::new();
            for key in PAUSE_KEYS {
                // Turning the preset on enables the recommended built-in rules.
                // Focus is opt-in and app-specific rules are separate.
                if !*on || key != "pause_when_focused" {
                    map.insert(key.to_string(), json!(on));
                }
            }
            patch(Value::Object(map))
        }
        (TRANSITION, Input::Flag(on)) => {
            patch(json!({ "transition": { "kind": if *on { Value::Null } else { json!("none") } } }))
        }
        (LANGUAGE, Input::Index(index)) => LANGUAGES.get(*index).and_then(|(_, code)| {
            return patch(json!({ "language": code }));
        }),
        (FRAME_RATE, Input::Index(index)) => {
            FRAME_RATES.get(*index).and_then(|rate| patch(json!({ "optimize_fps_limit": rate })))
        }
        (WALLPAPER_TINT, Input::Index(index)) => {
            TINT_OPTIONS.get(*index).and_then(|(_, mode)| patch(json!({ "appearance": { "wallpaper_tint": mode } })))
        }
        (SCENE_RATE, Input::Index(index)) => {
            SCENE_FPS.get(*index).and_then(|rate| patch(json!({ "scenes": { "fps_limit": rate } })))
        }
        (RELEASE, Input::Index(index)) => {
            RELEASES.get(*index).and_then(|(_, seconds)| patch(json!({ "stop_after_seconds": seconds })))
        }
        (STYLE, Input::Index(index)) => {
            STYLES.get(*index).and_then(|(_, kind)| patch(json!({ "transition": { "kind": kind } })))
        }
        (IDLE_AFTER, Input::Index(index)) => {
            IDLE_MINUTES.get(*index).and_then(|(_, minutes)| patch(json!({ "privacy": { "idle_minutes": minutes } })))
        }
        (EVERY, Input::Index(index)) => {
            INTERVALS.get(*index).filter(|(_, minutes)| *minutes > 0).and_then(|(_, minutes)| {
                return patch(json!({ "rotate_minutes": minutes }));
            })
        }
        (VOLUME, Input::Number(value)) => patch(json!({ "volume": (value / 100.0).clamp(0.0, 1.0) })),
        (DURATION, Input::Number(value)) => patch(json!({ "transition": { "duration": value.max(0.0) / 1000.0 } })),
        _ => None,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bind {
    Action(HotkeyAction),
    Item(ItemId),
    /// Of a playlist whose dialog is open. It is kept here until everything in the dialog is saved.
    Playlist(Option<PlaylistId>),
}

pub struct RecorderIvars {
    bind: Cell<Bind>,
    label: Retained<NSTextField>,
    recording: Cell<bool>,
    chosen: RefCell<Option<KeyCombo>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RecorderIvars]
    pub struct RecorderView;

    impl RecorderView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            !crate::staging_active()
        }

        // Like the buttons around it: the Tab key only stops here for people who use the keyboard for everything.
        #[unsafe(method(canBecomeKeyView))]
        fn can_become_key_view(&self) -> bool {
            !crate::staging_active() && NSApplication::sharedApplication(self.mtm()).isFullKeyboardAccessEnabled()
        }

        #[unsafe(method(focusRingMaskBounds))]
        fn focus_ring_mask_bounds(&self) -> CGRect {
            self.bounds()
        }

        #[unsafe(method(drawFocusRingMask))]
        fn draw_focus_ring_mask(&self) {
            // While it records the border already tells where the keys go.
            if !self.ivars().recording.get() {
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(self.bounds(), CORNER, CORNER).fill();
            }
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            !crate::staging_active()
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            self.end();
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            if super::staging_denied() { return; }
            if let Some(window) = self.window() && window.makeFirstResponder(Some(self)) {
                self.begin();
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            use recorder_input::Key;
            let flags = event.modifierFlags();
            let modifiers = NSEventModifierFlags::Command | NSEventModifierFlags::Option | NSEventModifierFlags::Control;
            match recorder_input::key(self.ivars().recording.get(), event.keyCode(), flags.intersects(modifiers),
                                      flags.contains(NSEventModifierFlags::Shift)) {
                Key::Capture => self.key(event),
                Key::Start => self.begin(),
                Key::Next => if let Some(window) = self.window() { window.selectNextKeyView(Some(self)); },
                Key::Previous => if let Some(window) = self.window() { window.selectPreviousKeyView(Some(self)); },
                Key::Forward => { let () = unsafe { msg_send![super(self), keyDown: event] }; }
            }
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            self.equivalent(event)
        }

        // A window takes the keys from a view that goes away without telling it.
        #[unsafe(method(viewWillMoveToWindow:))]
        fn view_will_move_to_window(&self, window: Option<&NSWindow>) {
            if window.is_none() {
                self.end();
            }
            let () = unsafe { msg_send![super(self), viewWillMoveToWindow: window] };
        }

        // The shortcut does not wait for the window to come back.
        #[unsafe(method(windowLeft:))]
        fn window_left(&self, _notification: &NSNotification) {
            self.finish();
        }
    }
);

/// Whether a field that goes away while it waits for a shortcut keeps all others switched off.
#[cfg(feature = "test-support")]
pub fn waits_after_removal(mtm: MainThreadMarker) -> bool {
    let window = unsafe { NSWindow::new(mtm) };
    unsafe { window.setReleasedWhenClosed(false) };
    let row = NSView::new(mtm);
    let field = RecorderView::new(mtm, Bind::Playlist(None));
    row.addSubview(&field);
    window.contentView().expect("content").addSubview(&row);
    assert!(window.makeFirstResponder(Some(&field)));
    field.begin();
    assert!(field.ivars().recording.get());
    row.removeFromSuperview();
    return field.ivars().recording.get();
}

impl RecorderView {
    pub fn new(mtm: MainThreadMarker, bind: Bind) -> Retained<Self> {
        let label = widgets::label(mtm, "", 12.0, &Weight::Medium, &NSColor::labelColor());
        label.setAlignment(NSTextAlignment::Center);
        let this = Self::alloc(mtm).set_ivars(RecorderIvars {
            bind: Cell::new(bind),
            label,
            recording: Cell::new(false),
            chosen: RefCell::default(),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        if let Some(layer) = this.layer() {
            layer.setCornerRadius(CORNER);
            widgets::fill(mtm, &layer, &NSColor::quaternarySystemFillColor());
        }
        let label = &this.ivars().label;
        this.addSubview(label);
        label.setTranslatesAutoresizingMaskIntoConstraints(false);
        label.leadingAnchor().constraintEqualToAnchor_constant(&this.leadingAnchor(), 6.0).setActive(true);
        label.trailingAnchor().constraintEqualToAnchor_constant(&this.trailingAnchor(), -6.0).setActive(true);
        label.centerYAnchor().constraintEqualToAnchor(&this.centerYAnchor()).setActive(true);
        this.widthAnchor().constraintGreaterThanOrEqualToConstant(128.0).setActive(true);
        label.setContentCompressionResistancePriority_forOrientation(
            750.0,
            objc2_app_kit::NSLayoutConstraintOrientation::Horizontal,
        );
        this.heightAnchor().constraintEqualToConstant(24.0).setActive(true);
        this.setToolTip(Some(&widgets::ns(RECORDER_HINT)));
        return this;
    }

    pub fn rebind_to(&self, bind: Bind) {
        self.ivars().bind.set(bind);
    }

    pub fn choose(&self, combo: Option<KeyCombo>) {
        self.show(combo.as_ref());
        *self.ivars().chosen.borrow_mut() = combo;
    }

    pub fn chosen(&self) -> Option<KeyCombo> {
        return self.ivars().chosen.borrow().clone();
    }

    pub fn show(&self, combo: Option<&KeyCombo>) {
        if self.ivars().recording.get() {
            return;
        }
        let (text, color) = match combo {
            Some(combo) => (hotkey::display(combo), NSColor::labelColor()),
            None => ("None".to_string(), NSColor::tertiaryLabelColor()),
        };
        self.paint(&text, &color, None);
    }

    fn paint(&self, text: &str, color: &NSColor, border: Option<&NSColor>) {
        let label = &self.ivars().label;
        label.setStringValue(&widgets::ns(text));
        label.setTextColor(Some(color));
        self.setToolTip(Some(&widgets::ns(RECORDER_HINT)));
        if let Some(layer) = self.layer() {
            layer.setBorderWidth(if border.is_some() { 1.5 } else { 0.0 });
            if let Some(border) = border {
                widgets::border(self.mtm(), &layer, border);
            }
        }
    }

    /// The reason is often longer than the field.
    fn refuse(&self, reason: &str) {
        let red = NSColor::systemRedColor();
        self.paint(reason, &red, Some(&red));
        self.setToolTip(Some(&widgets::ns(reason)));
    }

    fn take(&self, combo: Option<String>) -> Result<(), String> {
        let bind = self.ivars().bind.get();
        let Bind::Playlist(list) = bind else { return crate::ui::rebind(bind, combo) };
        let combo = combo.map(|combo| crate::ui::playlist_shortcut(list, &combo)).transpose()?;
        *self.ivars().chosen.borrow_mut() = combo;
        return Ok(());
    }

    fn begin(&self) {
        if !self.ivars().recording.replace(true) {
            unsafe {
                NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                    self,
                    sel!(windowLeft:),
                    Some(NSWindowDidResignKeyNotification),
                    self.window().as_deref().map(AsRef::as_ref),
                );
            }
        }
        self.noteFocusRingMaskChanged();
        let accent = NSColor::controlAccentColor();
        self.paint("Type Shortcut…", &NSColor::secondaryLabelColor(), Some(&accent));
        crate::ui::recording(true);
    }

    /// A dialog that closes does not take the keys away from the field by itself.
    pub fn end(&self) {
        if !self.ivars().recording.replace(false) {
            return;
        }
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver_name_object(
                self,
                Some(NSWindowDidResignKeyNotification),
                None,
            );
        }
        crate::ui::recording(false);
        if matches!(self.ivars().bind.get(), Bind::Playlist(_)) {
            self.show(self.chosen().as_ref());
        }
    }

    fn finish(&self) {
        if let Some(window) = self.window() {
            window.makeFirstResponder(None);
        }
    }

    fn equivalent(&self, event: &NSEvent) -> bool {
        if !self.ivars().recording.get() {
            return false;
        }
        self.key(event);
        return true;
    }

    fn key(&self, event: &NSEvent) {
        // Holding the key that activated the recorder must not bind its first auto-repeat.
        if event.isARepeat() {
            return;
        }
        let code = u32::from(event.keyCode());
        match code {
            ESCAPE => return self.finish(),
            DELETE | FORWARD_DELETE => {
                let _ = self.take(None);
                return self.finish();
            }
            _ => {}
        }
        let Some(name) = hotkey::key_name(code) else {
            return self.refuse("Unsupported Key");
        };
        let flags = event.modifierFlags();
        let mut parts: Vec<&str> = [
            (NSEventModifierFlags::Control, "ctrl"),
            (NSEventModifierFlags::Option, "opt"),
            (NSEventModifierFlags::Shift, "shift"),
            (NSEventModifierFlags::Command, "cmd"),
        ]
        .into_iter()
        .filter(|(flag, _)| flags.contains(*flag))
        .map(|(_, part)| part)
        .collect();
        parts.push(name);
        match self.take(Some(parts.join("+"))) {
            Ok(()) => self.finish(),
            Err(message) => self.refuse(&message),
        }
    }
}

pub fn action_title(action: HotkeyAction) -> &'static str {
    return crate::hotkey::title(action);
}

pub struct SwatchIvars {
    index: usize,
    ring: Retained<NSView>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SwatchIvars]
    struct SwatchView;

    impl SwatchView {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            crate::ui::pick_theme(self.ivars().index);
        }
    }
);

pub struct Settings {
    pub window: Retained<NSWindow>,
    mode: Retained<NSSegmentedControl>,
    swatches: Vec<Retained<SwatchView>>,
    accent: Retained<NSColorWell>,
    canvas: Retained<NSColorWell>,
    delete_style: Retained<objc2_app_kit::NSButton>,
    switches: Vec<Retained<NSSwitch>>,
    popups: Vec<Retained<NSPopUpButton>>,
    knobs: Vec<Knob>,
    rotate: Vec<Retained<NSView>>,
    transition: Vec<Retained<NSView>>,
    app_rules: Retained<rule_editor::Editor>,
    idle: Vec<Retained<NSView>>,
    recorders: Vec<Retained<RecorderView>>,
    steam: SteamRows,
    updates: UpdateRows,
    storage: super::storage_ui::Rows,
    persistence: PersistenceRows,
    lock_follow: LockFollowRows,
    tabs: Retained<NSTabViewController>,
    height: CGFloat,
    placed: Cell<bool>,
}

struct SteamRows {
    files: Retained<NSTextField>,
    get: Retained<objc2_app_kit::NSButton>,
    account: Retained<NSTextField>,
    sign_out: Retained<objc2_app_kit::NSButton>,
}

struct UpdateRows {
    check: Retained<objc2_app_kit::NSButton>,
    automatic: Retained<NSSwitch>,
}

impl UpdateRows {
    fn sync(&self, mtm: MainThreadMarker) {
        let preferences = super::updates::Preferences::read(mtm);
        // Keep the manual check reachable after a busy session finishes, without polling Sparkle.
        // The click handler checks current availability again.
        self.check.setEnabled(preferences.available);
        preferences.apply(&self.automatic);
        self.sync_offer(mtm);
    }

    fn sync_offer(&self, mtm: MainThreadMarker) {
        self.check.setTitle(&widgets::ns(super::updates::check_title(mtm, "Check Now…")));
    }
}

struct PersistenceRows {
    label: Retained<NSTextField>,
    retry: Retained<objc2_app_kit::NSButton>,
}
impl PersistenceRows {
    fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let label = widgets::label(mtm, "All changes saved", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        label.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
        label.setMaximumNumberOfLines(0);
        label.setPreferredMaxLayoutWidth(330.0);
        label.setContentCompressionResistancePriority_forOrientation(999.0, NSLayoutConstraintOrientation::Vertical);
        let retry = widgets::compact(mtm, "Retry Save", Some(sel!(retrySave:)), Some(target));
        retry.setEnabled(false);
        retry.setHidden(true);
        Self { label, retry }
    }
    fn row(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        let row = widgets::stack(mtm, &[&self.label, &widgets::spacer(mtm), &self.retry], false, 8.0);
        row.setEdgeInsets(widgets::insets(8.0, 12.0, 8.0, 12.0));
        row.heightAnchor().constraintGreaterThanOrEqualToConstant(40.0).setActive(true);
        keep_padding(&row);
        widgets::view(&row)
    }
    fn sync(&self) {
        let (warning, retry) = crate::app::with(|app| super::storage_ui::persistence_notice(app))
            .unwrap_or((Some("Save status is unavailable."), false));
        let message = warning.unwrap_or("All changes saved");
        self.label.setStringValue(&widgets::ns(message));
        self.label.setToolTip(Some(&widgets::ns(message)));
        self.retry.setEnabled(retry);
        self.retry.setHidden(!retry);
    }
}

struct LockFollowRows {
    label: Retained<NSTextField>,
    action: Retained<objc2_app_kit::NSButton>,
}
impl LockFollowRows {
    fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let label = widgets::label(
            mtm,
            "Lock Screen follows the desktop",
            12.0,
            &Weight::Regular,
            &NSColor::secondaryLabelColor(),
        );
        let action = widgets::compact(mtm, "Use Current Wallpaper", Some(sel!(lockFollowSetting:)), Some(target));
        action.setEnabled(false);
        Self { label, action }
    }
    fn row(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        let row = widgets::stack(mtm, &[&self.label, &widgets::spacer(mtm), &self.action], false, 8.0);
        row.setEdgeInsets(widgets::insets(8.0, 12.0, 8.0, 12.0));
        row.heightAnchor().constraintGreaterThanOrEqualToConstant(44.0).setActive(true);
        keep_padding(&row);
        widgets::view(&row)
    }
    fn sync(&self) {
        let info = crate::app::with(|app| {
            let follow = app.library().lock_screen().is_none();
            let primary = app.primary_scope_available();
            let source = app.primary_visible_item().filter(|_| primary);
            let pin = source.is_some_and(|id| {
                app.source_path_available(id)
                    && app.library().items.iter().any(|item| {
                        item.id == id && item.is_playable() && (app.is_unlocked() || !app.library().is_private(item))
                    })
            });
            (follow, pin, app.storage_busy(), primary)
        });
        let Some((follow, pin, busy, primary)) = info else {
            self.action.setEnabled(false);
            return;
        };
        let label = if follow { "Lock Screen follows the desktop" } else { "The Lock Screen has its own wallpaper" };
        self.label.setStringValue(&widgets::ns(label));
        self.label.setToolTip(Some(&widgets::ns(label)));
        self.action.setTitle(&widgets::ns(if follow { "Use Current Wallpaper" } else { "Follow Desktop" }));
        self.action.setTag(isize::from(follow));
        self.action.setEnabled(!busy && (!follow || pin));
        self.action.setToolTip(Some(&widgets::ns(if busy {
            "The library is being moved."
        } else if follow && !primary {
            "Waiting for a connected display"
        } else if follow && !pin {
            "Choose a wallpaper first."
        } else if follow {
            "Keep this wallpaper on the Lock Screen even when the desktop changes."
        } else {
            "Show the wallpaper of the desktop on the Lock Screen again."
        })));
    }
}

struct General {
    page: Retained<NSView>,
    updates: UpdateRows,
    storage: super::storage_ui::Rows,
    persistence: PersistenceRows,
    switches: Vec<Retained<NSSwitch>>,
    popups: Vec<Retained<NSPopUpButton>>,
}

struct Locking {
    page: Retained<NSView>,
    follow: LockFollowRows,
    idle: Vec<Retained<NSView>>,
    switches: Vec<Retained<NSSwitch>>,
    popups: Vec<Retained<NSPopUpButton>>,
}

impl Settings {
    pub fn new(mtm: MainThreadMarker, look: &Look, location: &str, target: &AnyObject) -> Self {
        let General { page: general, mut switches, mut popups, updates, storage, persistence } =
            general(mtm, location, target);
        let (scenes, workshop, steam, scene_rate, listen, adaptive, mature) = scenes(mtm, target);
        popups.push(scene_rate);
        switches.extend([listen, adaptive, mature]);
        let (playback, rotate, transition, knobs, more_switches, more_popups) =
            playback(mtm, &scenes, &workshop, target);
        switches.extend(more_switches);
        popups.extend(more_popups);
        let (appearance, mode, swatches, accent, canvas, delete_style, tint, window_tint) =
            appearance(mtm, look, target);
        popups.push(tint);
        switches.push(window_tint);
        let (rules, app_rules, rule_switches, release) = pause_rules(mtm, target);
        switches.extend(rule_switches);
        popups.push(release);
        let (shortcuts, recorders) = shortcuts(mtm, target);
        let Locking { page: privacy, idle, follow: lock_follow, switches: lock_switches, popups: lock_popups } =
            locking(mtm, target);
        switches.extend(lock_switches);
        popups.extend(lock_popups);
        let tabs = NSTabViewController::new(mtm);
        tabs.setTabStyle(NSTabViewControllerTabStyle::Toolbar);
        tabs.setCanPropagateSelectedChildViewControllerTitle(true);
        tabs.setTransitionOptions(NSViewControllerTransitionOptions::Crossfade);
        let pages = [
            ("General", "gearshape", &general),
            ("Appearance", "paintpalette", &appearance),
            ("Playback", "play.rectangle", &playback),
            ("Shortcuts", "keyboard", &shortcuts),
            ("Privacy", "lock", &privacy),
            // Append: existing settings deep links and UI test page indices remain stable.
            ("Pause Rules", "pause.circle", &rules),
        ];
        let height = pages
            .iter()
            .filter_map(|(_, _, view)| view.subviews().firstObject())
            .map(|stack| stack.fittingSize().height)
            .fold(0.0, CGFloat::max);
        let size = objc2_foundation::NSSize::new(WIDTH, height);
        for (title, icon, view) in pages {
            let controller = NSViewController::new(mtm);
            controller.setView(&scrolling(mtm, view));
            controller.setTitle(Some(&widgets::ns(title)));
            controller.setPreferredContentSize(size);
            let item = NSTabViewItem::tabViewItemWithViewController(&controller);
            item.setLabel(&widgets::ns(title));
            item.setImage(widgets::symbol(icon, 15.0).as_deref());
            tabs.addTabViewItem(&item);
        }
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
        let window = NSWindow::windowWithContentViewController(&tabs);
        window.setStyleMask(style);
        window.setToolbarStyle(NSWindowToolbarStyle::Preference);
        unsafe { window.setReleasedWhenClosed(false) };
        window.setPreventsApplicationTerminationWhenModal(false);
        window.setAutorecalculatesKeyViewLoop(true);
        window.setContentSize(size);
        close_on_escape(&window);
        return Self {
            window,
            mode,
            swatches,
            accent,
            canvas,
            delete_style,
            switches,
            popups,
            knobs,
            rotate,
            transition,
            app_rules,
            idle,
            recorders,
            steam,
            updates,
            storage,
            persistence,
            lock_follow,
            tabs,
            height,
            placed: Cell::new(false),
        };
    }

    pub fn show(&self, parent: &NSWindow, tab: Option<isize>) {
        self.updates.sync(self.window.mtm());
        self.sync_storage();
        self.sync_runtime();
        self.app_rules.refresh_apps();
        if let Some(tab) = tab
            .filter(|index| usize::try_from(*index).is_ok_and(|index| index < self.tabs.childViewControllers().count()))
        {
            self.tabs.setSelectedTabViewItemIndex(tab);
        }
        if !self.window.isVisible() {
            self.fit(parent);
            if !self.placed.replace(true) {
                self.window.center();
            }
        }
        self.window.makeKeyAndOrderFront(None);
        self.window.makeFirstResponder(None);
    }

    // The tallest page does not fit on smaller screens, so the pages scroll in a window that does.
    fn fit(&self, parent: &NSWindow) {
        let Some(screen) = parent.screen().or_else(|| self.window.screen()) else {
            return;
        };
        let content = self.window.contentView().map_or(0.0, |view| view.frame().size.height);
        let chrome = (self.window.frame().size.height - content).max(0.0);
        let room = screen.visibleFrame().size.height - chrome - SCREEN_MARGIN;
        let size = objc2_foundation::NSSize::new(WIDTH, self.height.min(room).max(MIN_HEIGHT));
        let controllers = self.tabs.childViewControllers();
        for index in 0..controllers.count() {
            controllers.objectAtIndex(index).setPreferredContentSize(size);
        }
        self.window.setContentSize(size);
    }

    pub fn tab(&self) -> isize {
        return self.tabs.selectedTabViewItemIndex();
    }

    fn selected_scroll(&self) -> Option<Retained<NSScrollView>> {
        let index = usize::try_from(self.tab()).ok()?;
        let controllers = self.tabs.childViewControllers();
        if index >= controllers.count() {
            return None;
        }
        controllers.objectAtIndex(index).view().downcast::<NSScrollView>().ok()
    }

    pub fn scroll_fraction(&self) -> f64 {
        let Some(scroll) = self.selected_scroll() else { return 0.0 };
        let clip = scroll.contentView();
        let extent =
            scroll.documentView().map_or(0.0, |view| (view.frame().size.height - clip.bounds().size.height).max(0.0));
        if extent > 0.0 { (clip.bounds().origin.y / extent).clamp(0.0, 1.0) } else { 0.0 }
    }

    pub fn restore_scroll(&self, fraction: f64) {
        let Some(scroll) = self.selected_scroll() else { return };
        scroll.layoutSubtreeIfNeeded();
        let clip = scroll.contentView();
        let extent =
            scroll.documentView().map_or(0.0, |view| (view.frame().size.height - clip.bounds().size.height).max(0.0));
        clip.scrollToPoint(CGPoint::new(0.0, fraction.clamp(0.0, 1.0) * extent));
        scroll.reflectScrolledClipView(&clip);
    }

    pub fn close(&self) {
        super::storage_ui::cancel_for_parent(&self.window);
        if self.window.isVisible() {
            self.window.close();
        }
    }

    pub fn sync_look(&self, look: &Look) {
        self.mode.setSelectedSegmentBezelColor(Some(&look.colors.accent));
        self.mode.setSelectedSegment(isize::try_from(look.mode).unwrap_or(0));
        for swatch in &self.swatches {
            widgets::alpha(&swatch.ivars().ring, if swatch.ivars().index == look.theme { 1.0 } else { 0.0 });
        }
        let palette = look.palette();
        self.accent.setColor(&palette.accent.color(1.0));
        self.canvas.setColor(&palette.canvas.color(1.0));
        let custom = look.theme == look.custom_index() && !crate::staging_active();
        self.accent.setEnabled(custom);
        self.canvas.setEnabled(custom);
        self.delete_style.setEnabled(look.is_saved(look.theme));
    }

    pub fn sync_storage(&self) {
        self.storage.sync();
        let copy_enabled = crate::app::with(|app| !app.storage_busy()).unwrap_or(false);
        if let Some(copy) = self.switches.iter().find(|control| control.tag() == COPY_ADDED) {
            copy.setEnabled(copy_enabled);
        }
    }

    pub fn sync_runtime(&self) {
        self.updates.sync_offer(self.window.mtm());
        self.persistence.sync();
        self.lock_follow.sync();
    }

    #[allow(clippy::too_many_lines)]
    pub fn sync(&self, values: &Value) {
        let flag = |key: &str| values.get(key).and_then(Value::as_bool).unwrap_or(false);
        let number = |key: &str| values.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        let privacy = values.get("privacy");
        let locks = |key: &str| privacy.and_then(|map| map.get(key)).and_then(Value::as_bool).unwrap_or(false);
        let transition = values.get("transition");
        let kind = transition.and_then(|map| map.get("kind")).and_then(Value::as_str);
        let master = PAUSE_KEYS.iter().any(|key| flag(key));
        let animate = kind != Some("none");
        let rotate = flag("auto_rotate");
        for switch in &self.switches {
            let on = match switch.tag() {
                LOGIN => flag("launch_at_login"),
                OPEN_LIBRARY => flag("open_library_at_launch"),
                DOCK => flag("dock_icon"),
                PAUSE => master,
                FULLSCREEN => flag("pause_when_fullscreen"),
                COVERED => flag("pause_when_maximized"),
                HOT => flag("pause_when_hot"),
                FOCUSED => flag("pause_when_focused"),
                LOW_POWER => flag("pause_when_low_power"),
                WINDOW_TINT => values.pointer("/appearance/tint_window").and_then(Value::as_bool).unwrap_or(true),
                MATURE_RESULTS => flag("workshop_show_mature_results"),
                COPY_ADDED => values.get("copy_added_files").and_then(Value::as_bool).unwrap_or(true),
                OPTIMIZE => flag("optimize_on_import"),
                SOUND => !flag("muted"),
                TRANSITION => animate,
                ROTATE => rotate,
                SHUFFLE => flag("shuffle"),
                LOCK_SCREEN => locks("lock_on_screen_lock"),
                LOCK_DISPLAY => locks("lock_on_display"),
                LOCK_IDLE => locks("lock_on_idle"),
                HIDE_DESKTOP => locks("hide_desktop"),
                LISTEN => values.pointer("/scenes/listen").and_then(Value::as_bool).unwrap_or(false),
                ADAPTIVE_FPS => flag("adaptive_fps"),
                _ => continue,
            };
            switch.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        }
        let language = values.get("language").and_then(Value::as_str);
        let style = STYLES.iter().position(|(_, name)| Some(*name) == kind).or(Some(0));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (rate, release, interval) =
            (number("optimize_fps_limit") as u32, number("stop_after_seconds") as u32, number("rotate_minutes") as u32);
        let scene_rate = values
            .pointer("/scenes/fps_limit")
            .and_then(Value::as_u64)
            .and_then(|rate| u32::try_from(rate).ok())
            .unwrap_or(0);
        let idle_minutes = privacy
            .and_then(|map| map.get("idle_minutes"))
            .and_then(Value::as_u64)
            .and_then(|minutes| u32::try_from(minutes).ok())
            .unwrap_or(0);
        for popup in &self.popups {
            match popup.tag() {
                WALLPAPER_TINT => {
                    let stored = values.pointer("/appearance/wallpaper_tint").and_then(Value::as_str);
                    let index = TINT_OPTIONS.iter().position(|(_, key)| Some(*key) == stored).unwrap_or(0);
                    popup.selectItemAtIndex(isize::try_from(index).unwrap_or(0));
                }
                IDLE_AFTER => show_choice(
                    popup,
                    IDLE_MINUTES.len(),
                    IDLE_MINUTES.iter().position(|(_, value)| *value == idle_minutes),
                    &trf("%ld Minutes", &[Arg::Int(i64::from(idle_minutes))]),
                ),
                LANGUAGE => {
                    show_choice(popup, LANGUAGES.len(), LANGUAGES.iter().position(|(_, code)| *code == language), "?");
                }
                FRAME_RATE => show_choice(
                    popup,
                    FRAME_RATES.len(),
                    FRAME_RATES.iter().position(|value| *value == rate),
                    &frame_rate(rate),
                ),
                SCENE_RATE => {
                    popup.setEnabled(!flag("adaptive_fps"));
                    show_choice(
                        popup,
                        SCENE_FPS.len(),
                        SCENE_FPS.iter().position(|value| *value == scene_rate),
                        &frame_rate(scene_rate),
                    );
                }
                RELEASE => show_choice(
                    popup,
                    RELEASES.len(),
                    RELEASES.iter().position(|(_, value)| *value == release),
                    &trf("After %ld Seconds", &[Arg::Int(i64::from(release))]),
                ),
                STYLE => show_choice(popup, STYLES.len(), style, "Fade"),
                EVERY => show_choice(
                    popup,
                    INTERVALS.len(),
                    INTERVALS.iter().position(|(_, value)| *value == interval && *value > 0),
                    &trf("%ld Minutes", &[Arg::Int(i64::from(interval))]),
                ),
                _ => {}
            }
        }
        for (slider, field) in &self.knobs {
            let value = match slider.tag() {
                VOLUME => values.get("volume").and_then(Value::as_f64).unwrap_or(1.0) * 100.0,
                DURATION => {
                    transition
                        .and_then(|map| map.get("duration"))
                        .and_then(Value::as_f64)
                        .unwrap_or(proto::Transition::DEFAULT_DURATION)
                        * 1000.0
                }
                _ => continue,
            };
            slider.setDoubleValue(value);
            field.show(value.round());
        }
        self.app_rules.sync(values);
        self.toggled(TRANSITION, animate);
        self.toggled(ROTATE, rotate);
        self.toggled(LOCK_IDLE, locks("lock_on_idle"));
    }

    pub fn sync_steam(&self, steam: &Steam) {
        let files = match (steam.files, steam.fetches_files()) {
            (_, Some(_)) => "Downloading…",
            (true, None) => "Ready",
            (false, None) => "Missing",
        };
        self.steam.files.setStringValue(&widgets::ns(files));
        self.steam.get.setHidden(steam.files || steam.fetches_files().is_some());
        let account = steam.account.as_deref().map_or_else(|| widgets::ns("Not signed in"), widgets::raw);
        self.steam.account.setStringValue(&account);
        self.steam.sign_out.setHidden(steam.account.is_none());
    }

    pub fn toggled(&self, tag: isize, on: bool) {
        let group = match tag {
            ROTATE => &self.rotate,
            TRANSITION => &self.transition,
            LOCK_IDLE => &self.idle,
            _ => return,
        };
        for view in group {
            widgets::alpha(view, if on { 1.0 } else { 0.4 });
            if let Some(control) = view.downcast_ref::<objc2_app_kit::NSControl>() {
                control.setEnabled(on);
            }
        }
    }

    pub fn sync_shortcuts(&self, hotkeys: &proto::Hotkeys) {
        for recorder in &self.recorders {
            if let Bind::Action(action) = recorder.ivars().bind.get() {
                recorder.show(hotkeys.get(action));
                let problem = crate::app::with(|app| app.hotkey_failure(action).map(tr)).flatten();
                let tip = problem.map_or_else(|| tr(RECORDER_HINT), |problem| trf("Not active: %@", &[text(problem)]));
                recorder.setToolTip(Some(&widgets::raw(&tip)));
            }
        }
    }

    pub fn slid(&self, tag: isize, value: f64) {
        if let Some((_, field)) = self.knobs.iter().find(|(slider, _)| slider.tag() == tag) {
            field.show(value.round());
        }
    }

    pub fn typed(&self, tag: isize, value: f64) -> f64 {
        let value = if tag == VOLUME { value.clamp(0.0, 100.0) } else { value.clamp(200.0, 3000.0) };
        if let Some((slider, field)) = self.knobs.iter().find(|(slider, _)| slider.tag() == tag) {
            slider.setDoubleValue(value);
            field.show(value);
        }
        return value;
    }

    pub fn custom_colors(&self) -> Option<(Rgb, Rgb)> {
        return Some((Rgb::from_color(&self.accent.color())?, Rgb::from_color(&self.canvas.color())?));
    }
}

fn show_choice(popup: &NSPopUpButton, base: usize, index: Option<usize>, extra: &str) {
    let base = isize::try_from(base).unwrap_or(0);
    while popup.numberOfItems() > base {
        popup.removeItemAtIndex(base);
    }
    if let Some(index) = index.and_then(|index| isize::try_from(index).ok()) {
        popup.selectItemAtIndex(index);
    } else {
        popup.addItemWithTitle(&widgets::ns(extra));
        popup.selectItemAtIndex(base);
    }
}

fn close_on_escape(window: &NSWindow) {
    if let Some(close) = window.standardWindowButton(NSWindowButton::CloseButton) {
        close.setKeyEquivalent(&widgets::ns("\u{1b}"));
    }
}

fn page(mtm: MainThreadMarker, sections: &[&NSView]) -> Retained<NSView> {
    let stack = widgets::stack(mtm, sections, true, 18.0);
    stack.setAlignment(NSLayoutAttribute::Leading);
    stack.setEdgeInsets(widgets::insets(20.0, 24.0, 24.0, 24.0));
    for view in sections {
        view.leadingAnchor().constraintEqualToAnchor_constant(&stack.leadingAnchor(), 24.0).setActive(true);
        view.trailingAnchor().constraintEqualToAnchor_constant(&stack.trailingAnchor(), -24.0).setActive(true);
    }
    stack.widthAnchor().constraintEqualToConstant(WIDTH).setActive(true);
    let container = widgets::Flipped::new(mtm);
    container.addSubview(&stack);
    stack.setTranslatesAutoresizingMaskIntoConstraints(false);
    stack.topAnchor().constraintEqualToAnchor(&container.topAnchor()).setActive(true);
    stack.leadingAnchor().constraintEqualToAnchor(&container.leadingAnchor()).setActive(true);
    stack.trailingAnchor().constraintEqualToAnchor(&container.trailingAnchor()).setActive(true);
    stack.bottomAnchor().constraintLessThanOrEqualToAnchor(&container.bottomAnchor()).setActive(true);
    return Retained::into_super(container);
}

define_class!(
    // macOS 26 fades what scrolls away under a toolbar. A page starts below it, and still the fade covered its top.
    #[unsafe(super(widgets::OverlayScroll, NSScrollView, NSView))]
    #[thread_kind = MainThreadOnly]
    struct PageScroll;

    impl PageScroll {
        #[unsafe(method(didAddSubview:))]
        fn did_add_subview(&self, view: &NSView) {
            let () = unsafe { msg_send![super(self), didAddSubview: view] };
            if view.class().name().to_string_lossy().contains("NSScrollPocket") {
                view.setHidden(true);
            }
        }
    }
);

fn scrolling(mtm: MainThreadMarker, page: &NSView) -> Retained<NSView> {
    let scroll = PageScroll::alloc(mtm).set_ivars(());
    let scroll: Retained<PageScroll> = unsafe { msg_send![super(scroll), init] };
    scroll.setDrawsBackground(false);
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setScrollerStyle(NSScrollerStyle::Overlay);
    page.setTranslatesAutoresizingMaskIntoConstraints(false);
    scroll.setDocumentView(Some(page));
    let clip = scroll.contentView();
    page.leadingAnchor().constraintEqualToAnchor(&clip.leadingAnchor()).setActive(true);
    page.trailingAnchor().constraintEqualToAnchor(&clip.trailingAnchor()).setActive(true);
    page.topAnchor().constraintEqualToAnchor(&clip.topAnchor()).setActive(true);
    page.heightAnchor().constraintGreaterThanOrEqualToAnchor(&clip.heightAnchor()).setActive(true);
    // Lowest priority: anything higher squeezes the padding of the page's stack views on pages that scroll.
    let fill = page.heightAnchor().constraintEqualToAnchor(&clip.heightAnchor());
    fill.setPriority(1.0);
    fill.setActive(true);
    return Retained::into_super(Retained::into_super(Retained::into_super(scroll)));
}

fn form(mtm: MainThreadMarker, title: &str, rows: &[Retained<NSView>]) -> Retained<NSView> {
    let mut views: Vec<Retained<NSView>> = Vec::new();
    for (position, row) in rows.iter().enumerate() {
        if position > 0 {
            let line = widgets::card(mtm, &NSColor::separatorColor(), 0.0);
            line.heightAnchor().constraintEqualToConstant(0.5).setActive(true);
            views.push(Retained::into_super(line));
        }
        views.push(row.clone());
    }
    let refs: Vec<&NSView> = views.iter().map(|view| &**view).collect();
    let body = widgets::stack(mtm, &refs, true, 0.0);
    for view in &refs {
        view.leadingAnchor().constraintEqualToAnchor_constant(&body.leadingAnchor(), 0.0).setActive(true);
        view.trailingAnchor().constraintEqualToAnchor(&body.trailingAnchor()).setActive(true);
    }
    let card = widgets::surface(mtm, &body, CARD_RADIUS, &NSColor::quaternarySystemFillColor(), None);
    let header = widgets::label(mtm, title, 13.0, &Weight::Semibold, &NSColor::labelColor());
    let section = widgets::stack(mtm, &[&header, &card], true, 8.0);
    section.setAlignment(NSLayoutAttribute::Leading);
    card.leadingAnchor().constraintEqualToAnchor(&section.leadingAnchor()).setActive(true);
    card.trailingAnchor().constraintEqualToAnchor(&section.trailingAnchor()).setActive(true);
    header.leadingAnchor().constraintEqualToAnchor_constant(&section.leadingAnchor(), 2.0).setActive(true);
    return widgets::view(&section);
}

fn line(mtm: MainThreadMarker, title: &str, note: Option<&str>, control: &NSView) -> Retained<NSView> {
    let name = widgets::label(mtm, title, 13.0, &Weight::Regular, &NSColor::labelColor());
    name.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
    name.setMaximumNumberOfLines(0);
    name.setContentCompressionResistancePriority_forOrientation(999.0, NSLayoutConstraintOrientation::Vertical);
    name.setPreferredMaxLayoutWidth(260.0);
    let text: Retained<NSView> = match note {
        Some(note) => {
            let hint = widgets::label(mtm, note, 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
            hint.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
            hint.setMaximumNumberOfLines(0);
            hint.setContentCompressionResistancePriority_forOrientation(999.0, NSLayoutConstraintOrientation::Vertical);
            hint.setPreferredMaxLayoutWidth(260.0);
            hint.setToolTip(Some(&widgets::ns(note)));
            let stack = widgets::stack(mtm, &[&name, &hint], true, 2.0);
            stack.setAlignment(NSLayoutAttribute::Leading);
            keep_padding(&stack);
            widgets::view(&stack)
        }
        None => widgets::view(&name),
    };
    let gap = widgets::spacer(mtm);
    let row = widgets::stack(mtm, &[&text, &gap, control], false, 12.0);
    row.setEdgeInsets(widgets::insets(6.0, 12.0, 6.0, 12.0));
    keep_padding(&row);
    row.heightAnchor().constraintGreaterThanOrEqualToConstant(if note.is_some() { 50.0 } else { 40.0 }).setActive(true);
    return widgets::view(&row);
}

// A row's top and bottom padding only holds at its hugging priority, which the page's stacks share by default.
fn keep_padding(row: &NSStackView) {
    row.setHuggingPriority_forOrientation(999.0, NSLayoutConstraintOrientation::Vertical);
}

fn switch(mtm: MainThreadMarker, tag: isize, target: &AnyObject) -> Retained<NSSwitch> {
    let control = NSSwitch::new(mtm);
    control.setControlSize(NSControlSize::Small);
    control.setTag(tag);
    unsafe {
        control.setTarget(Some(target));
        control.setAction(Some(sel!(toggle:)));
    }
    return control;
}

fn choice(mtm: MainThreadMarker, items: &[&str], tag: isize, target: &AnyObject) -> Retained<NSPopUpButton> {
    let popup = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
    if let Some(menu) = popup.menu() {
        menu.setAutoenablesItems(false);
    }
    let titles: Vec<Retained<NSString>> = items.iter().map(|title| widgets::ns(title)).collect();
    popup.addItemsWithTitles(&NSArray::from_retained_slice(&titles));
    popup.setTag(tag);
    unsafe {
        popup.setTarget(Some(target));
        popup.setAction(Some(sel!(choose:)));
    }
    return popup;
}

fn milliseconds(value: f64) -> String {
    format!("{value:.0} {}", tr("ms"))
}

fn knob(mtm: MainThreadMarker, value: f64, min: f64, max: f64, tag: isize, target: &AnyObject) -> Knob {
    let action: Sel = sel!(settingSlide:);
    let slider = unsafe {
        NSSlider::sliderWithValue_minValue_maxValue_target_action(value, min, max, Some(target), Some(action), mtm)
    };
    slider.setControlSize(NSControlSize::Small);
    slider.setTag(tag);
    slider.widthAnchor().constraintEqualToConstant(150.0).setActive(true);
    let (step, format): (f64, fn(f64) -> String) =
        if tag == DURATION { (50.0, milliseconds) } else { (5.0, |value| format!("{value:.0}%")) };
    let parse: fn(&str) -> Option<f64> = if tag == DURATION {
        |s| super::inspector::input::number(s, "ms").or_else(|| super::inspector::input::number(s, &tr("ms")))
    } else {
        |s| super::inspector::input::number(s, "%")
    };
    let field = NumberField::new(mtm, Units { step, format, parse }, tag, 62.0, sel!(settingTyped:), target);
    field.show(value);
    return (slider, field);
}

fn pair(mtm: MainThreadMarker, knob: &Knob) -> Retained<NSView> {
    return widgets::view(&widgets::stack(mtm, &[&knob.0, &knob.1], false, 8.0));
}

fn updates_form(mtm: MainThreadMarker, target: &AnyObject) -> (Retained<NSView>, UpdateRows) {
    let preferences = super::updates::Preferences::read(mtm);
    let title = super::updates::check_title(mtm, "Check Now…");
    let check = widgets::compact(mtm, title, Some(sel!(checkForUpdates:)), Some(target));
    check.setEnabled(preferences.available);
    let automatic = NSSwitch::new(mtm);
    automatic.setControlSize(NSControlSize::Small);
    automatic.setToolTip(Some(&widgets::ns("Automatically Check for Updates")));
    unsafe {
        automatic.setTarget(Some(target));
        automatic.setAction(Some(sel!(automaticUpdateChecks:)));
    }
    preferences.apply(&automatic);
    let note =
        if preferences.available { "Install updates only after confirmation." } else { crate::updater::unavailable() };
    let rows = [
        line(mtm, "Check for Updates", Some(note), &check),
        line(mtm, "Automatically Check for Updates", Some("Check in the background without installing."), &automatic),
    ];
    let card = form(mtm, "Software Updates", &rows);
    return (card, UpdateRows { check, automatic });
}

fn general(mtm: MainThreadMarker, location: &str, target: &AnyObject) -> General {
    let login = switch(mtm, LOGIN, target);
    login.setEnabled(!crate::staging_active());
    let open_library = switch(mtm, OPEN_LIBRARY, target);
    let dock = switch(mtm, DOCK, target);
    let language = choice(mtm, &LANGUAGES.map(|(title, _)| title), LANGUAGE, target);
    let startup = form(
        mtm,
        "Startup",
        &[
            line(mtm, "Open at Login", None, &login),
            line(mtm, "Open Library at Launch", Some("Not when LiveWall starts at login"), &open_library),
            line(
                mtm,
                "Show in Dock",
                Some("Off: LiveWall stays in the menu bar only, also while the library is open"),
                &dock,
            ),
            line(mtm, "Language", None, &language),
        ],
    );
    let storage = super::storage_ui::Rows::new(mtm, location, target);
    let persistence = PersistenceRows::new(mtm, target);
    let copy_added = switch(mtm, COPY_ADDED, target);
    unsafe {
        copy_added.setAction(Some(sel!(copyAddedFiles:)));
    }
    copy_added.setToolTip(Some(&widgets::ns(
        "Off: new images, GIFs and videos stay where they are, and LiveWall only links to them. Turn copying on to add scenes and web pages or to use private folders. Downloads are always kept by LiveWall.",
    )));
    let optimize = switch(mtm, OPTIMIZE, target);
    let frame_rate = choice(mtm, &FRAME_RATES.map(frame_rate).each_ref().map(String::as_str), FRAME_RATE, target);
    let library = form(
        mtm,
        "Library",
        &[
            line(mtm, "Location", None, &storage.location_control(mtm)),
            storage.status_view(mtm),
            persistence.row(mtm),
            line(
                mtm,
                "Copy Added Files into Library",
                Some("Off: LiveWall links to images, GIFs and videos instead of copying them."),
                &copy_added,
            ),
            line(mtm, "Optimize on Import", Some("Convert videos that need it for smooth playback"), &optimize),
            line(mtm, "Frame Rate Limit", None, &frame_rate),
        ],
    );
    let (updates_card, updates) = updates_form(mtm, target);
    return General {
        page: page(mtm, &[&startup, &updates_card, &library]),
        updates,
        storage,
        persistence,
        switches: vec![login, open_library, dock, optimize, copy_added],
        popups: vec![language, frame_rate],
    };
}

type PausePage = (Retained<NSView>, Retained<rule_editor::Editor>, Vec<Retained<NSSwitch>>, Retained<NSPopUpButton>);

fn pause_rules(mtm: MainThreadMarker, target: &AnyObject) -> PausePage {
    let master = switch(mtm, PAUSE, target);
    let fullscreen = switch(mtm, FULLSCREEN, target);
    let covered = switch(mtm, COVERED, target);
    let hot = switch(mtm, HOT, target);
    let focused = switch(mtm, FOCUSED, target);
    let low_power = switch(mtm, LOW_POWER, target);
    focused.setToolTip(Some(&widgets::ns("When Another App Is Focused")));
    low_power.setToolTip(Some(&widgets::ns("When Low Power Mode Is On")));
    let release = choice(mtm, &RELEASES.map(|(title, _)| title), RELEASE, target);
    let power = form(
        mtm,
        "Pause Playback",
        &[
            line(mtm, "Pause Automatically", Some("For all apps. Rules for single apps are below."), &master),
            line(mtm, "When an App Is Full Screen", None, &fullscreen),
            line(mtm, "When the Desktop Is Covered", Some("Uses more battery to keep track of windows"), &covered),
            line(mtm, "When Another App Is Focused", Some("Except Finder and LiveWall."), &focused),
            line(mtm, "When Low Power Mode Is On", None, &low_power),
            line(mtm, "When the Mac Gets Hot", None, &hot),
            line(mtm, "Free Memory When Paused", Some("Swaps a paused video for a still frame"), &release),
        ],
    );
    let editor = rule_editor::Editor::new(mtm);
    let apps = editor.section();
    let hint = widgets::label(
        mtm,
        "Screen lock and display sleep still stop playback.",
        11.0,
        &Weight::Regular,
        &NSColor::secondaryLabelColor(),
    );
    (page(mtm, &[&power, &apps, &hint]), editor, vec![master, fullscreen, covered, hot, focused, low_power], release)
}

type PlaybackPage = (
    Retained<NSView>,
    Vec<Retained<NSView>>,
    Vec<Retained<NSView>>,
    Vec<Knob>,
    Vec<Retained<NSSwitch>>,
    Vec<Retained<NSPopUpButton>>,
);

type ScenesCard = (
    Retained<NSView>,
    Retained<NSView>,
    SteamRows,
    Retained<NSPopUpButton>,
    Retained<NSSwitch>,
    Retained<NSSwitch>,
    Retained<NSSwitch>,
);

fn scenes(mtm: MainThreadMarker, target: &AnyObject) -> ScenesCard {
    let status = || {
        let label = widgets::label(mtm, "", 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
        label.widthAnchor().constraintLessThanOrEqualToConstant(160.0).setActive(true);
        return label;
    };
    let rate = choice(mtm, &SCENE_FPS.map(frame_rate).each_ref().map(String::as_str), SCENE_RATE, target);
    let listen = switch(mtm, LISTEN, target);
    let adaptive = switch(mtm, ADAPTIVE_FPS, target);
    let mature = switch(mtm, MATURE_RESULTS, target);
    mature.setToolTip(Some(&widgets::ns("Show Mature Workshop Results")));
    let (files, account) = (status(), status());
    let get = widgets::compact(mtm, "Download", Some(sel!(sceneFiles:)), Some(target));
    let choose = widgets::compact(mtm, "Choose Folder…", Some(sel!(chooseSceneFiles:)), Some(target));
    let sign_out = widgets::compact(mtm, "Sign Out", Some(sel!(steamSignOut:)), Some(target));
    let files_row = widgets::stack(mtm, &[&files, &get, &choose], false, 8.0);
    let account_row = widgets::stack(mtm, &[&account, &sign_out], false, 8.0);
    let scene_card = form(
        mtm,
        "Wallpaper Engine Scenes",
        &[
            line(
                mtm,
                "Adaptive Frame Rate",
                Some("Scenes, web and GIF: 30 on battery, 60 on AC. Videos unchanged."),
                &adaptive,
            ),
            line(mtm, "Frame Rate", Some("Higher is smoother and uses more energy"), &rate),
            line(mtm, "React to Sound", Some("Visualizers move to what your Mac plays"), &listen),
            line(mtm, "Scene Files", Some("Shared shaders and textures"), &files_row),
        ],
    );
    let workshop = form(
        mtm,
        "Steam Workshop",
        &[
            line(mtm, "Steam Account", Some("Used to download from the Workshop"), &account_row),
            line(mtm, "Show Mature Workshop Results", Some("Off by default. Applies to Workshop searches."), &mature),
        ],
    );
    (scene_card, workshop, SteamRows { files, get, account, sign_out }, rate, listen, adaptive, mature)
}

fn playback(mtm: MainThreadMarker, scenes: &NSView, workshop: &NSView, target: &AnyObject) -> PlaybackPage {
    let volume = knob(mtm, 100.0, 0.0, 100.0, VOLUME, target);
    let sound = switch(mtm, SOUND, target);
    let sound_card = form(
        mtm,
        "Sound",
        &[line(mtm, "Play Wallpaper Sound", None, &sound), line(mtm, "Default Volume", None, &pair(mtm, &volume))],
    );
    let animate = switch(mtm, TRANSITION, target);
    let style = choice(mtm, &STYLES.map(|(title, _)| title), STYLE, target);
    let length = knob(mtm, 1000.0, 200.0, 3000.0, DURATION, target);
    let transition_group = vec![widgets::view(&style), widgets::view(&length.0), widgets::view(&length.1)];
    let transitions = form(
        mtm,
        "Transitions",
        &[
            line(mtm, "Animate Wallpaper Changes", None, &animate),
            line(mtm, "Style", None, &style),
            line(mtm, "Duration", None, &pair(mtm, &length)),
        ],
    );
    let every = choice(mtm, &INTERVALS.map(|(title, _)| title), EVERY, target);
    let shuffle = switch(mtm, SHUFFLE, target);
    let rotate = switch(mtm, ROTATE, target);
    let rotate_group = vec![widgets::view(&every), widgets::view(&shuffle)];
    let rotation = form(
        mtm,
        "Rotation",
        &[
            line(mtm, "Change Wallpaper", Some("For desktops without an assigned playlist"), &rotate),
            line(mtm, "Every", None, &every),
            line(mtm, "Shuffle", None, &shuffle),
        ],
    );
    return (
        page(mtm, &[&sound_card, &transitions, &rotation, scenes, workshop]),
        rotate_group,
        transition_group,
        vec![volume, length],
        vec![sound, animate, shuffle, rotate],
        vec![style, every],
    );
}

fn shortcuts(mtm: MainThreadMarker, target: &AnyObject) -> (Retained<NSView>, Vec<Retained<RecorderView>>) {
    let recorders: Vec<Retained<RecorderView>> =
        HotkeyAction::ALL.iter().map(|action| RecorderView::new(mtm, Bind::Action(*action))).collect();
    let rows: Vec<Retained<NSView>> = HotkeyAction::ALL
        .iter()
        .zip(&recorders)
        .map(|(action, recorder)| line(mtm, action_title(*action), None, recorder))
        .collect();
    let global = form(mtm, "Global", &rows);
    let restore = widgets::compact(mtm, "Restore Defaults", Some(sel!(restoreShortcuts:)), Some(target));
    let hint = widgets::label(
        mtm,
        "Work in any app, on the current desktop.",
        11.0,
        &Weight::Regular,
        &NSColor::secondaryLabelColor(),
    );
    let gap = widgets::spacer(mtm);
    let footer = widgets::view(&widgets::stack(mtm, &[&hint, &gap, &restore], false, 8.0));
    let keys = |text: &str| widgets::label(mtm, text, 12.0, &Weight::Medium, &NSColor::secondaryLabelColor());
    let library = form(
        mtm,
        "In the Library",
        &[
            line(mtm, "Set on Desktop", None, &keys("1 – 9")),
            line(mtm, "Set on All Desktops of the Primary Display", None, &keys("`")),
        ],
    );
    return (page(mtm, &[&global, &footer, &library]), recorders);
}

fn locking(mtm: MainThreadMarker, target: &AnyObject) -> Locking {
    let follow = LockFollowRows::new(mtm, target);
    let lock_screen = form(mtm, "Lock Screen", &[follow.row(mtm)]);
    let screen = switch(mtm, LOCK_SCREEN, target);
    let display = switch(mtm, LOCK_DISPLAY, target);
    let idle = switch(mtm, LOCK_IDLE, target);
    let after = choice(mtm, &IDLE_MINUTES.map(|(title, _)| title), IDLE_AFTER, target);
    let automatic = form(
        mtm,
        "Lock Automatically",
        &[
            line(mtm, "Screen Locks or Sleeps", Some("Includes the screen saver"), &screen),
            line(mtm, "External Display Connects", Some("Includes AirPlay and mirroring"), &display),
            line(mtm, "After Inactivity", None, &idle),
            line(mtm, "Inactive For", None, &after),
        ],
    );
    let hide = switch(mtm, HIDE_DESKTOP, target);
    let desktop = form(
        mtm,
        "While Locked",
        &[line(
            mtm,
            "Take Private Wallpapers off the Desktop",
            Some(
                "Off: private wallpapers can stay on the desktop. LiveWall hides them only in its library and in the menu bar.",
            ),
            &hide,
        )],
    );
    let hint = widgets::label(
        mtm,
        "Always locked at launch and quit. Unlocking needs Touch ID or your password.",
        11.0,
        &Weight::Regular,
        &NSColor::secondaryLabelColor(),
    );
    return Locking {
        page: page(mtm, &[&lock_screen, &automatic, &desktop, &hint]),
        follow,
        idle: vec![widgets::view(&after)],
        switches: vec![screen, display, idle, hide],
        popups: vec![after],
    };
}

type AppearancePage = (
    Retained<NSView>,
    Retained<NSSegmentedControl>,
    Vec<Retained<SwatchView>>,
    Retained<NSColorWell>,
    Retained<NSColorWell>,
    Retained<objc2_app_kit::NSButton>,
    Retained<NSPopUpButton>,
    Retained<NSSwitch>,
);

const STYLES_PER_ROW: usize = 7;

fn appearance(mtm: MainThreadMarker, look: &Look, target: &AnyObject) -> AppearancePage {
    let labels: Vec<Retained<NSString>> = Look::MODES.iter().map(|title| widgets::ns(title)).collect();
    let mode = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &NSArray::from_retained_slice(&labels),
            NSSegmentSwitchTracking::SelectOne,
            Some(target),
            Some(sel!(mode:)),
            mtm,
        )
    };
    let swatches: Vec<Retained<SwatchView>> = look
        .themes
        .iter()
        .enumerate()
        .map(|(index, (name, palette))| swatch(mtm, index, name, &Theme::new(*palette)))
        .collect();
    let swatch_row = |indices: &[usize]| {
        let refs: Vec<&NSView> = indices.iter().filter_map(|index| swatches.get(*index)).map(|view| &***view).collect();
        let row = widgets::stack(mtm, &refs, false, 14.0);
        row.setEdgeInsets(widgets::insets(14.0, 12.0, 12.0, 12.0));
        keep_padding(&row);
        return widgets::view(&row);
    };
    let mut built_in: Vec<usize> = (0..look.themes.len()).filter(|index| !look.is_saved(*index)).collect();
    built_in.sort_by_key(|index| *index == look.custom_index());
    let row = swatch_row(&built_in);
    let saved: Vec<usize> = (0..look.themes.len()).filter(|index| look.is_saved(*index)).collect();
    let mut style_rows: Vec<Retained<NSView>> = saved.chunks(STYLES_PER_ROW).map(swatch_row).collect();
    if style_rows.is_empty() {
        let empty = widgets::label(
            mtm,
            "Save the Custom colors as a style, or import a .livewall-style file.",
            11.0,
            &Weight::Regular,
            &NSColor::secondaryLabelColor(),
        );
        let holder = widgets::stack(mtm, &[&empty], false, 0.0);
        holder.setEdgeInsets(widgets::insets(12.0, 12.0, 12.0, 12.0));
        keep_padding(&holder);
        style_rows.push(widgets::view(&holder));
    }
    let save = widgets::compact(mtm, "Save as Style…", Some(sel!(saveStyle:)), Some(target));
    let import = widgets::compact(mtm, "Import…", Some(sel!(importStyle:)), Some(target));
    let export = widgets::compact(mtm, "Export…", Some(sel!(exportStyle:)), Some(target));
    let delete = widgets::compact(mtm, "Delete Style", Some(sel!(deleteStyle:)), Some(target));
    let gap = widgets::spacer(mtm);
    let tools = widgets::stack(mtm, &[&save, &import, &export, &gap, &delete], false, 8.0);
    tools.setEdgeInsets(widgets::insets(8.0, 12.0, 8.0, 12.0));
    keep_padding(&tools);
    style_rows.push(widgets::view(&tools));
    mode.setSelectedSegmentBezelColor(Some(&look.colors.accent));
    let well = |tag: isize| {
        let well = NSColorWell::colorWellWithStyle(NSColorWellStyle::Minimal, mtm);
        well.setSupportsAlpha(false);
        well.setTag(tag);
        unsafe {
            well.setTarget(Some(target));
            well.setAction(Some(sel!(customColor:)));
        }
        well.widthAnchor().constraintEqualToConstant(44.0).setActive(true);
        return well;
    };
    let accent = well(ACCENT);
    let canvas = well(CANVAS);
    let tint = choice(mtm, &TINT_OPTIONS.map(|(title, _)| title), WALLPAPER_TINT, target);
    let window_tint = switch(mtm, WINDOW_TINT, target);
    window_tint.setToolTip(Some(&widgets::ns("Tint Library Window")));
    let window = form(
        mtm,
        "Appearance",
        &[
            line(mtm, "Mode", None, &mode),
            line(
                mtm,
                "Tint Library Window",
                Some("Uses colors of the active wallpaper behind the library."),
                &window_tint,
            ),
            line(mtm, "Live Wallpaper Tint", Some("On the desktop and in the large preview"), &tint),
        ],
    );
    let theme = form(
        mtm,
        "Theme",
        &[
            row,
            line(mtm, "Accent", Some("Selection, buttons and sliders"), &accent),
            line(mtm, "Canvas", Some("Background of the library"), &canvas),
        ],
    );
    let mine = form(mtm, "My Styles", &style_rows);
    return (page(mtm, &[&window, &theme, &mine]), mode, swatches, accent, canvas, delete, tint, window_tint);
}

fn swatch(mtm: MainThreadMarker, index: usize, name: &str, theme: &Theme) -> Retained<SwatchView> {
    let size = 30.0;
    let ring = NSView::new(mtm);
    ring.setWantsLayer(true);
    if let Some(layer) = ring.layer() {
        layer.setCornerRadius(size / 2.0 + 4.0);
        layer.setBorderWidth(2.5);
        widgets::border(mtm, &layer, &theme.accent);
    }
    let dot = NSView::new(mtm);
    dot.setWantsLayer(true);
    if let Some(layer) = dot.layer() {
        layer.setCornerRadius(size / 2.0);
        widgets::fill(mtm, &layer, &theme.accent);
        layer.setBorderWidth(4.0);
        widgets::border(mtm, &layer, &theme.canvas);
    }
    let caption = widgets::label(mtm, name, 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
    caption.setAlignment(NSTextAlignment::Center);
    let this = SwatchView::alloc(mtm).set_ivars(SwatchIvars { index, ring: ring.clone() });
    let this: Retained<SwatchView> = unsafe { msg_send![super(this), init] };
    for view in [&*ring, &*dot, &**caption] {
        this.addSubview(view);
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        view.centerXAnchor().constraintEqualToAnchor(&this.centerXAnchor()).setActive(true);
    }
    ring.widthAnchor().constraintEqualToConstant(size + 8.0).setActive(true);
    ring.heightAnchor().constraintEqualToConstant(size + 8.0).setActive(true);
    ring.topAnchor().constraintEqualToAnchor(&this.topAnchor()).setActive(true);
    dot.widthAnchor().constraintEqualToConstant(size).setActive(true);
    dot.heightAnchor().constraintEqualToConstant(size).setActive(true);
    dot.centerYAnchor().constraintEqualToAnchor(&ring.centerYAnchor()).setActive(true);
    caption.topAnchor().constraintEqualToAnchor_constant(&ring.bottomAnchor(), 4.0).setActive(true);
    caption.bottomAnchor().constraintEqualToAnchor(&this.bottomAnchor()).setActive(true);
    this.widthAnchor().constraintEqualToConstant(54.0).setActive(true);
    return this;
}

#[cfg(test)]
mod tint_tests {
    use super::*;

    #[test]
    fn new_controls_patch_independent_live_settings() {
        for on in [true, false] {
            for (tag, expected) in [
                (FOCUSED, json!({"pause_when_focused":on})),
                (LOW_POWER, json!({"pause_when_low_power":on})),
                (WINDOW_TINT, json!({"appearance":{"tint_window":on}})),
                (MATURE_RESULTS, json!({"workshop_show_mature_results":on})),
                (COPY_ADDED, json!({"copy_added_files":on})),
            ] {
                let Some(Change::Patch(patch)) = change(tag, &Input::Flag(on)) else { panic!("missing setting patch") };
                assert_eq!(patch, expected);
            }
        }
    }

    #[test]
    fn pause_preset_includes_low_power_but_focus_is_independent_on_enable() {
        let Some(Change::Patch(on)) = change(PAUSE, &Input::Flag(true)) else { panic!("missing on patch") };
        assert_eq!(on.get("pause_when_low_power"), Some(&json!(true)));
        assert!(on.get("pause_when_focused").is_none());
        assert!(on.get("app_rules").is_none());
        let Some(Change::Patch(off)) = change(PAUSE, &Input::Flag(false)) else { panic!("missing off patch") };
        assert!(PAUSE_KEYS.iter().all(|key| off.get(*key) == Some(&json!(false))));
        assert!(off.get("app_rules").is_none());
    }

    #[test]
    fn transition_picker_covers_all_supported_animated_styles() {
        let all: Vec<_> = proto::TransitionKind::ALL
            .iter()
            .copied()
            .filter(|kind| *kind != proto::TransitionKind::None)
            .map(proto::TransitionKind::as_str)
            .collect();
        assert_eq!(all.len(), STYLES.len());
        for (index, (_, key)) in STYLES.iter().enumerate() {
            assert!(all.contains(key));
            let Some(Change::Patch(patch)) = change(STYLE, &Input::Index(index)) else {
                panic!("missing transition patch")
            };
            assert_eq!(patch, json!({"transition":{"kind":key}}));
        }
    }

    #[test]
    fn adaptive_frame_rate_toggle_patches_the_live_setting() {
        for on in [true, false] {
            let Some(Change::Patch(value)) = change(ADAPTIVE_FPS, &Input::Flag(on)) else {
                panic!("missing adaptive FPS patch");
            };
            assert_eq!(value, json!({ "adaptive_fps": on }));
        }
    }

    #[test]
    fn wallpaper_picker_maps_only_real_options_to_persistent_patches() {
        for (index, (_, key)) in TINT_OPTIONS.iter().enumerate() {
            let Some(Change::Patch(value)) = change(WALLPAPER_TINT, &Input::Index(index)) else {
                panic!("missing tint patch for {index}");
            };
            assert_eq!(value, json!({ "appearance": { "wallpaper_tint": key } }));
        }
        assert!(change(WALLPAPER_TINT, &Input::Index(TINT_OPTIONS.len())).is_none());
    }
}
