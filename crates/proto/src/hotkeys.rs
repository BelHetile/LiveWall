use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Modifier {
    Control,
    Option,
    Command,
    Shift,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyCombo {
    pub key: String,
    pub modifiers: Vec<Modifier>,
}

impl KeyCombo {
    pub fn new(key: impl Into<String>, modifiers: Vec<Modifier>) -> Self {
        return Self {
            key: key.into(),
            modifiers,
        };
    }

    fn default_combo(key: impl Into<String>) -> Self {
        return Self::new(
            key,
            vec![Modifier::Control, Modifier::Option, Modifier::Command],
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum HotkeyAction {
    Next,
    Previous,
    TogglePause,
    ToggleMute,
    Random,
    VolumeUp,
    VolumeDown,
    Lock,
}

impl HotkeyAction {
    pub const ALL: [HotkeyAction; 8] = [
        HotkeyAction::Next,
        HotkeyAction::Previous,
        HotkeyAction::TogglePause,
        HotkeyAction::ToggleMute,
        HotkeyAction::Random,
        HotkeyAction::VolumeUp,
        HotkeyAction::VolumeDown,
        HotkeyAction::Lock,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default = "Hotkeys::with_default_lock")]
pub struct Hotkeys {
    pub next: Option<KeyCombo>,
    pub previous: Option<KeyCombo>,
    pub pause: Option<KeyCombo>,
    pub mute: Option<KeyCombo>,
    pub random: Option<KeyCombo>,
    pub volume_up: Option<KeyCombo>,
    pub volume_down: Option<KeyCombo>,
    pub lock: Option<KeyCombo>,
}

impl Hotkeys {
    fn unbound() -> Self {
        return Self {
            next: None,
            previous: None,
            pause: None,
            mute: None,
            random: None,
            volume_up: None,
            volume_down: None,
            lock: None,
        };
    }

    fn with_default_lock() -> Self {
        return Self {
            lock: Self::default().lock,
            ..Self::unbound()
        };
    }

    pub fn get(&self, action: HotkeyAction) -> Option<&KeyCombo> {
        return match action {
            HotkeyAction::Next => self.next.as_ref(),
            HotkeyAction::Previous => self.previous.as_ref(),
            HotkeyAction::TogglePause => self.pause.as_ref(),
            HotkeyAction::ToggleMute => self.mute.as_ref(),
            HotkeyAction::Random => self.random.as_ref(),
            HotkeyAction::VolumeUp => self.volume_up.as_ref(),
            HotkeyAction::VolumeDown => self.volume_down.as_ref(),
            HotkeyAction::Lock => self.lock.as_ref(),
        };
    }

    pub fn set(&mut self, action: HotkeyAction, combo: Option<KeyCombo>) {
        match action {
            HotkeyAction::Next => self.next = combo,
            HotkeyAction::Previous => self.previous = combo,
            HotkeyAction::TogglePause => self.pause = combo,
            HotkeyAction::ToggleMute => self.mute = combo,
            HotkeyAction::Random => self.random = combo,
            HotkeyAction::VolumeUp => self.volume_up = combo,
            HotkeyAction::VolumeDown => self.volume_down = combo,
            HotkeyAction::Lock => self.lock = combo,
        }
    }
}

impl Default for Hotkeys {
    fn default() -> Self {
        let mut hotkeys = Self::unbound();
        hotkeys.set(HotkeyAction::Next, Some(KeyCombo::default_combo("right")));
        hotkeys.set(
            HotkeyAction::Previous,
            Some(KeyCombo::default_combo("left")),
        );
        hotkeys.set(
            HotkeyAction::TogglePause,
            Some(KeyCombo::default_combo("space")),
        );
        hotkeys.set(HotkeyAction::ToggleMute, Some(KeyCombo::default_combo("m")));
        hotkeys.set(HotkeyAction::Random, Some(KeyCombo::default_combo("r")));
        hotkeys.set(HotkeyAction::VolumeUp, Some(KeyCombo::default_combo("up")));
        hotkeys.set(
            HotkeyAction::VolumeDown,
            Some(KeyCombo::default_combo("down")),
        );
        hotkeys.set(HotkeyAction::Lock, Some(KeyCombo::default_combo("x")));
        return hotkeys;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum HotkeyScope {
    #[default]
    Desktop,
    Lock,
    Both,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_defaults_are_control_option_command() {
        let hotkeys = Hotkeys::default();
        assert_eq!(
            hotkeys.pause.as_ref().unwrap().modifiers,
            vec![Modifier::Control, Modifier::Option, Modifier::Command]
        );
        assert_eq!(hotkeys.next.as_ref().unwrap().key, "right");
        assert_eq!(hotkeys.previous.as_ref().unwrap().key, "left");
    }

    #[test]
    fn hotkeys_get_set_round_trip_by_action() {
        let mut hotkeys = Hotkeys::default();
        assert_eq!(hotkeys.get(HotkeyAction::Random).unwrap().key, "r");
        hotkeys.set(HotkeyAction::Random, None);
        assert!(hotkeys.get(HotkeyAction::Random).is_none());
        hotkeys.set(
            HotkeyAction::ToggleMute,
            Some(KeyCombo::new("M", vec![Modifier::Control])),
        );
        assert_eq!(
            hotkeys.mute.as_ref().unwrap().modifiers,
            vec![Modifier::Control]
        );
    }

    #[test]
    fn hotkeys_partial_object_leaves_missing_actions_unbound() {
        let hotkeys: Hotkeys =
            serde_json::from_str(r#"{"pause":{"key":"P","modifiers":["control"]}}"#)
                .expect("partial");
        assert!(hotkeys.pause.is_some());
        assert!(hotkeys.next.is_none());
        assert!(hotkeys.random.is_none());
    }

    #[test]
    fn lock_hotkey_defaults_when_missing_and_honors_explicit_null() {
        let missing: Hotkeys = serde_json::from_str("{}").expect("missing");
        let combo = missing.lock.expect("default lock combo");
        assert_eq!(combo.key, "x");
        assert_eq!(
            combo.modifiers,
            vec![Modifier::Control, Modifier::Option, Modifier::Command]
        );
        let cleared: Hotkeys = serde_json::from_str(r#"{"lock":null}"#).expect("null");
        assert!(cleared.lock.is_none());
        assert_eq!(
            Hotkeys::default().get(HotkeyAction::Lock),
            Hotkeys::with_default_lock().lock.as_ref()
        );
    }
}
