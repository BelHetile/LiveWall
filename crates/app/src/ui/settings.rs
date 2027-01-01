use std::cell::RefCell;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSButton, NSControl, NSPopUpButton, NSSlider, NSTabViewController, NSTextField, NSWindow,
};
use objc2_core_foundation::CGFloat;
use objc2_foundation::{NSObject, NSObjectProtocol};
use proto::Request;
use serde_json::{Value, json};

use crate::app;
use crate::i18n;
use crate::model::AppearanceMode;
use crate::ui::controls::{self, dragging};
use crate::ui::recorder::Recorder;
use crate::ui::workshop::Command;
use crate::ui::{submit, windows};

pub(super) mod form;
mod pages;
mod scenes;
mod sync;

pub(crate) use self::scenes::shop_changed;
pub(super) use self::sync::{pick, sync};

const INSET: CGFloat = 20.0;
const SECTION_GAP: CGFloat = 14.0;
const NOTE_WIDTH: CGFloat = 300.0;
const CHECKBOX_INDENT: CGFloat = 20.0;
const LOGIN: isize = 1;
const OPEN_LIBRARY: isize = 2;
const PAUSE: isize = 3;
const FULLSCREEN: isize = 4;
const COVERED: isize = 5;
const HOT: isize = 6;
const RELEASE: isize = 7;
const OPTIMIZE: isize = 8;
const FRAME_RATE: isize = 9;
const SOUND: isize = 10;
const VOLUME: isize = 11;
const TRANSITION: isize = 12;
const STYLE: isize = 13;
const DURATION: isize = 14;
const LOCK_SCREEN: isize = 18;
const LOCK_IDLE: isize = 19;
const IDLE_AFTER: isize = 20;
const HIDE_DESKTOP: isize = 21;
const APPEARANCE: isize = 22;
const LISTEN: isize = 23;
const SCENE_RATE: isize = 24;

const MODES: [(AppearanceMode, &str, &str); 3] = [
    (AppearanceMode::System, "system", i18n::key("System")),
    (AppearanceMode::Light, "light", i18n::key("Light")),
    (AppearanceMode::Dark, "dark", i18n::key("Dark")),
];
const FRAME_RATES: [u32; 6] = [24, 30, 48, 60, 90, 120];
const SCENE_RATES: [u32; 4] = [15, 30, 60, 120];
const RELEASES: [(&str, u32); 5] = [
    (i18n::key("Never"), 0),
    (i18n::key("After 15 Seconds"), 15),
    (i18n::key("After 30 Seconds"), 30),
    (i18n::key("After 1 Minute"), 60),
    (i18n::key("After 5 Minutes"), 300),
];
pub(super) const STYLES: [(&str, &str); 4] = [
    (i18n::key("Fade"), "fade"),
    (i18n::key("Wipe"), "wipe"),
    (i18n::key("Grow"), "grow"),
    (i18n::key("Wave"), "wave"),
];
const IDLE_MINUTES: [(&str, u32); 5] = [
    (i18n::key("1 Minute"), 1),
    (i18n::key("5 Minutes"), 5),
    (i18n::key("15 Minutes"), 15),
    (i18n::key("30 Minutes"), 30),
    (i18n::key("1 Hour"), 60),
];
const PAUSE_KEYS: [&str; 3] = [
    "pause_when_fullscreen",
    "pause_when_maximized",
    "pause_when_hot",
];
const CHECKS: [(isize, &[&str], bool); 10] = [
    (OPEN_LIBRARY, &["open_library_at_launch"], false),
    (FULLSCREEN, &["pause_when_fullscreen"], false),
    (COVERED, &["pause_when_maximized"], false),
    (HOT, &["pause_when_hot"], false),
    (OPTIMIZE, &["optimize_on_import"], false),
    (SOUND, &["muted"], true),
    (LOCK_SCREEN, &["privacy", "lock_on_screen_lock"], false),
    (LOCK_IDLE, &["privacy", "lock_on_idle"], false),
    (HIDE_DESKTOP, &["privacy", "hide_desktop"], false),
    (LISTEN, &["scenes", "listen"], false),
];

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct SettingsTarget;

    unsafe impl NSObjectProtocol for SettingsTarget {}

    impl SettingsTarget {
        #[unsafe(method(toggle:))]
        fn toggle(&self, sender: &NSButton) {
            flag(sender.tag(), controls::is_on(sender));
        }

        #[unsafe(method(choose:))]
        fn choose(&self, sender: &NSPopUpButton) {
            choose(self.mtm(), sender.tag(), usize::try_from(sender.indexOfSelectedItem()).unwrap_or(0));
        }

        #[unsafe(method(slide:))]
        fn slide(&self, sender: &NSSlider) {
            let tag = sender.tag();
            let value = sender.doubleValue().round();
            with_panel(|panel| panel.show_value(tag, value));
            if !dragging(self.mtm()) {
                number(tag, value);
            }
        }

        #[unsafe(method(typed:))]
        fn typed(&self, sender: &NSTextField) {
            let tag = sender.tag();
            let value = if tag == VOLUME { sender.doubleValue().clamp(0.0, 100.0) } else { sender.doubleValue().clamp(200.0, 3000.0) };
            with_panel(|panel| panel.show_value(tag, value));
            number(tag, value);
        }

        #[unsafe(method(restoreShortcuts:))]
        fn restore_shortcuts(&self, _sender: Option<&AnyObject>) {
            app::with(app::App::restore_hotkeys);
            sync();
        }

        #[unsafe(method(downloadSceneFiles:))]
        fn download_scene_files(&self, _sender: Option<&AnyObject>) {
            scenes::download();
        }

        #[unsafe(method(chooseSceneFiles:))]
        fn choose_scene_files(&self, _sender: Option<&AnyObject>) {
            scenes::choose(self.mtm());
        }

        #[unsafe(method(signOutOfSteam:))]
        fn sign_out_of_steam(&self, _sender: Option<&AnyObject>) {
            scenes::command(Command::SignOut);
        }
    }
);

