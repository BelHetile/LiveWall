use std::io::{self, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

pub const PROTOCOL_VERSION: u32 = 1;
// Maximum wire bytes of a request frame, including its terminating newline.
// Hundreds of files can be added with one.
pub const MAX_LINE: usize = 1024 * 1024;
// Large library responses can legitimately exceed the request limit. This
// separate bound matches the durable library manifest scale; never truncate.
pub const MAX_RESPONSE_LINE: usize = 256 * 1024 * 1024;
pub const MAX_IMPORT_PATHS: usize = 2048;
pub const MAX_BULK_IDS: usize = 10_000;
pub const MAX_WORKSHOP_SEARCH_BYTES: usize = 2048;
pub const MAX_WORKSHOP_CATEGORY_BYTES: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("frame exceeds {MAX_LINE} bytes")]
    TooLong,
    #[error("IPC response exceeds the {MAX_RESPONSE_LINE}-byte limit")]
    ResponseTooLong,
    #[error("malformed frame: {0}")]
    Malformed(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    NotImplemented,
    Malformed,
    NotFound,
    Invalid,
    Busy,
    Internal,
    ConsentRequired,
    ToolMissing,
    Media,
    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum FillMode {
    #[default]
    Fill,
    Fit,
    Stretch,
    Center,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Geometry {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

impl Default for Geometry {
    fn default() -> Self {
        return Self { x: 0.0, y: 0.0, zoom: 1.0 };
    }
}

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
        return Self { key: key.into(), modifiers };
    }

    fn default_combo(key: impl Into<String>) -> Self {
        return Self::new(key, vec![Modifier::Control, Modifier::Option, Modifier::Command]);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum HotkeyScope {
    #[default]
    Desktop,
    Lock,
    Both,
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
        return Self { lock: Self::default().lock, ..Self::unbound() };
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
        hotkeys.set(HotkeyAction::Previous, Some(KeyCombo::default_combo("left")));
        hotkeys.set(HotkeyAction::TogglePause, Some(KeyCombo::default_combo("space")));
        hotkeys.set(HotkeyAction::ToggleMute, Some(KeyCombo::default_combo("m")));
        hotkeys.set(HotkeyAction::Random, Some(KeyCombo::default_combo("r")));
        hotkeys.set(HotkeyAction::VolumeUp, Some(KeyCombo::default_combo("up")));
        hotkeys.set(HotkeyAction::VolumeDown, Some(KeyCombo::default_combo("down")));
        hotkeys.set(HotkeyAction::Lock, Some(KeyCombo::default_combo("x")));
        return hotkeys;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApplyTarget {
    Default,
    Space { space: String },
}

/// Separate additive logical assignment route; never a system setter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum DirectAssignmentTarget {
    GlobalDefault,
    Display { display: String },
    DisplaySpace { display: String, space: String },
    ReplaceAll,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct DirectAssignmentTicket {
    pub target: DirectAssignmentTarget,
    pub observation: Option<String>,
    pub assignment_revision: String,
}

impl DirectAssignmentTicket {
    /// Resource and canonical-shape guard only; App verifies actual authority.
    pub fn valid_shape(&self) -> bool {
        let typed = match &self.target {
            DirectAssignmentTarget::GlobalDefault | DirectAssignmentTarget::ReplaceAll => false,
            DirectAssignmentTarget::Display { display } => {
                if !canonical_scope_uuid(display) {
                    return false;
                }
                true
            }
            DirectAssignmentTarget::DisplaySpace { display, space } => {
                if !canonical_scope_uuid(display) || !canonical_scope_uuid(space) {
                    return false;
                }
                true
            }
        };
        canonical_scope_uuid(&self.assignment_revision)
            && if typed { self.observation.as_deref().is_some_and(direct_digest) } else { self.observation.is_none() }
    }
}

fn canonical_scope_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
        && value.bytes().any(|byte| byte != b'0' && byte != b'-')
}

pub fn direct_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum TransitionKind {
    None,
    Simple,
    Fade,
    Left,
    Right,
    Top,
    Bottom,
    Wipe,
    Wave,
    Grow,
    Center,
    Any,
    Outer,
    Random,
}

impl TransitionKind {
    pub const ALL: [TransitionKind; 14] = [
        TransitionKind::None,
        TransitionKind::Simple,
        TransitionKind::Fade,
        TransitionKind::Left,
        TransitionKind::Right,
        TransitionKind::Top,
        TransitionKind::Bottom,
        TransitionKind::Wipe,
        TransitionKind::Wave,
        TransitionKind::Grow,
        TransitionKind::Center,
        TransitionKind::Any,
        TransitionKind::Outer,
        TransitionKind::Random,
    ];

    pub const RANDOM_POOL: [TransitionKind; 12] = [
        TransitionKind::Simple,
        TransitionKind::Fade,
        TransitionKind::Left,
        TransitionKind::Right,
        TransitionKind::Top,
        TransitionKind::Bottom,
        TransitionKind::Wipe,
        TransitionKind::Wave,
        TransitionKind::Grow,
        TransitionKind::Center,
        TransitionKind::Any,
        TransitionKind::Outer,
    ];

    pub fn as_str(self) -> &'static str {
        return match self {
            TransitionKind::None => "none",
            TransitionKind::Simple => "simple",
            TransitionKind::Fade => "fade",
            TransitionKind::Left => "left",
            TransitionKind::Right => "right",
            TransitionKind::Top => "top",
            TransitionKind::Bottom => "bottom",
            TransitionKind::Wipe => "wipe",
            TransitionKind::Wave => "wave",
            TransitionKind::Grow => "grow",
            TransitionKind::Center => "center",
            TransitionKind::Any => "any",
            TransitionKind::Outer => "outer",
            TransitionKind::Random => "random",
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Axis {
    Fraction(f64),
    Pixels(i64),
}

impl Axis {
    fn parse(text: &str) -> Result<Self, String> {
        if let Ok(value) = text.parse::<i64>() {
            return Ok(Self::Pixels(value));
        }
        return text
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .map(Self::Fraction)
            .ok_or_else(|| format!("invalid coordinate '{text}'"));
    }
}

impl std::fmt::Display for Axis {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        return match self {
            Axis::Pixels(value) => write!(formatter, "{value}"),
            Axis::Fraction(value) if value.fract() == 0.0 => write!(formatter, "{value:.1}"),
            Axis::Fraction(value) => write!(formatter, "{value}"),
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pos {
    pub x: Axis,
    pub y: Axis,
}

impl Pos {
    pub fn center() -> Self {
        return Self { x: Axis::Fraction(0.5), y: Axis::Fraction(0.5) };
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let key = text.trim().to_ascii_lowercase();
        if let Some((x, y)) = alias(&key) {
            return Ok(Self { x: Axis::Fraction(x), y: Axis::Fraction(y) });
        }
        let (x, y) = key.split_once(',').ok_or_else(|| format!("invalid position '{text}'"))?;
        return Ok(Self { x: Axis::parse(x.trim())?, y: Axis::parse(y.trim())? });
    }
}

fn alias(key: &str) -> Option<(f64, f64)> {
    return match key {
        "center" => Some((0.5, 0.5)),
        "top" => Some((0.5, 1.0)),
        "bottom" => Some((0.5, 0.0)),
        "left" => Some((0.0, 0.5)),
        "right" => Some((1.0, 0.5)),
        "top-left" => Some((0.0, 1.0)),
        "top-right" => Some((1.0, 1.0)),
        "bottom-left" => Some((0.0, 0.0)),
        "bottom-right" => Some((1.0, 0.0)),
        _ => None,
    };
}

impl std::fmt::Display for Pos {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        return write!(formatter, "{},{}", self.x, self.y);
    }
}

impl Serialize for Pos {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        return serializer.serialize_str(&self.to_string());
    }
}

impl<'de> Deserialize<'de> for Pos {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        return Pos::parse(&text).map_err(serde::de::Error::custom);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Transition {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<TransitionKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bezier: Option<[f64; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub angle: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pos: Option<Pos>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invert_y: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wave: Option<[f64; 2]>,
}

impl Transition {
    pub const DEFAULT_BEZIER: [f64; 4] = [0.54, 0.0, 0.34, 0.99];
    pub const DEFAULT_DURATION: f64 = 1.0;
    pub const DEFAULT_ANGLE: f64 = 45.0;
    pub const DEFAULT_WAVE: [f64; 2] = [20.0, 20.0];

    pub fn normalize(&mut self) {
        let finite = |value: f64, fallback: f64| if value.is_finite() { value } else { fallback };
        if let Some(duration) = &mut self.duration {
            *duration = finite(*duration, Self::DEFAULT_DURATION).clamp(0.0, 3600.0);
        }
        if let Some(angle) = &mut self.angle {
            *angle = finite(*angle, Self::DEFAULT_ANGLE).rem_euclid(360.0);
        }
        if let Some(bezier) = &mut self.bezier {
            for (index, value) in bezier.iter_mut().enumerate() {
                let value_default = Self::DEFAULT_BEZIER[index];
                // Core Animation requires monotonic time controls; vertical overshoot is fine.
                *value = if index % 2 == 0 {
                    finite(*value, value_default).clamp(0.0, 1.0)
                } else {
                    finite(*value, value_default).clamp(-16.0, 16.0)
                };
            }
        }
        if let Some(wave) = &mut self.wave {
            for (value, default) in wave.iter_mut().zip(Self::DEFAULT_WAVE) {
                *value = finite(*value, default).clamp(0.0, 32_768.0);
            }
        }
        if let Some(pos) = &mut self.pos {
            for axis in [&mut pos.x, &mut pos.y] {
                *axis = match *axis {
                    Axis::Fraction(value) => Axis::Fraction(finite(value, 0.5).clamp(-16.0, 16.0)),
                    Axis::Pixels(value) => Axis::Pixels(value.clamp(-1_048_576, 1_048_576)),
                };
            }
        }
    }
}

pub fn parse_bezier(text: &str) -> Result<[f64; 4], String> {
    let parts: Vec<&str> = text.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(format!("expected four bezier control points, got {}", parts.len()));
    }
    let mut out = [0.0; 4];
    for (slot, part) in out.iter_mut().zip(parts) {
        *slot = part
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("invalid bezier control point '{part}'"))?;
    }
    return Ok(out);
}

pub fn parse_wave(text: &str) -> Result<[f64; 2], String> {
    let normalized = text.replace(['x', 'X'], ",");
    let parts: Vec<&str> = normalized.split(',').map(str::trim).filter(|part| !part.is_empty()).collect();
    if parts.len() != 2 {
        return Err(format!("expected a wave width and height, got {}", parts.len()));
    }
    let mut out = [0.0; 2];
    for (slot, part) in out.iter_mut().zip(parts) {
        *slot = part
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("invalid wave dimension '{part}'"))?;
    }
    return Ok(out);
}

/// Recurring schedules use local civil time, not an absolute UTC offset. Weekly
/// arrays start on Monday; a missing day has no explicit scheduled wallpaper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PlaylistSchedule {
    #[default]
    Timer,
    Daily {
        slots: Vec<DailySlot>,
    },
    Weekly {
        days: [Option<String>; 7],
    },
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct DailySlot {
    pub id: String,
    #[serde(alias = "start_minute")]
    pub start_minute: u16,
    pub item: String,
}

impl<'de> Deserialize<'de> for PlaylistSchedule {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Struct-shaped empty variants reject accidental fields too. Serde's
        // internally tagged unit variants otherwise silently ignore extra fields.
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
        enum Wire {
            Timer {},
            Daily { slots: Vec<DailySlot> },
            Weekly { days: [Option<String>; 7] },
            Manual {},
        }
        return Ok(match Wire::deserialize(deserializer)? {
            Wire::Timer {} => Self::Timer,
            Wire::Daily { slots } => Self::Daily { slots },
            Wire::Weekly { days } => Self::Weekly { days },
            Wire::Manual {} => Self::Manual,
        });
    }
}

impl PlaylistSchedule {
    pub const MAX_DAILY_SLOTS: usize = 1440;

    fn is_timer(&self) -> bool {
        return matches!(self, Self::Timer);
    }

    /// Check the portable shape. The application additionally validates UUIDs,
    /// membership, aggregate bounds, privacy and revision against its library.
    pub fn validate_shape(&self) -> Result<(), &'static str> {
        match self {
            Self::Daily { slots } => {
                if slots.len() > Self::MAX_DAILY_SLOTS {
                    return Err("a daily schedule supports at most 1440 slots");
                }
                if slots.first().is_some_and(|slot| slot.start_minute != 0) {
                    return Err("a nonempty daily schedule must start at midnight (minute 0)");
                }
                let mut ids = std::collections::BTreeSet::new();
                for slot in slots {
                    if slot.start_minute >= 1440 {
                        return Err("daily start minute must be between 0 and 1439");
                    }
                    if slot.id.trim().is_empty() || slot.item.trim().is_empty() || !ids.insert(&slot.id) {
                        return Err("daily slot IDs must be unique and slot/item IDs must not be empty");
                    }
                }
                if slots.windows(2).any(|pair| pair[0].start_minute >= pair[1].start_minute) {
                    return Err("daily slot start minutes must be strictly increasing");
                }
            }
            Self::Weekly { days } => {
                if days.iter().flatten().any(|id| id.trim().is_empty()) {
                    return Err("weekly item IDs must not be empty; use null for an unassigned day");
                }
            }
            Self::Timer | Self::Manual => {}
        }
        return Ok(());
    }
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "Serde skip_serializing_if requires an argument by reference")]
fn is_false(value: &bool) -> bool {
    return !*value;
}

fn playlist_interval_default() -> u32 {
    return 30;
}

fn playlist_auto_rotate_default() -> bool {
    return true;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case", rename_all_fields = "kebab-case")]
pub enum Request {
    Pause,
    Resume,
    TogglePause,
    Mute,
    Unmute,
    Next {
        #[serde(default)]
        transition: Option<Transition>,
    },
    Previous {
        #[serde(default)]
        transition: Option<Transition>,
    },
    Random {
        #[serde(default)]
        transition: Option<Transition>,
    },
    Status,
    Current,
    Quit,
    Spaces,
    Windows,
    Desktop,
    /// Independent, explicitly consented one-screen static system route.
    StaticBaselineStatus,
    /// Cached typed destinations and optional explicitly captured source token.
    DirectAssignmentTargets {
        #[serde(default)]
        item: Option<String>,
    },
    /// None means inherit only for a typed display or Space. No native setter.
    DirectAssignment {
        item: Option<String>,
        ticket: DirectAssignmentTicket,
        source_revision: Option<String>,
        #[serde(default)]
        replace_all_confirmed: bool,
    },
    StaticBaselinePlan {
        item: String,
    },
    StaticBaselineApply {
        item: String,
        proof: String,
        #[serde(default)]
        consent: bool,
    },
    StaticBaselineRestore {
        #[serde(default)]
        consent: bool,
    },
    Rules,
    LibraryList,
    LibraryAdd {
        paths: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    LibraryRemove {
        ids: Vec<String>,
    },
    LibraryRename {
        id: String,
        title: String,
    },
    LibraryMove {
        ids: Vec<String>,
        folder: Option<String>,
    },
    LibraryMakeManaged {
        id: String,
        #[serde(default)]
        consent: bool,
    },
    LibraryRelink {
        id: String,
        path: String,
    },
    PersistenceGet,
    PersistenceRetry,
    StorageGet,
    StoragePlan {
        parent: String,
    },
    StorageMigrate {
        plan: String,
        #[serde(default)]
        consent: bool,
    },
    StorageCancel {
        plan: String,
    },
    PlaylistList,
    PlaylistCreate {
        name: String,
        #[serde(default)]
        items: Vec<String>,
        #[serde(default = "playlist_interval_default")]
        interval_minutes: u32,
        #[serde(default)]
        shuffle: bool,
        #[serde(default = "playlist_auto_rotate_default")]
        auto_rotate: bool,
        #[serde(default, skip_serializing_if = "PlaylistSchedule::is_timer")]
        schedule: PlaylistSchedule,
        #[serde(default, skip_serializing_if = "is_false")]
        wait_video_end: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        change_while_paused: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        start_first: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transition: Option<Transition>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hotkey: Option<KeyCombo>,
    },
    PlaylistUpdate {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        items: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval_minutes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shuffle: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_rotate: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schedule: Option<PlaylistSchedule>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wait_video_end: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        change_while_paused: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_first: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transition: Option<Transition>,
        #[serde(default, skip_serializing_if = "is_false")]
        clear_transition: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hotkey: Option<KeyCombo>,
        #[serde(default, skip_serializing_if = "is_false")]
        clear_hotkey: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u64>,
    },
    PlaylistDelete {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u64>,
    },
    PlaylistAssign {
        #[serde(default)]
        playlist: Option<String>,
        target: ApplyTarget,
        #[serde(default)]
        everywhere: bool,
    },
    FolderCreate {
        name: String,
    },
    FolderRename {
        id: String,
        name: String,
    },
    FolderDelete {
        id: String,
    },
    FolderLock {
        id: String,
        locked: Option<bool>,
        hidden: Option<bool>,
    },
    Lock,
    LockFollowDesktop,
    ApplyBoth {
        item: String,
        target: ApplyTarget,
        #[serde(default)]
        everywhere: bool,
        #[serde(default)]
        time: Option<f32>,
        #[serde(default)]
        transition: Option<Transition>,
    },
    Apply {
        item: Option<String>,
        target: ApplyTarget,
        #[serde(default)]
        transition: Option<Transition>,
    },
    SetGeometry {
        item: String,
        mode: FillMode,
        geometry: Geometry,
    },
    SetItem {
        item: String,
        volume: Option<f32>,
        speed: Option<f32>,
        muted: Option<bool>,
        still_time: Option<f32>,
    },
    SettingsGet,
    SettingsSet {
        patch: Value,
    },
    HotkeysGet,
    HotkeysSet {
        action: HotkeyAction,
        combo: Option<String>,
    },
    LoginItemGet,
    LoginItemSet {
        enabled: bool,
    },
    Menu,
    Tools,
    ToolsInstall {
        tool: String,
        consent: bool,
    },
    Probe {
        path: String,
    },
    Download {
        url: String,
        consent: bool,
    },
    DownloadStatus {
        id: String,
    },
    DownloadCancel {
        id: String,
    },
    Downloads,
    Optimize {
        id: String,
    },
    OptimizeStatus {
        id: String,
    },
    OptimizeCancel {
        id: String,
    },
    Rotate {
        id: String,
        turns: u8,
    },
    FolderIcon {
        id: String,
        icon: Option<String>,
    },
    ItemHotkey {
        item: String,
        combo: Option<String>,
        #[serde(default)]
        scope: HotkeyScope,
    },
    Properties {
        item: String,
    },
    SetProperty {
        item: String,
        name: String,
        #[serde(default)]
        value: Option<Value>,
    },
    WorkshopSearch {
        text: String,
        #[serde(default)]
        kind: WorkshopKind,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        category: String,
        #[serde(default)]
        sort: WorkshopSort,
        #[serde(default)]
        mature: bool,
        #[serde(default)]
        page: u32,
    },
    WorkshopDownload {
        item: String,
        consent: bool,
        #[serde(default)]
        again: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    WorkshopFiles {
        #[serde(default)]
        folder: Option<String>,
        consent: bool,
    },
    WorkshopSignOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
pub enum WorkshopKind {
    #[default]
    Any,
    Scene,
    Video,
    Web,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
pub enum WorkshopSort {
    #[default]
    Relevance,
    Trending,
    Popular,
    Newest,
    Updated,
}

impl Request {
    /// Fail-closed route allowlist while a privacy relocation is unresolved.
    /// The caller checks its authoritative recovery latch before dispatch. Even
    /// read-only media/status projections are refused because the in-memory
    /// visibility may differ from the durable manifest after an ambiguous commit.
    /// `PersistenceRetry` is admitted only so the app can return a clear `Busy`
    /// recovery instruction; it must never replay the interrupted transaction.
    pub fn allowed_during_privacy_recovery(&self) -> bool {
        return matches!(self, Self::PersistenceGet | Self::PersistenceRetry | Self::Quit | Self::Lock);
    }

    /// Resource/number preflight shared by the external IPC client and server.
    /// The app still authoritatively validates IDs, ownership, privacy and
    /// product semantics. This is separate from the JSON shape decoder.
    pub fn validate_ipc(&self) -> Result<(), &'static str> {
        match self {
            Self::LibraryAdd { paths, .. } if paths.len() > MAX_IMPORT_PATHS => {
                return Err("IPC import supports at most 2048 paths per request; split the batch.");
            }
            Self::LibraryAdd { paths, .. } if paths.iter().any(|path| path.len() > 4096) => {
                return Err("An import path exceeds the 4096-byte limit.");
            }
            Self::LibraryRemove { ids } | Self::LibraryMove { ids, .. } if ids.len() > MAX_BULK_IDS => {
                return Err("IPC library operation supports at most 10000 item IDs per request; split the batch.");
            }
            Self::PlaylistCreate { items, .. } | Self::PlaylistUpdate { items: Some(items), .. }
                if items.len() > MAX_BULK_IDS =>
            {
                return Err("A playlist supports at most 10000 items.");
            }
            Self::PlaylistCreate { schedule: PlaylistSchedule::Daily { slots }, .. }
            | Self::PlaylistUpdate { schedule: Some(PlaylistSchedule::Daily { slots }), .. }
                if slots.len() > PlaylistSchedule::MAX_DAILY_SLOTS =>
            {
                return Err("A daily schedule supports at most 1440 slots.");
            }
            Self::WorkshopSearch { text, category, .. }
                if text.len() > MAX_WORKSHOP_SEARCH_BYTES || category.len() > MAX_WORKSHOP_CATEGORY_BYTES =>
            {
                return Err("Workshop search text/category exceeds its 2048/256-byte limit.");
            }
            Self::DirectAssignmentTargets { item } if item.as_deref().is_some_and(|id| !canonical_scope_uuid(id)) => {
                return Err("The direct assignment selection is invalid.");
            }
            Self::DirectAssignment { item, ticket, source_revision, replace_all_confirmed }
                if !ticket.valid_shape()
                    || item.as_deref().is_some_and(|id| !canonical_scope_uuid(id))
                    || match (item, source_revision) {
                        (Some(_), Some(proof)) => !direct_digest(proof),
                        (None, None) => false,
                        _ => true,
                    }
                    || (item.is_none()
                        && matches!(
                            ticket.target,
                            DirectAssignmentTarget::GlobalDefault | DirectAssignmentTarget::ReplaceAll
                        ))
                    || *replace_all_confirmed != matches!(ticket.target, DirectAssignmentTarget::ReplaceAll) =>
            {
                return Err("The direct assignment selection or proof is invalid.");
            }
            Self::StaticBaselineApply { proof, .. }
                if proof.is_empty() || proof.len() > 128 || !proof.bytes().all(|byte| byte.is_ascii_graphic()) =>
            {
                return Err("The static screen proof token is invalid.");
            }
            Self::SetGeometry { geometry, .. }
                if ![geometry.x, geometry.y, geometry.zoom].into_iter().all(f64::is_finite) =>
            {
                return Err("Geometry numbers must be finite.");
            }
            Self::SetItem { volume, speed, still_time, .. }
                if [*volume, *speed, *still_time].into_iter().flatten().any(|value| !value.is_finite()) =>
            {
                return Err("Item numbers must be finite.");
            }
            Self::ApplyBoth { time: Some(time), .. } if !time.is_finite() || *time < 0.0 => {
                return Err("Lock Screen sample time must be finite and nonnegative.");
            }
            _ => {}
        }
        return Ok(());
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestEnvelope {
    pub v: u32,
    #[serde(flatten)]
    pub request: Request,
}

impl RequestEnvelope {
    pub fn new(request: Request) -> Self {
        return Self { v: PROTOCOL_VERSION, request };
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub v: u32,
    #[serde(flatten)]
    pub body: ResponseBody,
}

impl Response {
    pub fn ok(data: Value) -> Self {
        return Self { v: PROTOCOL_VERSION, body: ResponseBody::Ok { data } };
    }

    pub fn err(code: ErrorCode, message: impl Into<String>) -> Self {
        return Self { v: PROTOCOL_VERSION, body: ResponseBody::Err(ErrorBody { code, message: message.into() }) };
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum ResponseBody {
    Ok { data: Value },
    Err(ErrorBody),
}

pub fn encode<T: Serialize>(value: &T) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).unwrap_or_default();
    bytes.push(b'\n');
    return bytes;
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    if bytes.len() > MAX_LINE {
        return Err(Error::TooLong);
    }
    return Ok(serde_json::from_slice(trim(bytes))?);
}

pub fn decode_response(bytes: &[u8]) -> Result<Response, Error> {
    return decode_response_limited(bytes, MAX_RESPONSE_LINE);
}

fn decode_response_limited(bytes: &[u8], limit: usize) -> Result<Response, Error> {
    if bytes.len() > limit {
        return Err(Error::ResponseTooLong);
    }
    return Ok(serde_json::from_slice(trim(bytes))?);
}

// Stop serialization as soon as the wire cap would be crossed, rather than
// first constructing an unbounded Vec and then checking it. Account for the
// newline and grow capacity only up to the exact limit.
struct LimitedFrame {
    bytes: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl Write for LimitedFrame {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let Some(needed) = self.bytes.len().checked_add(data.len()).filter(|size| *size <= self.limit) else {
            self.exceeded = true;
            return Err(io::Error::other("IPC frame exceeds its limit"));
        };
        if needed > self.bytes.capacity() {
            let capacity = needed.max(self.bytes.capacity().saturating_mul(2)).min(self.limit);
            self.bytes.try_reserve_exact(capacity - self.bytes.len()).map_err(io::Error::other)?;
        }
        self.bytes.extend_from_slice(data);
        return Ok(data.len());
    }

    fn flush(&mut self) -> io::Result<()> {
        return Ok(());
    }
}

fn encode_limited<T: Serialize>(value: &T, limit: usize, overflow: Error) -> Result<Vec<u8>, Error> {
    let mut frame = LimitedFrame { bytes: Vec::new(), limit, exceeded: false };
    if let Err(error) = serde_json::to_writer(&mut frame, value) {
        return Err(if frame.exceeded { overflow } else { Error::Malformed(error) });
    }
    if frame.bytes.len() == limit {
        return Err(overflow);
    }
    frame.write_all(b"\n").map_err(|error| Error::Malformed(serde_json::Error::io(error)))?;
    return Ok(frame.bytes);
}

pub fn encode_request(request: &RequestEnvelope) -> Result<Vec<u8>, Error> {
    return encode_limited(request, MAX_LINE, Error::TooLong);
}

pub fn encode_response(response: &Response) -> Result<Vec<u8>, Error> {
    return encode_limited(response, MAX_RESPONSE_LINE, Error::ResponseTooLong);
}

pub fn socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("LIVEWALL_SOCKET") {
        return PathBuf::from(path);
    }
    let mut path = std::env::home_dir().unwrap_or_default();
    path.push("Library/Application Support/LiveWall");
    path.push("control.sock");
    return path;
}

fn trim(mut bytes: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = bytes {
        if !first.is_ascii_whitespace() {
            break;
        }
        bytes = rest;
    }
    while let [rest @ .., last] = bytes {
        if !last.is_ascii_whitespace() {
            break;
        }
        bytes = rest;
    }
    return bytes;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn playlist_requests() -> Vec<Request> {
        return vec![
            Request::PlaylistList,
            Request::PlaylistCreate {
                name: "Evening".into(),
                items: vec!["a".into(), "b".into()],
                interval_minutes: 15,
                shuffle: true,
                auto_rotate: false,
                schedule: PlaylistSchedule::Daily {
                    slots: vec![DailySlot { id: "slot".into(), start_minute: 0, item: "a".into() }],
                },
                wait_video_end: true,
                change_while_paused: false,
                start_first: true,
                transition: Some(Transition { kind: Some(TransitionKind::Fade), ..Transition::default() }),
                hotkey: Some(KeyCombo::new("r", vec![Modifier::Control, Modifier::Shift])),
            },
            Request::PlaylistUpdate {
                id: "p".into(),
                name: Some("Morning".into()),
                items: Some(vec![]),
                interval_minutes: Some(5),
                shuffle: Some(false),
                auto_rotate: Some(true),
                schedule: Some(PlaylistSchedule::Weekly {
                    days: [Some("a".into()), None, None, None, None, None, Some("b".into())],
                }),
                wait_video_end: Some(false),
                change_while_paused: Some(true),
                start_first: Some(false),
                transition: None,
                clear_transition: true,
                hotkey: None,
                clear_hotkey: true,
                expected_revision: Some(7),
            },
            Request::PlaylistUpdate {
                id: "p".into(),
                name: None,
                items: None,
                interval_minutes: None,
                shuffle: None,
                auto_rotate: None,
                schedule: None,
                wait_video_end: None,
                change_while_paused: None,
                start_first: None,
                transition: None,
                clear_transition: false,
                hotkey: None,
                clear_hotkey: false,
                expected_revision: None,
            },
            Request::PlaylistDelete { id: "p".into(), expected_revision: Some(8) },
            Request::PlaylistDelete { id: "p".into(), expected_revision: None },
            Request::PlaylistAssign { playlist: Some("p".into()), target: ApplyTarget::Default, everywhere: true },
            Request::PlaylistAssign {
                playlist: None,
                target: ApplyTarget::Space { space: "s".into() },
                everywhere: false,
            },
        ];
    }

    fn storage_requests() -> Vec<Request> {
        return vec![
            Request::LibraryMakeManaged { id: "item".into(), consent: true },
            Request::LibraryMakeManaged { id: "item".into(), consent: false },
            Request::LibraryRelink { id: "item".into(), path: "/external/picture.png".into() },
            Request::StorageGet,
            Request::StoragePlan { parent: "/Volumes/Fixtures".into() },
            Request::StorageMigrate { plan: "plan".into(), consent: true },
            Request::StorageMigrate { plan: "plan".into(), consent: false },
            Request::StorageCancel { plan: "plan".into() },
        ];
    }

    #[test]
    fn static_baseline_requests_require_explicit_consent_and_bounded_proof() {
        let decode_request = |bytes: &[u8]| decode::<RequestEnvelope>(bytes).unwrap().request;
        let token = "12345678-1234-4321-8765-123456789abc";
        let apply = decode_request(
            format!(r#"{{"v":1,"cmd":"static-baseline-apply","item":"item","proof":"{token}"}}"#).as_bytes(),
        );
        assert_eq!(apply, Request::StaticBaselineApply { item: "item".into(), proof: token.into(), consent: false });
        assert_eq!(
            decode_request(br#"{"v":1,"cmd":"static-baseline-restore"}"#),
            Request::StaticBaselineRestore { consent: false }
        );
        for proof in [String::new(), "a b".into(), "a".repeat(129), "é".into()] {
            assert!(Request::StaticBaselineApply { item: "item".into(), proof, consent: true }.validate_ipc().is_err());
        }
        assert!(
            Request::StaticBaselineApply { item: "item".into(), proof: token.into(), consent: true }
                .validate_ipc()
                .is_ok()
        );
        assert!(!Request::StaticBaselineStatus.allowed_during_privacy_recovery());
    }

    fn phase4_requests() -> Vec<Request> {
        return vec![
            Request::PersistenceGet,
            Request::PersistenceRetry,
            Request::StaticBaselineStatus,
            Request::DirectAssignmentTargets { item: None },
            Request::DirectAssignment {
                item: None,
                ticket: DirectAssignmentTicket {
                    target: DirectAssignmentTarget::Display { display: "00000000-0000-4000-8000-000000000001".into() },
                    observation: Some("a".repeat(64)),
                    assignment_revision: "00000000-0000-4000-8000-000000000002".into(),
                },
                source_revision: None,
                replace_all_confirmed: false,
            },
            Request::StaticBaselinePlan { item: "a".into() },
            Request::StaticBaselineApply { item: "a".into(), proof: "opaque-proof".into(), consent: true },
            Request::StaticBaselineRestore { consent: true },
            Request::LockFollowDesktop,
            Request::ApplyBoth {
                item: "a".into(),
                target: ApplyTarget::Default,
                everywhere: true,
                time: None,
                transition: None,
            },
            Request::ApplyBoth {
                item: "b".into(),
                target: ApplyTarget::Space { space: "s".into() },
                everywhere: false,
                time: Some(2.5),
                transition: Some(Transition { kind: Some(TransitionKind::Fade), ..Transition::default() }),
            },
        ];
    }

    fn workshop_requests() -> Vec<Request> {
        vec![
            Request::WorkshopSearch {
                text: "lake".into(),
                kind: WorkshopKind::Scene,
                category: "Nature".into(),
                sort: WorkshopSort::Updated,
                mature: false,
                page: 2,
            },
            Request::WorkshopDownload { item: "3263183365".into(), consent: true, again: false, folder: None },
            Request::WorkshopDownload {
                item: "3263183365".into(),
                consent: true,
                again: true,
                folder: Some("folder".into()),
            },
            Request::WorkshopFiles { folder: Some("/we".into()), consent: false },
            Request::WorkshopFiles { folder: None, consent: true },
            Request::WorkshopSignOut,
        ]
    }

    fn every_request() -> Vec<Request> {
        let mut requests = vec![
            Request::Pause,
            Request::Resume,
            Request::TogglePause,
            Request::Mute,
            Request::Unmute,
            Request::Next { transition: None },
            Request::Previous { transition: None },
            Request::Random {
                transition: Some(Transition {
                    kind: Some(TransitionKind::Wipe),
                    duration: Some(1.5),
                    angle: Some(90.0),
                    ..Transition::default()
                }),
            },
            Request::Status,
            Request::Current,
            Request::Quit,
            Request::Spaces,
            Request::Windows,
            Request::Desktop,
            Request::Rules,
            Request::LibraryList,
            Request::LibraryAdd { paths: vec!["/a/b.mp4".into(), "/c/d.gif".into()], folder: None },
            Request::LibraryAdd { paths: vec!["/a/b.mp4".into()], folder: Some("f".into()) },
            Request::LibraryRemove { ids: vec!["a".into(), "b".into()] },
            Request::LibraryRename { id: "a".into(), title: "Title".into() },
            Request::LibraryMove { ids: vec!["a".into()], folder: Some("f".into()) },
            Request::FolderCreate { name: "Folder".into() },
            Request::FolderRename { id: "f".into(), name: "Renamed".into() },
            Request::FolderDelete { id: "f".into() },
            Request::FolderLock { id: "f".into(), locked: Some(true), hidden: None },
            Request::FolderLock { id: "f".into(), locked: None, hidden: Some(true) },
            Request::Lock,
            Request::Apply { item: Some("a".into()), target: ApplyTarget::Default, transition: None },
            Request::Apply {
                item: Some("a".into()),
                target: ApplyTarget::Space { space: "s".into() },
                transition: Some(Transition {
                    kind: Some(TransitionKind::Grow),
                    pos: Some(Pos::parse("top-right").expect("pos")),
                    ..Transition::default()
                }),
            },
            Request::SetGeometry {
                item: "a".into(),
                mode: FillMode::Custom,
                geometry: Geometry { x: 0.5, y: -0.25, zoom: 2.0 },
            },
            Request::SetItem {
                item: "a".into(),
                volume: Some(0.5),
                speed: Some(1.5),
                muted: Some(false),
                still_time: Some(12.0),
            },
            Request::SettingsGet,
            Request::SettingsSet { patch: json!({ "muted": false }) },
            Request::HotkeysGet,
            Request::HotkeysSet { action: HotkeyAction::TogglePause, combo: Some("ctrl+opt+cmd+p".into()) },
            Request::HotkeysSet { action: HotkeyAction::Random, combo: None },
            Request::LoginItemGet,
            Request::LoginItemSet { enabled: true },
            Request::Menu,
            Request::Tools,
            Request::ToolsInstall { tool: "ffmpeg".into(), consent: true },
            Request::Probe { path: "/a/b.mp4".into() },
            Request::Download { url: "https://example.com/v".into(), consent: true },
            Request::DownloadStatus { id: "job".into() },
            Request::DownloadCancel { id: "job".into() },
            Request::Downloads,
            Request::Optimize { id: "a".into() },
            Request::OptimizeStatus { id: "a".into() },
            Request::OptimizeCancel { id: "a".into() },
            Request::Rotate { id: "a".into(), turns: 1 },
            Request::FolderIcon { id: "f".into(), icon: Some("symbol:star.fill".into()) },
            Request::FolderIcon { id: "f".into(), icon: None },
            Request::ItemHotkey { item: "a".into(), combo: Some("ctrl+opt+1".into()), scope: HotkeyScope::Both },
            Request::ItemHotkey { item: "a".into(), combo: None, scope: HotkeyScope::Desktop },
            Request::Properties { item: "a".into() },
            Request::SetProperty { item: "a".into(), name: "speed".into(), value: Some(json!(2)) },
            Request::SetProperty { item: "a".into(), name: "speed".into(), value: None },
        ];
        requests.extend(
            [playlist_requests(), storage_requests(), phase4_requests(), workshop_requests()].into_iter().flatten(),
        );
        return requests;
    }

    #[test]
    fn playlist_wire_defaults_and_ordered_partial_edits_are_additive() {
        let create = decode::<RequestEnvelope>(br#"{"v":1,"cmd":"playlist-create","name":"Rain"}"#).unwrap().request;
        assert_eq!(
            create,
            Request::PlaylistCreate {
                name: "Rain".into(),
                items: vec![],
                interval_minutes: 30,
                shuffle: false,
                auto_rotate: true,
                schedule: PlaylistSchedule::Timer,
                wait_video_end: false,
                change_while_paused: false,
                start_first: false,
                transition: None,
                hotkey: None,
            }
        );
        let update = decode::<RequestEnvelope>(br#"{"v":1,"cmd":"playlist-update","id":"p","items":[],"shuffle":false,"auto-rotate":false,"expected-revision":2}"#).unwrap().request;
        assert_eq!(
            update,
            Request::PlaylistUpdate {
                id: "p".into(),
                name: None,
                items: Some(vec![]),
                interval_minutes: None,
                shuffle: Some(false),
                auto_rotate: Some(false),
                schedule: None,
                wait_video_end: None,
                change_while_paused: None,
                start_first: None,
                transition: None,
                clear_transition: false,
                hotkey: None,
                clear_hotkey: false,
                expected_revision: Some(2)
            }
        );
        let unchanged = decode::<RequestEnvelope>(br#"{"v":1,"cmd":"playlist-update","id":"p"}"#).unwrap().request;
        assert!(matches!(unchanged, Request::PlaylistUpdate { items: None, shuffle: None, auto_rotate: None, .. }));
        let assigned =
            decode::<RequestEnvelope>(br#"{"v":1,"cmd":"playlist-assign","playlist":"p","target":"default"}"#)
                .unwrap()
                .request;
        assert_eq!(
            assigned,
            Request::PlaylistAssign { playlist: Some("p".into()), target: ApplyTarget::Default, everywhere: false }
        );
        let clear = decode::<RequestEnvelope>(
            br#"{"v":1,"cmd":"playlist-assign","playlist":null,"target":{"space":{"space":"s"}}}"#,
        )
        .unwrap()
        .request;
        assert_eq!(
            clear,
            Request::PlaylistAssign {
                playlist: None,
                target: ApplyTarget::Space { space: "s".into() },
                everywhere: false
            }
        );
        let reordered = decode::<RequestEnvelope>(br#"{"v":1,"cmd":"playlist-update","id":"p","items":["b","a"]}"#)
            .unwrap()
            .request;
        assert!(matches!(reordered, Request::PlaylistUpdate { items: Some(items), .. } if items == ["b", "a"]));
        // Existing v1 request shapes are unchanged by adding named playlists.
        assert_eq!(
            decode::<RequestEnvelope>(br#"{"v":1,"cmd":"apply","item":null,"target":"default"}"#).unwrap().request,
            Request::Apply { item: None, target: ApplyTarget::Default, transition: None }
        );
    }

    #[test]
    fn malformed_playlist_wire_fields_are_rejected() {
        for wire in [
            &br#"{"v":1,"cmd":"playlist-create","name":"x","items":"not-an-array"}"#[..],
            &br#"{"v":1,"cmd":"playlist-create","name":"x","interval-minutes":-1}"#[..],
            &br#"{"v":1,"cmd":"playlist-update","id":"p","expected-revision":-1}"#[..],
            &br#"{"v":1,"cmd":"playlist-update","id":"p","shuffle":"false"}"#[..],
            &br#"{"v":1,"cmd":"playlist-delete"}"#[..],
            &br#"{"v":1,"cmd":"playlist-assign","playlist":"p","target":"invalid"}"#[..],
        ] {
            assert!(decode::<RequestEnvelope>(wire).is_err());
        }
    }

    #[test]
    fn schedule_shape_rejects_bad_minutes_order_duplicate_slots_and_empty_members() {
        let slot = |id: &str, minute, item: &str| DailySlot { id: id.into(), start_minute: minute, item: item.into() };
        let daily = |slots| PlaylistSchedule::Daily { slots };
        assert!(daily(vec![]).validate_shape().is_ok());
        assert!(daily(vec![slot("a", 0, "x"), slot("b", 1439, "x")]).validate_shape().is_ok());
        for slots in [
            vec![slot("a", 1, "x")],
            vec![slot("a", 0, "x"), slot("a", 1, "x")],
            vec![slot("a", 0, "x"), slot("b", 0, "y")],
            vec![slot("a", 0, "x"), slot("b", 1440, "y")],
            vec![slot("a", 0, "x"), slot("b", 120, "y"), slot("c", 60, "z")],
            vec![slot("a", 0, " ")],
            vec![slot("", 0, "x")],
        ] {
            assert!(daily(slots).validate_shape().is_err());
        }
        let full = (0..1440).map(|minute| slot(&minute.to_string(), minute, "x")).collect::<Vec<_>>();
        assert!(daily(full.clone()).validate_shape().is_ok());
        let mut too_many = full;
        too_many.push(slot("overflow", 1439, "x"));
        assert!(daily(too_many).validate_shape().is_err());
        assert!(
            PlaylistSchedule::Weekly { days: [Some("x".into()), None, None, None, None, None, Some("y".into())] }
                .validate_shape()
                .is_ok()
        );
        assert!(
            PlaylistSchedule::Weekly { days: [None, None, None, None, None, None, Some(" ".into())] }
                .validate_shape()
                .is_err()
        );
    }

    #[test]
    fn calendar_wire_keeps_explicit_false_and_clear_distinct_from_absence() {
        let wire = br#"{"v":1,"cmd":"playlist-update","id":"p","schedule":{"kind":"daily","slots":[{"id":"slot-a","start-minute":0,"item":"wall-a"},{"id":"slot-b","start-minute":120,"item":"wall-b"}]},"wait-video-end":false,"change-while-paused":true,"start-first":false,"clear-transition":true,"clear-hotkey":true,"expected-revision":7}"#;
        let envelope = decode::<RequestEnvelope>(wire).unwrap();
        assert!(matches!(&envelope.request, Request::PlaylistUpdate {
            schedule: Some(PlaylistSchedule::Daily { slots }), wait_video_end: Some(false),
            change_while_paused: Some(true), start_first: Some(false), transition: None, clear_transition: true,
            hotkey: None, clear_hotkey: true, expected_revision: Some(7), ..
        } if slots[1].start_minute == 120 && slots[1].item == "wall-b"));
        assert_eq!(serde_json::to_value(envelope).unwrap(), serde_json::from_slice::<Value>(wire).unwrap());
        let old = decode::<RequestEnvelope>(br#"{"v":1,"cmd":"playlist-update","id":"p"}"#).unwrap();
        assert!(matches!(
            &old.request,
            Request::PlaylistUpdate {
                schedule: None,
                wait_video_end: None,
                change_while_paused: None,
                start_first: None,
                transition: None,
                clear_transition: false,
                hotkey: None,
                clear_hotkey: false,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(old).unwrap(), json!({"v":1,"cmd":"playlist-update","id":"p"}));
    }

    #[test]
    fn malformed_calendar_shape_does_not_silently_decode_as_timer() {
        for schedule in [
            json!({"kind":"unknown"}),
            json!({"kind":"daily"}),
            json!({"kind":"daily","slots":[{"id":"a","start-minute":-1,"item":"b"}]}),
            json!({"kind":"daily","slots":[{"id":"a","start-minute":65536,"item":"b"}]}),
            json!({"kind":"daily","slots":[{"id":"a","start-minute":0,"item":"b","extra":true}]}),
            json!({"kind":"weekly","days":[null,null,null,null,null,null]}),
            json!({"kind":"weekly","days":[null,null,null,null,null,null,null,null]}),
            json!({"kind":"weekly","days":[null,null,null,null,null,null,42]}),
            json!({"kind":"manual","slots":[]}),
        ] {
            let wire = encode(&json!({"v":1,"cmd":"playlist-create","name":"x","schedule":schedule}));
            assert!(decode::<RequestEnvelope>(&wire).is_err(), "{schedule}");
        }
    }

    #[test]
    fn storage_mutations_never_default_to_consent_and_old_add_shape_remains_valid() {
        let migrate = decode::<RequestEnvelope>(br#"{"v":1,"cmd":"storage-migrate","plan":"p"}"#).unwrap().request;
        assert_eq!(migrate, Request::StorageMigrate { plan: "p".into(), consent: false });
        let make = decode::<RequestEnvelope>(br#"{"v":1,"cmd":"library-make-managed","id":"i"}"#).unwrap().request;
        assert_eq!(make, Request::LibraryMakeManaged { id: "i".into(), consent: false });
        let old =
            decode::<RequestEnvelope>(br#"{"v":1,"cmd":"library-add","paths":["/external/a.png"]}"#).unwrap().request;
        assert_eq!(old, Request::LibraryAdd { paths: vec!["/external/a.png".into()], folder: None });
        for wire in [
            &br#"{"v":1,"cmd":"storage-plan"}"#[..],
            &br#"{"v":1,"cmd":"storage-migrate","plan":123,"consent":true}"#[..],
            &br#"{"v":1,"cmd":"storage-migrate","plan":"p","consent":"true"}"#[..],
            &br#"{"v":1,"cmd":"storage-cancel"}"#[..],
            &br#"{"v":1,"cmd":"library-relink","id":"i"}"#[..],
        ] {
            assert!(decode::<RequestEnvelope>(wire).is_err());
        }
    }

    #[test]
    fn atomic_apply_and_persistence_wire_are_additive_without_implicit_everywhere() {
        let decode_request = |bytes: &[u8]| decode::<RequestEnvelope>(bytes).unwrap().request;
        assert_eq!(decode_request(br#"{"v":1,"cmd":"persistence-get"}"#), Request::PersistenceGet);
        assert_eq!(decode_request(br#"{"v":1,"cmd":"persistence-retry"}"#), Request::PersistenceRetry);
        assert_eq!(decode_request(br#"{"v":1,"cmd":"lock-follow-desktop"}"#), Request::LockFollowDesktop);
        assert_eq!(decode_request(br#"{"v":1,"cmd":"lock"}"#), Request::Lock);
        assert_eq!(
            decode_request(br#"{"v":1,"cmd":"apply","item":null,"target":"default"}"#),
            Request::Apply { item: None, target: ApplyTarget::Default, transition: None },
        );
        assert_eq!(
            decode_request(br#"{"v":1,"cmd":"apply-both","item":"a","target":"default"}"#),
            Request::ApplyBoth {
                item: "a".into(),
                target: ApplyTarget::Default,
                everywhere: false,
                time: None,
                transition: None
            },
        );
        for wire in [
            &br#"{"v":1,"cmd":"apply-both","target":"default"}"#[..],
            &br#"{"v":1,"cmd":"apply-both","item":null,"target":"default"}"#[..],
            &br#"{"v":1,"cmd":"apply-both","item":"a"}"#[..],
            &br#"{"v":1,"cmd":"apply-both","item":"a","target":"default","everywhere":"true"}"#[..],
            &br#"{"v":1,"cmd":"apply-both","item":"a","target":"default","time":"NaN"}"#[..],
        ] {
            assert!(decode::<RequestEnvelope>(wire).is_err());
        }
    }

    #[test]
    fn old_workshop_download_requests_remain_unfiled() {
        let old = br#"{"v":1,"cmd":"workshop-download","item":"3263183365","consent":true}"#;
        let envelope = decode::<RequestEnvelope>(old).expect("old client");
        assert_eq!(
            envelope.request,
            Request::WorkshopDownload { item: "3263183365".into(), consent: true, again: false, folder: None }
        );
    }

    #[test]
    fn privacy_recovery_only_admits_persistence_diagnostics_quit_and_lock() {
        let mut allowed = std::collections::BTreeSet::new();
        for request in every_request() {
            let command = serde_json::to_value(&request).unwrap()["cmd"].as_str().unwrap().to_owned();
            if request.allowed_during_privacy_recovery() {
                allowed.insert(command);
            }
        }
        assert_eq!(allowed, ["lock", "persistence-get", "persistence-retry", "quit"].map(str::to_owned).into());
        // In particular, even read-only projections can reveal a stale public
        // row that the committed/uncertain relocation actually made private.
        for request in [
            Request::Status,
            Request::Current,
            Request::LibraryList,
            Request::PlaylistList,
            Request::Desktop,
            Request::Windows,
            Request::Menu,
            Request::Downloads,
            Request::Properties { item: "fixture".into() },
        ] {
            assert!(!request.allowed_during_privacy_recovery());
        }
    }

    #[test]
    fn round_trip_every_request() {
        for request in every_request() {
            let envelope = RequestEnvelope::new(request.clone());
            let encoded = encode(&envelope);
            assert_eq!(encoded.last(), Some(&b'\n'));
            let decoded: RequestEnvelope = decode(&encoded).expect("decode");
            assert_eq!(decoded, envelope);
            assert_eq!(decoded.request, request);
        }
    }

    #[test]
    fn exact_serialization_limit_includes_newline_and_never_returns_partial_frame() {
        let value = json!({"text":"ü\n\t"});
        let expected = encode(&value);
        assert_eq!(encode_limited(&value, expected.len(), Error::TooLong).unwrap(), expected);
        assert!(matches!(encode_limited(&value, expected.len() - 1, Error::TooLong), Err(Error::TooLong)));
        assert!(matches!(encode_limited(&value, 1, Error::ResponseTooLong), Err(Error::ResponseTooLong)));
        let small = Response::ok(value);
        let small_frame = encode(&small);
        assert_eq!(decode_response_limited(&small_frame, small_frame.len()).unwrap(), small);
        assert!(matches!(decode_response_limited(&small_frame, small_frame.len() - 1), Err(Error::ResponseTooLong)));
        let large = Response::ok(json!({"text":"x".repeat(MAX_LINE + 64)}));
        let frame = encode_response(&large).unwrap();
        assert!(frame.len() > MAX_LINE);
        assert_eq!(decode_response(&frame).unwrap(), large);
    }

    #[test]
    fn ipc_workload_caps_preserve_boundary_and_reject_nonfinite_numbers() {
        let add = |count, path: String| Request::LibraryAdd { paths: vec![path; count], folder: None };
        assert!(add(MAX_IMPORT_PATHS, "a.png".into()).validate_ipc().is_ok());
        assert!(add(MAX_IMPORT_PATHS + 1, "a.png".into()).validate_ipc().is_err());
        assert!(add(1, "a".repeat(4096)).validate_ipc().is_ok());
        assert!(add(1, "a".repeat(4097)).validate_ipc().is_err());
        let remove = |count| Request::LibraryRemove { ids: vec!["a".into(); count] };
        assert!(remove(MAX_BULK_IDS).validate_ipc().is_ok());
        assert!(remove(MAX_BULK_IDS + 1).validate_ipc().is_err());
        let move_items = |count| Request::LibraryMove { ids: vec!["a".into(); count], folder: None };
        assert!(move_items(MAX_BULK_IDS).validate_ipc().is_ok());
        assert!(move_items(MAX_BULK_IDS + 1).validate_ipc().is_err());
        let playlist = |count| {
            serde_json::from_value::<Request>(json!({"cmd":"playlist-create","name":"Rain","items":vec!["a";count]}))
                .unwrap()
        };
        assert!(playlist(MAX_BULK_IDS).validate_ipc().is_ok());
        assert!(playlist(MAX_BULK_IDS + 1).validate_ipc().is_err());
        let daily = |count| {
            serde_json::from_value::<Request>(json!({"cmd":"playlist-create","name":"Rain","schedule":{"kind":"daily","slots":vec![json!({"id":"a","start-minute":0,"item":"a"});count]}})).unwrap()
        };
        // The transport guards cardinality; model separately checks IDs and order.
        assert!(daily(PlaylistSchedule::MAX_DAILY_SLOTS).validate_ipc().is_ok());
        assert!(daily(PlaylistSchedule::MAX_DAILY_SLOTS + 1).validate_ipc().is_err());
        let search = |text, category| Request::WorkshopSearch {
            text,
            category,
            kind: WorkshopKind::Any,
            sort: WorkshopSort::Relevance,
            mature: false,
            page: 1,
        };
        assert!(search("ü".repeat(1024), "c".repeat(MAX_WORKSHOP_CATEGORY_BYTES)).validate_ipc().is_ok());
        assert!(search("ü".repeat(1025), String::new()).validate_ipc().is_err());
        assert!(search(String::new(), "c".repeat(MAX_WORKSHOP_CATEGORY_BYTES + 1)).validate_ipc().is_err());
        let level = |volume| Request::SetItem { item: "a".into(), volume, speed: None, muted: None, still_time: None };
        assert!(level(Some(0.5)).validate_ipc().is_ok());
        assert!(level(Some(f32::NAN)).validate_ipc().is_err());
        assert!(level(Some(f32::INFINITY)).validate_ipc().is_err());
        assert!(level(None).validate_ipc().is_ok());
    }

    #[test]
    fn request_uses_kebab_verbs() {
        let encoded = encode(&RequestEnvelope::new(Request::LibraryList));
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"cmd\":\"library-list\""), "{text}");
        assert!(text.contains("\"v\":1"), "{text}");

        let encoded = encode(&RequestEnvelope::new(Request::TogglePause));
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"cmd\":\"toggle-pause\""), "{text}");
    }

    #[test]
    fn round_trip_ok_response() {
        let response = Response::ok(json!({ "paused": true }));
        let encoded = encode(&response);
        let decoded: Response = decode(&encoded).expect("decode");
        assert_eq!(decoded, response);
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"status\":\"ok\""), "{text}");
    }

    #[test]
    fn round_trip_error_frame() {
        let response = Response::err(ErrorCode::NotFound, "no such item");
        let encoded = encode(&response);
        let text = String::from_utf8(encoded.clone()).expect("utf8");
        assert!(text.contains("\"status\":\"err\""), "{text}");
        assert!(text.contains("\"code\":\"NOT_FOUND\""), "{text}");
        let decoded: Response = decode(&encoded).expect("decode");
        assert_eq!(decoded, response);
    }

    #[test]
    fn rejects_oversize() {
        let mut bytes = vec![b'"'; MAX_LINE + 16];
        bytes.push(b'\n');
        assert!(matches!(decode::<Request>(&bytes), Err(Error::TooLong)));
    }

    #[test]
    fn request_frame_limit_counts_whitespace_and_newline() {
        let request = RequestEnvelope::new(Request::Status);
        for size in [MAX_LINE - 1, MAX_LINE, MAX_LINE + 1] {
            let mut wire = encode(&request);
            assert_eq!(wire.pop(), Some(b'\n'));
            wire.resize(size - 1, b' ');
            wire.push(b'\n');
            if size > MAX_LINE {
                assert!(matches!(decode::<RequestEnvelope>(&wire), Err(Error::TooLong)));
            } else {
                assert_eq!(decode::<RequestEnvelope>(&wire).unwrap(), request);
            }
        }
        let mut leading = vec![b' '; MAX_LINE];
        leading.extend(encode(&request));
        assert!(matches!(decode::<RequestEnvelope>(&leading), Err(Error::TooLong)));
    }

    #[test]
    fn malformed_input_corpus_is_bounded_and_rejects_bad_json() {
        let mut nested = br#"{"v":1,"cmd":"settings-set","patch":"#.to_vec();
        nested.extend(std::iter::repeat_n(b'[', 1024));
        nested.extend_from_slice(b"0");
        nested.extend(std::iter::repeat_n(b']', 1024));
        nested.extend_from_slice(b"}\n");
        for wire in [
            &nested[..],
            &b"{\"v\":1,\"cmd\":\"status\",\"bad\":\xff}\n"[..],
            &b"{\"v\":1,\"cmd\":\"status\"}{}\n"[..],
            &b"{\"v\":-1,\"cmd\":\"status\"}\n"[..],
            &b"{\"v\":1,\"cmd\":\"library-add\",\"paths\":true}\n"[..],
        ] {
            assert!(matches!(decode::<RequestEnvelope>(wire), Err(Error::Malformed(_))));
        }
    }

    #[test]
    fn seeded_wire_mutations_preserve_round_trip_for_accepted_requests() {
        fn next_byte(seed: &mut u32) -> u8 {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            return seed.to_le_bytes()[0];
        }
        fn check(wire: &[u8], seed: u32, case: usize, corpus: &str) {
            if let Ok(parsed) = decode::<RequestEnvelope>(wire) {
                let canonical = encode(&parsed);
                assert_eq!(canonical.last(), Some(&b'\n'), "seed={seed} case={case} corpus={corpus}");
                let restored = decode::<RequestEnvelope>(&canonical)
                    .unwrap_or_else(|error| panic!("seed={seed} case={case} corpus={corpus}: {error}"));
                assert_eq!(restored, parsed, "seed={seed} case={case} corpus={corpus}");
            }
        }

        let corpus: Vec<Vec<u8>> =
            every_request().into_iter().map(|request| encode(&RequestEnvelope::new(request))).collect();
        let initial_seed = match std::env::var("LIVEWALL_QA_SEED") {
            Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
            Err(std::env::VarError::NotPresent) => 0x6c77_5431,
            Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
        };
        assert_ne!(initial_seed, 0, "LIVEWALL_QA_SEED must be nonzero");
        println!("wire property seed={initial_seed}; reproduce with LIVEWALL_QA_SEED={initial_seed}");
        let mut seed = initial_seed;
        for case in 0..512 {
            let source = &corpus[usize::from(next_byte(&mut seed)) % corpus.len()];
            let mut wire = source.clone();
            let position = usize::from(next_byte(&mut seed)) % wire.len();
            match next_byte(&mut seed) % 4 {
                0 => wire[position] = next_byte(&mut seed),
                1 => wire.truncate(position),
                2 => wire.insert(position, next_byte(&mut seed)),
                _ => wire.extend_from_slice(b" \r\n"),
            }
            check(&wire, initial_seed, case, "mutated request");
            let length = usize::from(next_byte(&mut seed));
            let random: Vec<u8> = (0..length).map(|_| next_byte(&mut seed)).collect();
            check(&random, initial_seed, case, "arbitrary bytes");
        }
    }

    #[test]
    fn long_answers_are_read() {
        let titles: Vec<String> = (0..MAX_LINE / 8).map(|index| format!("wallpaper {index}")).collect();
        let answer = Response::ok(json!({ "items": titles }));
        let bytes = encode(&answer);
        assert!(bytes.len() > MAX_LINE);
        assert_eq!(decode_response(&bytes).expect("answer"), answer);
    }

    #[test]
    fn rejects_malformed() {
        assert!(matches!(decode::<Request>(b"not json\n"), Err(Error::Malformed(_))));
        assert!(matches!(decode::<Request>(b"\n"), Err(Error::Malformed(_))));
        assert!(matches!(decode::<Request>(b"{\"cmd\":\"bogus\"}\n"), Err(Error::Malformed(_))));
    }

    #[test]
    fn geometry_default_is_identity() {
        let g = Geometry::default();
        assert_eq!((g.x, g.y, g.zoom), (0.0, 0.0, 1.0));
    }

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
        hotkeys.set(HotkeyAction::ToggleMute, Some(KeyCombo::new("M", vec![Modifier::Control])));
        assert_eq!(hotkeys.mute.as_ref().unwrap().modifiers, vec![Modifier::Control]);
    }

    #[test]
    fn hotkeys_partial_object_leaves_missing_actions_unbound() {
        let hotkeys: Hotkeys =
            serde_json::from_str(r#"{"pause":{"key":"P","modifiers":["control"]}}"#).expect("partial");
        assert!(hotkeys.pause.is_some());
        assert!(hotkeys.next.is_none());
        assert!(hotkeys.random.is_none());
    }

    #[test]
    fn lock_hotkey_defaults_when_missing_and_honors_explicit_null() {
        let missing: Hotkeys = serde_json::from_str("{}").expect("missing");
        let combo = missing.lock.expect("default lock combo");
        assert_eq!(combo.key, "x");
        assert_eq!(combo.modifiers, vec![Modifier::Control, Modifier::Option, Modifier::Command]);
        let cleared: Hotkeys = serde_json::from_str(r#"{"lock":null}"#).expect("null");
        assert!(cleared.lock.is_none());
        assert_eq!(Hotkeys::default().get(HotkeyAction::Lock), Hotkeys::with_default_lock().lock.as_ref());
    }

    #[test]
    fn locked_error_code_uses_screaming_snake_wire_name() {
        let encoded = encode(&Response::err(ErrorCode::Locked, "locked"));
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"code\":\"LOCKED\""), "{text}");
    }

    #[test]
    fn transition_kinds_use_kebab_wire_names() {
        for kind in TransitionKind::ALL {
            let text = serde_json::to_string(&kind).expect("serialize");
            assert_eq!(text, format!("\"{}\"", kind.as_str()), "{kind:?}");
            let back: TransitionKind = serde_json::from_str(&text).expect("deserialize");
            assert_eq!(back, kind);
        }
    }

    #[test]
    fn pos_parses_aliases_fractions_and_pixels() {
        assert_eq!(Pos::parse("center").unwrap(), Pos { x: Axis::Fraction(0.5), y: Axis::Fraction(0.5) });
        assert_eq!(Pos::parse("TOP-LEFT").unwrap(), Pos { x: Axis::Fraction(0.0), y: Axis::Fraction(1.0) });
        assert_eq!(Pos::parse("0.25,0.75").unwrap(), Pos { x: Axis::Fraction(0.25), y: Axis::Fraction(0.75) });
        assert_eq!(Pos::parse("100, 200").unwrap(), Pos { x: Axis::Pixels(100), y: Axis::Pixels(200) });
        assert_eq!(Pos::parse("0.5,100").unwrap(), Pos { x: Axis::Fraction(0.5), y: Axis::Pixels(100) });
        assert!(Pos::parse("bogus").is_err());
        assert!(Pos::parse("1,2,3").is_err());
        assert!(Pos::parse("0.5,x").is_err());
    }

    #[test]
    fn pos_round_trips_through_a_string() {
        for text in ["center", "0.25,0.75", "100,200", "0.0,1.0"] {
            let pos = Pos::parse(text).expect("parse");
            let encoded = serde_json::to_string(&pos).expect("serialize");
            let decoded: Pos = serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded, pos, "{text}");
        }
        assert_eq!(serde_json::to_string(&Pos::center()).unwrap(), "\"0.5,0.5\"");
        assert_eq!(
            serde_json::to_string(&Pos { x: Axis::Fraction(1.0), y: Axis::Fraction(0.0) }).unwrap(),
            "\"1.0,0.0\""
        );
        assert_eq!(serde_json::to_string(&Pos { x: Axis::Pixels(10), y: Axis::Pixels(20) }).unwrap(), "\"10,20\"");
    }

    #[test]
    fn transition_numbers_are_safe_even_for_extreme_wire_values() {
        for coordinate in ["NaN,0", "0,inf", "-infinity,0"] {
            assert!(Pos::parse(coordinate).is_err());
            assert!(serde_json::from_value::<Transition>(json!({"pos":coordinate})).is_err());
        }
        assert!(parse_bezier("0.5,NaN,0.5,1").is_err());
        assert!(parse_wave("inf,30").is_err());
        let mut transition: Transition = serde_json::from_value(json!({
            "duration":1e300, "angle":-450,
            "bezier":[-5,1e300,20,-1e300],"wave":[1e300,-10],"pos":"1e300,9223372036854775807"
        }))
        .expect("valid but extreme JSON");
        transition.normalize();
        assert_eq!(transition.duration, Some(3600.0));
        assert_eq!(transition.angle, Some(270.0));
        assert_eq!(transition.bezier, Some([0.0, 16.0, 1.0, -16.0]));
        assert_eq!(transition.wave, Some([32_768.0, 0.0]));
        assert_eq!(transition.pos, Some(Pos { x: Axis::Fraction(16.0), y: Axis::Pixels(1_048_576) }));
        assert!(serde_json::to_value(&transition).is_ok());
    }

    #[test]
    fn bezier_and_wave_parsing() {
        let bezier = parse_bezier("0.54,0,0.34,0.99").expect("bezier");
        for (got, want) in bezier.into_iter().zip([0.54, 0.0, 0.34, 0.99]) {
            assert!((got - want).abs() < 1e-9, "{got} != {want}");
        }
        assert!(parse_bezier("0.5,0.5,0.5").is_err());
        assert!(parse_bezier("a,b,c,d").is_err());
        let wave = parse_wave("20,20").expect("wave");
        assert!((wave[0] - 20.0).abs() < 1e-9 && (wave[1] - 20.0).abs() < 1e-9);
        let wave = parse_wave("30x40").expect("wave");
        assert!((wave[0] - 30.0).abs() < 1e-9 && (wave[1] - 40.0).abs() < 1e-9);
        assert!(parse_wave("20").is_err());
    }

    #[test]
    fn transition_object_round_trips_and_omits_empty_fields() {
        let empty = Transition::default();
        assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");
        let full = Transition {
            kind: Some(TransitionKind::Wave),
            duration: Some(2.5),
            bezier: Some([0.1, 0.2, 0.3, 0.4]),
            angle: Some(90.0),
            pos: Some(Pos::parse("bottom-right").unwrap()),
            invert_y: Some(true),
            wave: Some([12.0, 34.0]),
        };
        let text = serde_json::to_string(&full).expect("serialize");
        let back: Transition = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back, full);
    }

    #[test]
    fn transition_rejects_bad_bezier_length() {
        assert!(serde_json::from_str::<Transition>(r#"{"bezier":[0.1,0.2,0.3]}"#).is_err());
        assert!(serde_json::from_str::<Transition>(r#"{"pos":"nonsense"}"#).is_err());
        assert!(serde_json::from_str::<Transition>(r#"{"kind":"spiral"}"#).is_err());
    }

    #[test]
    fn next_verb_omits_default_transition() {
        let encoded = encode(&RequestEnvelope::new(Request::Next { transition: None }));
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"cmd\":\"next\""), "{text}");
    }
}
