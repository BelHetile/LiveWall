use std::collections::BTreeMap;

use proto::{ApplyTarget, FillMode, Geometry, Hotkeys, Transition};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::playlist::{Playlist, PlaylistId, Run};
use crate::style::{Rgba, Tag};

pub const LIBRARY_VERSION: u32 = 1;

pub type ItemId = Uuid;
pub type FolderId = Uuid;

fn default_true() -> bool {
    return true;
}

fn default_one() -> f32 {
    return 1.0;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ItemKind {
    #[default]
    Video,
    Gif,
    Image,
    Scene,
    Web,
}

impl ItemKind {
    pub fn is_animated(self) -> bool {
        return matches!(self, Self::Video | Self::Gif | Self::Scene | Self::Web);
    }

    pub fn is_folder(self) -> bool {
        return matches!(self, Self::Scene | Self::Web);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct Item {
    pub id: ItemId,
    pub kind: ItemKind,
    pub path: String,
    pub title: String,
    pub added_at: jiff::Timestamp,
    #[serde(default)]
    pub folder: Option<FolderId>,
    #[serde(default)]
    pub mode: FillMode,
    #[serde(default)]
    pub modes: BTreeMap<FillMode, Geometry>,
    #[serde(default = "default_one")]
    pub volume: f32,
    #[serde(default = "default_one")]
    pub speed: f32,
    #[serde(default = "default_true")]
    pub muted: bool,
    #[serde(default)]
    pub still_time: f32,
    #[serde(default)]
    pub optimized: bool,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub fps: f64,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub audio_codec: Option<String>,
    #[serde(default)]
    pub hdr: bool,
    #[serde(default = "default_true")]
    pub playable: bool,
    #[serde(default)]
    pub needs_optimize: bool,
    #[serde(default)]
    pub optimize_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<ItemHotkey>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub favorite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_at: Option<jiff::Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workshop: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemHotkey {
    pub combo: proto::KeyCombo,
    #[serde(default)]
    pub scope: proto::HotkeyScope,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: FolderId,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon<'a> {
    Symbol(&'a str),
    Image(&'a str),
}

pub const SYMBOL_PREFIX: &str = "symbol:";
pub const IMAGE_PREFIX: &str = "image:";

impl<'a> Icon<'a> {
    pub fn parse(value: &'a str) -> Option<Self> {
        if let Some(name) = value.strip_prefix(SYMBOL_PREFIX) {
            let valid = !name.is_empty()
                && name.len() <= 64
                && name.chars().all(|character| {
                    character.is_ascii_lowercase() || character.is_ascii_digit() || character == '.'
                });
            return valid.then_some(Self::Symbol(name));
        }
        if let Some(file) = value.strip_prefix(IMAGE_PREFIX) {
            let valid = !file.is_empty()
                && !file.starts_with('.')
                && std::path::Path::new(file)
                    .extension()
                    .is_some_and(|extension| extension == "png")
                && file.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
                });
            return valid.then_some(Self::Image(file));
        }
        return None;
    }
}

pub fn parse_color(value: &str) -> Option<String> {
    if let Some(tag) = Tag::parse(value) {
        return Some(tag.id().to_string());
    }
    let hex = value.trim().strip_prefix('#').unwrap_or(value.trim());
    let valid = hex.len() == 6 && hex.chars().all(|character| character.is_ascii_hexdigit());
    return valid.then(|| format!("#{}", hex.to_ascii_uppercase()));
}

const OLD_PRESETS: [&str; 8] = [
    "#D9785A", "#D9A441", "#7FA77F", "#5E8C6A", "#6A8CC4", "#9C88C9", "#C97C8C", "#9C7055",
];

impl Library {
    pub fn style_folder(
        &mut self,
        id: FolderId,
        icon: Option<String>,
        color: Option<String>,
    ) -> bool {
        let Some(folder) = self.folder_mut(id) else {
            return false;
        };
        folder.icon = icon;
        folder.color = color;
        return true;
    }

    pub fn migrate_colors(&mut self) -> bool {
        let mut changed = false;
        for folder in &mut self.folders {
            let Some(color) = folder
                .color
                .as_deref()
                .filter(|color| OLD_PRESETS.contains(color))
            else {
                continue;
            };
            if let Some(rgba) = Rgba::parse(color) {
                folder.color = Some(Tag::nearest(rgba).id().to_string());
                changed = true;
            }
        }
        return changed;
    }

    pub fn drop_icon(&mut self, icon: &str) -> usize {
        let mut cleared = 0;
        for folder in &mut self.folders {
            if folder.icon.as_deref() == Some(icon) {
                folder.icon = None;
                cleared += 1;
            }
        }
        return cleared;
    }
}

impl Item {
    pub fn picture(&self) -> String {
        if !self.kind.is_folder() {
            return self.path.clone();
        }
        return std::path::Path::new(&self.path)
            .join(scene::COVER)
            .to_string_lossy()
            .into_owned();
    }

    pub fn geometry(&self) -> Geometry {
        return self.modes.get(&self.mode).copied().unwrap_or_default();
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Assignment {
    #[serde(default)]
    pub item: Option<ItemId>,
    #[serde(default)]
    pub geometry_override: Option<Geometry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LockAssignment {
    pub item: ItemId,
    #[serde(default)]
    pub time: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Placement {
    #[serde(default)]
    pub default: Assignment,
    #[serde(default)]
    pub spaces: BTreeMap<String, Assignment>,
    #[serde(default)]
    pub lock: Option<LockAssignment>,
    #[serde(default)]
    pub safe_default: Option<ItemId>,
    #[serde(default)]
    pub safe: BTreeMap<String, ItemId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shortcut_back: BTreeMap<String, ItemId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut_lock_back: Option<LockAssignment>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shortcut_unlinked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<Run>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub runs: BTreeMap<String, Run>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub v: u32,
    pub items: Vec<Item>,
    pub folders: Vec<Folder>,
    pub playlists: Vec<Playlist>,
    pub placement: Placement,
}

impl Placement {
    pub fn run_target(&self, space: Option<&str>) -> Option<ApplyTarget> {
        if let Some(space) = space {
            if self.runs.contains_key(space) {
                return Some(ApplyTarget::Space {
                    space: space.to_string(),
                });
            }
            if self
                .spaces
                .get(space)
                .is_some_and(|assignment| assignment.item.is_some())
            {
                return None;
            }
        }
        return self.run.as_ref().map(|_| ApplyTarget::Default);
    }
}

impl Default for Library {
    fn default() -> Self {
        return Self {
            v: LIBRARY_VERSION,
            items: Vec::new(),
            folders: Vec::new(),
            playlists: Vec::new(),
            placement: Placement::default(),
        };
    }
}

impl Library {
    pub fn create_folder(&mut self, name: String) -> FolderId {
        let id = Uuid::new_v4();
        self.folders.push(Folder {
            id,
            name,
            icon: None,
            color: None,
            locked: false,
            hidden: false,
        });
        return id;
    }

    pub fn item(&self, id: ItemId) -> Option<&Item> {
        return self.items.iter().find(|item| item.id == id);
    }

    pub fn item_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        return self.items.iter_mut().find(|item| item.id == id);
    }

    pub fn folder(&self, id: FolderId) -> Option<&Folder> {
        return self.folders.iter().find(|folder| folder.id == id);
    }

    pub fn folder_mut(&mut self, id: FolderId) -> Option<&mut Folder> {
        return self.folders.iter_mut().find(|folder| folder.id == id);
    }

    pub fn playlist(&self, id: PlaylistId) -> Option<&Playlist> {
        return self.playlists.iter().find(|playlist| playlist.id == id);
    }

    pub fn playlist_mut(&mut self, id: PlaylistId) -> Option<&mut Playlist> {
        return self.playlists.iter_mut().find(|playlist| playlist.id == id);
    }

    pub fn lock_assignment(&self, item: ItemId, time: Option<f32>) -> Option<LockAssignment> {
        let entry = self.item(item)?;
        return Some(LockAssignment {
            item,
            time: time.unwrap_or(entry.still_time).max(0.0),
        });
    }

    pub fn rename_item(&mut self, id: ItemId, title: String) -> bool {
        let Some(item) = self.item_mut(id) else {
            return false;
        };
        item.title = title;
        return true;
    }

    pub fn mark_used(&mut self, id: ItemId) {
        if let Some(item) = self.item_mut(id) {
            item.used_at = Some(jiff::Timestamp::now());
        }
    }

    pub fn move_items(&mut self, ids: &[ItemId], folder: Option<FolderId>) -> usize {
        let mut moved = 0usize;
        for item in &mut self.items {
            if ids.contains(&item.id) {
                item.folder = folder;
                moved += 1;
            }
        }
        return moved;
    }

    pub fn has_folder(&self, id: FolderId) -> bool {
        return self.folder(id).is_some();
    }

    pub fn rename_folder(&mut self, id: FolderId, name: String) -> bool {
        let Some(folder) = self.folder_mut(id) else {
            return false;
        };
        folder.name = name;
        return true;
    }

    pub fn delete_folder(&mut self, id: FolderId) -> Option<usize> {
        let before = self.folders.len();
        self.folders.retain(|folder| folder.id != id);
        if self.folders.len() == before {
            return None;
        }
        let mut moved = 0usize;
        for item in &mut self.items {
            if item.folder == Some(id) {
                item.folder = None;
                moved += 1;
            }
        }
        return Some(moved);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RuleScope {
    #[default]
    Running,
    Frontmost,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppRule {
    pub bundle_id: String,
    #[serde(default)]
    pub scope: RuleScope,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tools {
    pub install_consent: bool,
}

impl Default for Tools {
    fn default() -> Self {
        return Self {
            install_consent: false,
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Privacy {
    pub lock_on_screen_lock: bool,
    pub lock_on_display: bool,
    pub lock_on_idle: bool,
    pub idle_minutes: u32,
    pub hide_desktop: bool,
}

impl Default for Privacy {
    fn default() -> Self {
        return Self {
            lock_on_screen_lock: true,
            lock_on_display: true,
            lock_on_idle: false,
            idle_minutes: 15,
            hide_desktop: true,
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AppearanceMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Appearance {
    pub mode: AppearanceMode,
    pub list: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    #[default]
    Large,
    Small,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SortBy {
    #[default]
    Added,
    Name,
    Size,
    Used,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Sort {
    pub by: SortBy,
    pub ascending: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Browse {
    pub layout: Layout,
    pub sort: Sort,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Settings {
    pub muted: bool,
    pub volume: f32,
    pub speed: f32,
    pub pause_when_focused: bool,
    pub pause_when_maximized: bool,
    pub pause_when_fullscreen: bool,
    pub pause_when_hot: bool,
    pub app_rules: Vec<AppRule>,
    pub optimize_on_import: bool,
    pub optimize_fps_limit: u32,
    pub stop_after_seconds: u32,
    pub launch_at_login: bool,
    pub open_library_at_launch: bool,
    pub hotkeys: Hotkeys,
    pub tools: Tools,
    pub transition: Transition,
    pub appearance: Appearance,
    pub browse: Browse,
    pub privacy: Privacy,
    pub scenes: Scenes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scenes {
    pub fps_limit: u32,
    pub listen: bool,
    pub assets_folder: Option<String>,
}

impl Default for Scenes {
    fn default() -> Self {
        return Self {
            fps_limit: 30,
            listen: true,
            assets_folder: None,
        };
    }
}

impl Default for Settings {
    fn default() -> Self {
        return Self {
            muted: true,
            volume: 1.0,
            speed: 1.0,
            pause_when_focused: false,
            pause_when_maximized: true,
            pause_when_fullscreen: true,
            pause_when_hot: true,
            app_rules: Vec::new(),
            optimize_on_import: true,
            optimize_fps_limit: 30,
            stop_after_seconds: 30,
            launch_at_login: false,
            open_library_at_launch: true,
            hotkeys: Hotkeys::default(),
            tools: Tools::default(),
            transition: Transition::default(),
            appearance: Appearance::default(),
            browse: Browse::default(),
            privacy: Privacy::default(),
            scenes: Scenes::default(),
        };
    }
}

impl Settings {
    pub fn normalize(&mut self) {
        self.volume = self.volume.clamp(0.0, 1.0);
        self.speed = self.speed.clamp(0.25, 4.0);
        self.optimize_fps_limit = self.optimize_fps_limit.clamp(15, 120);
        self.privacy.idle_minutes = self.privacy.idle_minutes.clamp(1, 1440);
        self.scenes.fps_limit = self.scenes.fps_limit.clamp(10, 120);
        self.transition.normalize();
    }
}

pub fn apply_patch(settings: &mut Settings, patch: &Value) -> Result<(), String> {
    let mut base = serde_json::to_value(&*settings).map_err(|error| error.to_string())?;
    merge_patch(&mut base, patch);
    let mut merged: Settings = serde_json::from_value(base).map_err(|error| error.to_string())?;
    merged.normalize();
    *settings = merged;
    return Ok(());
}

pub(crate) fn merge_patch(target: &mut Value, patch: &Value) {
    let Some(patch_map) = patch.as_object() else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(serde_json::Map::new());
    }
    let Some(target_map) = target.as_object_mut() else {
        return;
    };
    for (key, value) in patch_map {
        if value.is_null() {
            target_map.remove(key);
        } else {
            merge_patch(target_map.entry(key.clone()).or_insert(Value::Null), value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_defaults_from_empty_object() {
        let settings: Settings = serde_json::from_str("{}").expect("empty object");
        assert!(settings.muted);
        assert!((settings.volume - 1.0).abs() < f32::EPSILON);
        assert!((settings.speed - 1.0).abs() < f32::EPSILON);
        assert!(settings.pause_when_maximized);
        assert!(settings.pause_when_fullscreen);
        assert!(settings.pause_when_hot);
        assert!(!settings.pause_when_focused);
        assert!(settings.optimize_on_import);
        assert_eq!(settings.optimize_fps_limit, 30);
        assert_eq!(settings.stop_after_seconds, 30);
        assert!(!settings.launch_at_login);
        assert_eq!(settings.hotkeys, Hotkeys::default());
    }

    #[test]
    fn settings_partial_object_keeps_other_defaults() {
        let settings: Settings = serde_json::from_str(
            r#"{"volume":0.5,"pause_when_focused":true,"auto_rotate":true,"rotate_minutes":5,"shuffle":true}"#,
        )
        .expect("partial");
        assert!((settings.volume - 0.5).abs() < f32::EPSILON);
        assert!(settings.pause_when_focused);
        assert!(settings.muted);
        assert_eq!(settings.stop_after_seconds, 30);
    }

    #[test]
    fn normalize_clamps_fps_limit() {
        let mut settings = Settings {
            optimize_fps_limit: 999,
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.optimize_fps_limit, 120);
        let mut settings = Settings {
            optimize_fps_limit: 1,
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.optimize_fps_limit, 15);
    }

    #[test]
    fn library_defaults_from_empty_object() {
        let library: Library = serde_json::from_str("{}").expect("empty object");
        assert_eq!(library, Library::default());
        assert_eq!(library.v, LIBRARY_VERSION);
    }

    #[test]
    fn legacy_per_display_placement_is_dropped() {
        let library: Library = serde_json::from_str(
            r#"{"v":1,"placement":{"default":{"item":null},"displays":{"D":{"item":"11111111-1111-1111-1111-111111111111"}},"spaces":{"S":{"item":null}}}}"#,
        )
        .expect("legacy placement");
        assert_eq!(library.placement.spaces.len(), 1);
        assert!(library.placement.spaces.contains_key("S"));
    }

    #[test]
    fn item_round_trips() {
        let item = Item {
            id: Uuid::nil(),
            kind: ItemKind::Video,
            path: "/tmp/a.mp4".into(),
            title: "A".into(),
            added_at: jiff::Timestamp::UNIX_EPOCH,
            folder: None,
            mode: FillMode::Fill,
            modes: BTreeMap::from([(
                FillMode::Custom,
                Geometry {
                    x: 0.1,
                    y: 0.2,
                    zoom: 1.5,
                },
            )]),
            volume: 0.5,
            speed: 2.0,
            muted: false,
            still_time: 4.0,
            optimized: true,
            width: 3840,
            height: 2160,
            duration: 12.5,
            fps: 30.0,
            codec: Some("hvc1".into()),
            audio_codec: Some("aac".into()),
            hdr: true,
            playable: true,
            needs_optimize: false,
            optimize_reason: None,
            workshop: None,
            properties: BTreeMap::new(),
            bytes: None,
            hotkey: Some(ItemHotkey {
                combo: proto::KeyCombo::new("1", vec![proto::Modifier::Control]),
                scope: proto::HotkeyScope::Both,
            }),
            favorite: true,
            used_at: Some(jiff::Timestamp::UNIX_EPOCH),
        };
        let text = serde_json::to_string(&item).expect("serialize");
        let back: Item = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(item, back);
    }

    fn sample_item() -> Item {
        return Item {
            id: Uuid::new_v4(),
            kind: ItemKind::Video,
            path: "/tmp/a.mp4".into(),
            title: "A".into(),
            added_at: jiff::Timestamp::UNIX_EPOCH,
            folder: None,
            mode: FillMode::Fill,
            modes: BTreeMap::new(),
            volume: 1.0,
            speed: 1.0,
            muted: true,
            still_time: 0.0,
            optimized: false,
            width: 0,
            height: 0,
            duration: 0.0,
            fps: 0.0,
            codec: None,
            audio_codec: None,
            hdr: false,
            playable: true,
            needs_optimize: false,
            optimize_reason: None,
            workshop: None,
            properties: BTreeMap::new(),
            bytes: None,
            hotkey: None,
            favorite: false,
            used_at: None,
        };
    }

    #[test]
    fn shortcut_fields_default_for_legacy_library_and_round_trip() {
        let legacy: Library = serde_json::from_str(
            r#"{"items":[{"id":"11111111-1111-1111-1111-111111111111","kind":"video","path":"/a.mp4","title":"A","added_at":"1970-01-01T00:00:00Z"}],"placement":{"default":{"item":null}}}"#,
        )
        .expect("legacy");
        assert!(legacy.items[0].hotkey.is_none());
        assert!(legacy.placement.shortcut_back.is_empty());
        assert!(legacy.placement.shortcut_lock_back.is_none());
        let written = serde_json::to_string(&legacy).expect("serialize");
        assert!(!written.contains("hotkey"));
        assert!(!written.contains("shortcut_back"));
        assert!(!written.contains("shortcut_lock_back"));

        let mut library = Library::default();
        let mut item = sample_item();
        item.hotkey = Some(ItemHotkey {
            combo: proto::KeyCombo::new("2", vec![proto::Modifier::Command]),
            scope: proto::HotkeyScope::Lock,
        });
        let id = item.id;
        library.items.push(item);
        library.placement.shortcut_back.insert("S".into(), id);
        library.placement.shortcut_lock_back = Some(LockAssignment {
            item: id,
            time: 2.5,
        });
        let text = serde_json::to_string(&library).expect("serialize");
        let back: Library = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back, library);
    }

    #[test]
    fn run_target_finds_the_run_shown_on_a_desktop() {
        let run = |id: Uuid| Run {
            playlist: id,
            entry: id,
            round: Vec::new(),
            clock: crate::playlist::Clock::Idle,
        };
        let mut placement = Placement::default();
        assert_eq!(placement.run_target(None), None);
        assert_eq!(placement.run_target(Some("a")), None);
        placement.run = Some(run(Uuid::new_v4()));
        assert_eq!(placement.run_target(None), Some(ApplyTarget::Default));
        assert_eq!(placement.run_target(Some("a")), Some(ApplyTarget::Default));
        placement.spaces.insert(
            "a".into(),
            Assignment {
                item: Some(Uuid::new_v4()),
                ..Assignment::default()
            },
        );
        assert_eq!(placement.run_target(Some("a")), None);
        placement.runs.insert("a".into(), run(Uuid::new_v4()));
        assert_eq!(
            placement.run_target(Some("a")),
            Some(ApplyTarget::Space { space: "a".into() })
        );
        placement.run = None;
        assert_eq!(placement.run_target(Some("b")), None);
    }

    #[test]
    fn library_without_playlists_loads() {
        let library: Library = serde_json::from_str(
            r#"{"v":1,"items":[],"folders":[],"placement":{"default":{"item":null},"spaces":{"S":{"item":null}}}}"#,
        )
        .expect("old library");
        assert!(library.playlists.is_empty());
        assert!(library.placement.run.is_none());
        assert!(library.placement.runs.is_empty());
        let written = serde_json::to_string(&library.placement).expect("serialize");
        assert!(!written.contains("run"));
    }

    #[test]
    fn folder_delete_moves_items_to_root() {
        let mut library = Library::default();
        let folder = library.create_folder("Trips".into());
        assert!(library.has_folder(folder));
        let mut item = sample_item();
        item.folder = Some(folder);
        let id = item.id;
        library.items.push(item);
        assert_eq!(library.move_items(&[id], Some(folder)), 1);
        assert_eq!(library.items[0].folder, Some(folder));
        assert!(library.rename_folder(folder, "Holidays".into()));
        assert_eq!(library.folders[0].name, "Holidays");
        assert_eq!(library.delete_folder(folder), Some(1));
        assert!(!library.has_folder(folder));
        assert_eq!(library.items.len(), 1);
        assert_eq!(library.items[0].folder, None);
        assert_eq!(library.delete_folder(folder), None);
    }

    #[test]
    fn folder_flags_default_to_false_for_legacy_folders() {
        let folder: Folder =
            serde_json::from_str(r#"{"id":"11111111-1111-1111-1111-111111111111","name":"x"}"#)
                .expect("legacy folder");
        assert!(!folder.locked);
        assert!(!folder.hidden);
    }

    #[test]
    fn placement_history_defaults_from_legacy_placement() {
        let library: Library =
            serde_json::from_str(r#"{"placement":{"default":{"item":null}}}"#).expect("legacy");
        assert!(library.placement.safe_default.is_none());
        assert!(library.placement.safe.is_empty());
    }

    #[test]
    fn privacy_defaults_and_patch() {
        let settings: Settings = serde_json::from_str("{}").expect("empty object");
        assert_eq!(settings.privacy, Privacy::default());
        assert!(settings.privacy.lock_on_screen_lock);
        assert!(settings.privacy.lock_on_display);
        assert!(!settings.privacy.lock_on_idle);
        assert_eq!(settings.privacy.idle_minutes, 15);
        let mut settings = settings;
        apply_patch(
            &mut settings,
            &serde_json::json!({ "privacy": { "lock_on_idle": true, "idle_minutes": 0 } }),
        )
        .expect("patch");
        assert!(settings.privacy.lock_on_idle);
        assert_eq!(settings.privacy.idle_minutes, 1);
        assert!(settings.privacy.lock_on_display);
        apply_patch(
            &mut settings,
            &serde_json::json!({ "privacy": { "idle_minutes": null } }),
        )
        .expect("reset");
        assert_eq!(settings.privacy.idle_minutes, 15);
    }

    #[test]
    fn rename_item_reports_missing() {
        let mut library = Library::default();
        assert!(!library.rename_item(Uuid::new_v4(), "x".into()));
        let item = sample_item();
        let id = item.id;
        library.items.push(item);
        assert!(library.rename_item(id, "New".into()));
        assert_eq!(library.items[0].title, "New");
    }

    #[test]
    fn merge_patch_nests_objects_and_deletes_nulls() {
        let mut settings = Settings::default();
        settings.hotkeys.random = Some(proto::KeyCombo::new("r", vec![proto::Modifier::Control]));
        apply_patch(
            &mut settings,
            &serde_json::json!({
                "volume": 0.25,
                "hotkeys": { "random": null },
                "tools": { "install_consent": true },
            }),
        )
        .expect("patch");
        assert!((settings.volume - 0.25).abs() < f32::EPSILON);
        assert!(settings.hotkeys.random.is_none());
        assert!(settings.hotkeys.next.is_some());
        assert!(settings.tools.install_consent);
        assert!(settings.optimize_on_import);
    }

    #[test]
    fn merge_patch_null_resets_fields_to_default() {
        let mut settings = Settings {
            volume: 0.25,
            stop_after_seconds: 5,
            ..Settings::default()
        };
        apply_patch(
            &mut settings,
            &serde_json::json!({ "volume": null, "stop_after_seconds": null }),
        )
        .expect("patch");
        assert!((settings.volume - 1.0).abs() < f32::EPSILON);
        assert_eq!(settings.stop_after_seconds, 30);
    }

    #[test]
    fn merge_patch_rejects_invalid_and_keeps_settings() {
        let mut settings = Settings::default();
        let before = settings.clone();
        assert!(apply_patch(&mut settings, &serde_json::json!({ "volume": "loud" })).is_err());
        assert_eq!(settings, before);
        assert!(apply_patch(&mut settings, &serde_json::json!("not an object")).is_err());
        assert_eq!(settings, before);
    }

    #[test]
    fn transition_defaults_to_empty() {
        let settings: Settings = serde_json::from_str("{}").expect("empty object");
        assert_eq!(settings.transition, Transition::default());
    }

    #[test]
    fn merge_patch_merges_and_clears_transition_fields() {
        let mut settings = Settings::default();
        apply_patch(
            &mut settings,
            &serde_json::json!({ "transition": { "kind": "wipe", "angle": 90.0 } }),
        )
        .expect("patch");
        assert_eq!(settings.transition.kind, Some(proto::TransitionKind::Wipe));
        assert_eq!(settings.transition.angle, Some(90.0));

        apply_patch(
            &mut settings,
            &serde_json::json!({ "transition": { "angle": null } }),
        )
        .expect("patch");
        assert_eq!(settings.transition.kind, Some(proto::TransitionKind::Wipe));
        assert!(settings.transition.angle.is_none());
        assert!(
            (settings.volume - 1.0).abs() < f32::EPSILON,
            "unrelated field clobbered"
        );
    }

    #[test]
    fn transition_patch_with_bad_values_is_rejected() {
        let mut settings = Settings::default();
        let before = settings.clone();
        assert!(
            apply_patch(
                &mut settings,
                &serde_json::json!({ "transition": { "bezier": [1.0, 2.0] } })
            )
            .is_err()
        );
        assert_eq!(settings, before);
        assert!(
            apply_patch(
                &mut settings,
                &serde_json::json!({ "transition": { "pos": "nowhere" } })
            )
            .is_err()
        );
        assert_eq!(settings, before);
    }

    #[test]
    fn normalize_clamps_transition_duration_and_wave() {
        let mut settings = Settings::default();
        settings.transition.duration = Some(-3.0);
        settings.transition.wave = Some([-1.0, 5.0]);
        settings.normalize();
        assert_eq!(settings.transition.duration, Some(0.0));
        assert_eq!(settings.transition.wave, Some([0.0, 5.0]));
    }

    #[test]
    fn icon_values_are_validated() {
        assert_eq!(
            Icon::parse("symbol:star.fill"),
            Some(Icon::Symbol("star.fill"))
        );
        assert_eq!(
            Icon::parse("image:abc-1.png"),
            Some(Icon::Image("abc-1.png"))
        );
        assert!(Icon::parse("symbol:").is_none());
        assert!(Icon::parse("symbol:Star").is_none());
        assert!(Icon::parse("image:.hidden.png").is_none());
        assert!(Icon::parse("image:a.jpg").is_none());
        assert!(Icon::parse("image:../a.png").is_none());
        assert!(Icon::parse("star.fill").is_none());
    }

    #[test]
    fn colors_are_normalized() {
        assert_eq!(parse_color("#e07a5f").as_deref(), Some("#E07A5F"));
        assert_eq!(parse_color(" 81B29A ").as_deref(), Some("#81B29A"));
        assert_eq!(parse_color("Purple").as_deref(), Some("purple"));
        assert_eq!(parse_color(" gray ").as_deref(), Some("gray"));
        assert!(parse_color("grey").is_none());
        assert!(parse_color("#E07A5").is_none());
        assert!(parse_color("#GGGGGG").is_none());
        assert!(parse_color("").is_none());
    }

    #[test]
    fn old_folder_presets_become_tags_and_custom_colors_stay() {
        let mut library = Library::default();
        for color in ["#D9785A", "#6A8CC4", "#123456", "green"] {
            let id = library.create_folder(color.into());
            library.style_folder(id, None, Some(color.into()));
        }
        library.create_folder("plain".into());
        assert!(library.migrate_colors());
        let colors: Vec<Option<&str>> = library
            .folders
            .iter()
            .map(|folder| folder.color.as_deref())
            .collect();
        assert_eq!(
            colors,
            [
                Some("red"),
                Some("blue"),
                Some("#123456"),
                Some("green"),
                None
            ]
        );
        assert!(!library.migrate_colors());
    }

    #[test]
    fn legacy_appearance_fields_are_ignored_and_dropped() {
        let settings: Settings = serde_json::from_str(
            r##"{"appearance":{"mode":"dark","style":"Dusk","theme":"Ocean","accent":"#112233","canvas":"#445566"}}"##,
        )
        .expect("legacy appearance");
        assert_eq!(settings.appearance.mode, AppearanceMode::Dark);
        let written = serde_json::to_value(&settings).expect("serialize");
        assert_eq!(
            written["appearance"],
            serde_json::json!({ "mode": "dark", "list": false })
        );
    }

    #[test]
    fn folder_styles_can_be_set_and_icons_dropped() {
        let mut library = Library::default();
        let folder = library.create_folder("F".into());
        assert!(library.style_folder(
            folder,
            Some("symbol:star.fill".into()),
            Some("#E07A5F".into())
        ));
        assert_eq!(library.folders[0].icon.as_deref(), Some("symbol:star.fill"));
        assert_eq!(library.folders[0].color.as_deref(), Some("#E07A5F"));
        assert!(!library.style_folder(Uuid::new_v4(), None, None));
        let other = library.create_folder("G".into());
        assert!(library.style_folder(other, Some("symbol:star.fill".into()), None));
        assert_eq!(library.drop_icon("symbol:star.fill"), 2);
        assert!(library.folders.iter().all(|folder| folder.icon.is_none()));
        assert_eq!(library.drop_icon("symbol:star.fill"), 0);
    }
}