struct Panel {
    window: Retained<NSWindow>,
    checks: Vec<Retained<NSButton>>,
    popups: Vec<Retained<NSPopUpButton>>,
    knobs: Vec<(Retained<NSSlider>, Retained<NSTextField>)>,
    groups: Vec<(isize, Vec<Retained<NSControl>>)>,
    recorders: Vec<Retained<Recorder>>,
    scenes: scenes::Scenes,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
    static TARGET: RefCell<Option<Retained<SettingsTarget>>> = const { RefCell::new(None) };
}

fn with_panel(body: impl FnOnce(&Panel)) {
    PANEL.with(|panel| {
        if let Ok(panel) = panel.try_borrow()
            && let Some(panel) = panel.as_ref()
        {
            body(panel);
        }
    });
}

pub(super) fn window() -> Option<Retained<NSWindow>> {
    return PANEL.with(|panel| {
        return panel
            .try_borrow()
            .ok()
            .and_then(|panel| panel.as_ref().map(|panel| panel.window.clone()));
    });
}

pub(super) fn visible() -> bool {
    return window().is_some_and(|window| window.isVisible());
}

pub(super) fn resigned(resigned: &NSWindow) {
    if let Some(own) = window()
        && *own == *resigned
    {
        own.makeFirstResponder(None);
    }
}

fn target(mtm: MainThreadMarker) -> Retained<SettingsTarget> {
    return TARGET.with(|cell| {
        return cell
            .borrow_mut()
            .get_or_insert_with(|| unsafe { msg_send![SettingsTarget::alloc(mtm), init] })
            .clone();
    });
}

fn send(request: Request) {
    submit(move |app| Some(app.dispatch(&request)));
    DispatchQueue::main().exec_async(sync);
}

fn patch(value: Value) {
    send(Request::SettingsSet { patch: value });
}

fn at(path: &[&str], value: Value) -> Value {
    let Some((key, rest)) = path.split_first() else {
        return value;
    };
    let mut map = serde_json::Map::new();
    map.insert((*key).to_string(), at(rest, value));
    return Value::Object(map);
}

fn flag(tag: isize, on: bool) {
    match tag {
        LOGIN => send(Request::LoginItemSet { enabled: on }),
        PAUSE => patch(Value::Object(
            PAUSE_KEYS
                .iter()
                .map(|key| ((*key).to_string(), json!(on)))
                .collect(),
        )),
        TRANSITION => {
            patch(
                json!({ "transition": { "kind": if on { Value::Null } else { json!("none") } } }),
            );
        }
        _ => {
            if let Some((_, path, inverted)) = CHECKS.iter().find(|(check, _, _)| *check == tag) {
                patch(at(path, json!(on != *inverted)));
            }
        }
    }
}

fn choose(mtm: MainThreadMarker, tag: isize, index: usize) {
    let value = match tag {
        APPEARANCE => MODES.get(index).map(|(mode, name, _)| {
            windows::set_appearance(mtm, *mode);
            return json!({ "appearance": { "mode": name } });
        }),
        FRAME_RATE => FRAME_RATES
            .get(index)
            .map(|rate| json!({ "optimize_fps_limit": rate })),
        SCENE_RATE => SCENE_RATES
            .get(index)
            .map(|rate| json!({ "scenes": { "fps_limit": rate } })),
        RELEASE => RELEASES
            .get(index)
            .map(|(_, seconds)| json!({ "stop_after_seconds": seconds })),
        STYLE => STYLES
            .get(index)
            .map(|(_, kind)| json!({ "transition": { "kind": kind } })),
        IDLE_AFTER => IDLE_MINUTES
            .get(index)
            .map(|(_, minutes)| json!({ "privacy": { "idle_minutes": minutes } })),
        _ => None,
    };
    match value {
        Some(value) => patch(value),
        None => DispatchQueue::main().exec_async(sync),
    }
}

fn number(tag: isize, value: f64) {
    match tag {
        VOLUME => patch(json!({ "volume": (value / 100.0).clamp(0.0, 1.0) })),
        DURATION => patch(json!({ "transition": { "duration": value.max(0.0) / 1000.0 } })),
        _ => {}
    }
}

pub(super) fn show(mtm: MainThreadMarker, tab: Option<isize>) {
    PANEL.with(|panel| {
        let mut panel = panel.borrow_mut();
        let panel = panel.get_or_insert_with(|| pages::build(mtm));
        if let Some(tab) = tab
            && let Some(tabs) = panel
                .window
                .contentViewController()
                .and_then(|controller| controller.downcast::<NSTabViewController>().ok())
        {
            tabs.setSelectedTabViewItemIndex(tab);
        }
        panel.window.makeKeyAndOrderFront(None);
        objc2_app_kit::NSApplication::sharedApplication(mtm).activate();
    });
    sync();
    scenes::command(Command::Account);
}
