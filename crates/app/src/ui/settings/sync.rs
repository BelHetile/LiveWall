use objc2_app_kit::NSPopUpButton;
use serde_json::Value;

use crate::app;
use crate::i18n::{Arg, trf};
use crate::ui::controls;
use crate::ui::ns;
use crate::ui::recorder::Bind;

use super::{
    APPEARANCE, COVERED, DURATION, EVERY, FRAME_RATE, FRAME_RATES, FULLSCREEN, HIDE_DESKTOP, HOT,
    IDLE_AFTER, IDLE_MINUTES, INTERVALS, LOCK_IDLE, LOCK_LINKED, LOCK_SCREEN, LOGIN, MODES,
    OPEN_LIBRARY, OPTIMIZE, PAUSE, PAUSE_KEYS, Panel, RELEASE, RELEASES, ROTATE, SHUFFLE, SOUND,
    STYLE, STYLES, TRANSITION, VOLUME, with_panel,
};

impl Panel {
    pub(super) fn show_value(&self, tag: isize, value: f64) {
        if let Some((slider, field)) = self.knobs.iter().find(|(slider, _)| slider.tag() == tag) {
            slider.setDoubleValue(value);
            field.setDoubleValue(value);
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn sync(&self, values: &Value, hotkeys: &proto::Hotkeys) {
        let get = |path: &[&str]| path.iter().try_fold(values, |value, key| value.get(*key));
        let on = |path: &[&str]| get(path).and_then(Value::as_bool).unwrap_or(false);
        let whole = |path: &[&str]| {
            get(path)
                .and_then(Value::as_u64)
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(0)
        };
        let kind = get(&["transition", "kind"]).and_then(Value::as_str);
        let master = PAUSE_KEYS.iter().any(|key| on(&[key]));
        let animate = kind != Some("none");
        let rotate = on(&["auto_rotate"]);
        let idle = on(&["privacy", "lock_on_idle"]);
        for check in &self.checks {
            let state = match check.tag() {
                LOGIN => on(&["launch_at_login"]),
                OPEN_LIBRARY => on(&["open_library_at_launch"]),
                PAUSE => master,
                FULLSCREEN => on(&["pause_when_fullscreen"]),
                COVERED => on(&["pause_when_maximized"]),
                HOT => on(&["pause_when_hot"]),
                OPTIMIZE => on(&["optimize_on_import"]),
                SOUND => !on(&["muted"]),
                TRANSITION => animate,
                ROTATE => rotate,
                SHUFFLE => on(&["shuffle"]),
                LOCK_LINKED => on(&["lock_linked"]),
                LOCK_SCREEN => on(&["privacy", "lock_on_screen_lock"]),
                LOCK_IDLE => idle,
                HIDE_DESKTOP => on(&["privacy", "hide_desktop"]),
                _ => continue,
            };
            check.setState(controls::state(state));
        }
        let mode = get(&["appearance", "mode"])
            .and_then(Value::as_str)
            .unwrap_or("system");
        let rate = whole(&["optimize_fps_limit"]);
        let release = whole(&["stop_after_seconds"]);
        let interval = whole(&["rotate_minutes"]);
        let idle_minutes = whole(&["privacy", "idle_minutes"]);
        for popup in &self.popups {
            match popup.tag() {
                APPEARANCE => pick(
                    popup,
                    MODES.len(),
                    MODES.iter().position(|(_, name, _)| *name == mode),
                    "",
                ),
                FRAME_RATE => pick(
                    popup,
                    FRAME_RATES.len(),
                    FRAME_RATES.iter().position(|value| *value == rate),
                    &format!("{rate} fps"),
                ),
                RELEASE => pick(
                    popup,
                    RELEASES.len(),
                    RELEASES.iter().position(|(_, value)| *value == release),
                    &trf("After %ld Seconds", &[Arg::Int(i64::from(release))]),
                ),
                STYLE => {
                    pick(
                        popup,
                        STYLES.len(),
                        STYLES
                            .iter()
                            .position(|(_, name)| Some(*name) == kind)
                            .or(Some(0)),
                        "",
                    );
                }
                EVERY => pick(
                    popup,
                    INTERVALS.len(),
                    INTERVALS.iter().position(|(_, value)| *value == interval),
                    &trf("%ld Minutes", &[Arg::Int(i64::from(interval))]),
                ),
                IDLE_AFTER => pick(
                    popup,
                    IDLE_MINUTES.len(),
                    IDLE_MINUTES
                        .iter()
                        .position(|(_, value)| *value == idle_minutes),
                    &trf("%ld Minutes", &[Arg::Int(i64::from(idle_minutes))]),
                ),
                _ => {}
            }
        }
        for (slider, _) in &self.knobs {
            let value = match slider.tag() {
                VOLUME => get(&["volume"]).and_then(Value::as_f64).unwrap_or(1.0) * 100.0,
                DURATION => {
                    get(&["transition", "duration"])
                        .and_then(Value::as_f64)
                        .unwrap_or(proto::Transition::DEFAULT_DURATION)
                        * 1000.0
                }
                _ => continue,
            };
            self.show_value(slider.tag(), value.round());
        }
        for (tag, controls) in &self.groups {
            let enabled = match *tag {
                PAUSE => master,
                TRANSITION => animate,
                ROTATE => rotate,
                LOCK_IDLE => idle,
                _ => true,
            };
            for control in controls {
                control.setEnabled(enabled);
            }
        }
        for recorder in &self.recorders {
            if let Bind::Action(action) = recorder.bind() {
                recorder.show(hotkeys.get(action));
            }
        }
    }
}

fn pick(popup: &NSPopUpButton, base: usize, index: Option<usize>, extra: &str) {
    let base = isize::try_from(base).unwrap_or(0);
    while popup.numberOfItems() > base {
        popup.removeItemAtIndex(base);
    }
    if let Some(index) = index.and_then(|index| isize::try_from(index).ok()) {
        popup.selectItemAtIndex(index);
    } else {
        popup.addItemWithTitle(&ns(extra));
        popup.selectItemAtIndex(base);
    }
}

pub(crate) fn sync() {
    let Some((values, hotkeys)) = app::with(|app| {
        (
            serde_json::to_value(app.settings()).unwrap_or(Value::Null),
            app.settings().hotkeys.clone(),
        )
    }) else {
        return;
    };
    with_panel(|panel| panel.sync(&values, &hotkeys));
}
