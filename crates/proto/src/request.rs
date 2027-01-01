use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::PROTOCOL_VERSION;
use crate::hotkeys::{HotkeyAction, HotkeyScope};
use crate::transition::Transition;
use crate::workshop::WorkshopQuery;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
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
        return Self {
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApplyTarget {
    Default,
    Space { space: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "cmd",
    rename_all = "kebab-case",
    rename_all_fields = "kebab-case"
)]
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
    ItemHotkey {
        item: String,
        combo: Option<String>,
        #[serde(default)]
        scope: HotkeyScope,
    },
    LockScreen {
        item: Option<String>,
        #[serde(default)]
        time: Option<f32>,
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
    FolderStyle {
        id: String,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        color: Option<String>,
    },
    PlaylistList,
    PlaylistCreate {
        name: String,
        #[serde(default)]
        items: Vec<String>,
    },
    PlaylistRename {
        id: String,
        name: String,
    },
    PlaylistDelete {
        id: String,
    },
    PlaylistAdd {
        id: String,
        items: Vec<String>,
        #[serde(default)]
        at: Option<usize>,
    },
    PlaylistRemove {
        id: String,
        entries: Vec<String>,
    },
    PlaylistMove {
        id: String,
        entries: Vec<String>,
        to: usize,
    },
    PlaylistSet {
        id: String,
        patch: Value,
    },
    PlaylistSlot {
        id: String,
        entry: String,
        #[serde(default)]
        ends: Option<u16>,
    },
    PlaylistPlay {
        id: String,
        target: ApplyTarget,
        #[serde(default)]
        transition: Option<Transition>,
    },
    PlaylistStop {
        target: ApplyTarget,
    },
    PlaylistHotkey {
        id: String,
        combo: Option<String>,
    },
    IconImport {
        path: String,
    },
    IconList,
    IconRemove {
        icon: String,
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
    SetProperties {
        item: String,
        changes: BTreeMap<String, Option<Value>>,
    },
    WorkshopSearch {
        #[serde(default)]
        query: WorkshopQuery,
    },
    WorkshopDownload {
        item: String,
    },
    WorkshopSignOut,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestEnvelope {
    pub v: u32,
    #[serde(flatten)]
    pub request: Request,
}

impl RequestEnvelope {
    pub fn new(request: Request) -> Self {
        return Self {
            v: PROTOCOL_VERSION,
            request,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{decode, encode};
    use crate::hotkeys::HotkeyAction;
    use crate::transition::{Pos, Transition, TransitionKind};
    use crate::workshop::{WorkshopRating, WorkshopSort, WorkshopSpan, WorkshopType, WorkshopView};
    use serde_json::json;

    fn every_request() -> Vec<Request> {
        return vec![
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
            Request::LibraryAdd {
                paths: vec!["/a/b.mp4".into(), "/c/d.gif".into()],
                folder: None,
            },
            Request::LibraryAdd {
                paths: vec!["/a/b.mp4".into()],
                folder: Some("f".into()),
            },
            Request::LibraryRemove {
                ids: vec!["a".into(), "b".into()],
            },
            Request::LibraryRename {
                id: "a".into(),
                title: "Title".into(),
            },
            Request::LibraryMove {
                ids: vec!["a".into()],
                folder: Some("f".into()),
            },
            Request::FolderCreate {
                name: "Folder".into(),
            },
            Request::FolderRename {
                id: "f".into(),
                name: "Renamed".into(),
            },
            Request::FolderDelete { id: "f".into() },
            Request::FolderLock {
                id: "f".into(),
                locked: Some(true),
                hidden: None,
            },
            Request::FolderLock {
                id: "f".into(),
                locked: None,
                hidden: Some(true),
            },
            Request::Lock,
            Request::Apply {
                item: Some("a".into()),
                target: ApplyTarget::Default,
                transition: None,
            },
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
                geometry: Geometry {
                    x: 0.5,
                    y: -0.25,
                    zoom: 2.0,
                },
            },
            Request::SetItem {
                item: "a".into(),
                volume: Some(0.5),
                speed: Some(1.5),
                muted: Some(false),
                still_time: Some(12.0),
            },
            Request::ItemHotkey {
                item: "a".into(),
                combo: Some("ctrl+opt+cmd+1".into()),
                scope: HotkeyScope::Both,
            },
            Request::ItemHotkey {
                item: "a".into(),
                combo: None,
                scope: HotkeyScope::Desktop,
            },
            Request::LockScreen {
                item: Some("a".into()),
                time: Some(3.5),
            },
            Request::LockScreen {
                item: None,
                time: None,
            },
            Request::SettingsGet,
            Request::SettingsSet {
                patch: json!({ "muted": false }),
            },
            Request::HotkeysGet,
            Request::HotkeysSet {
                action: HotkeyAction::TogglePause,
                combo: Some("ctrl+opt+cmd+p".into()),
            },
            Request::HotkeysSet {
                action: HotkeyAction::Random,
                combo: None,
            },
            Request::LoginItemGet,
            Request::LoginItemSet { enabled: true },
            Request::Menu,
            Request::Tools,
            Request::ToolsInstall {
                tool: "ffmpeg".into(),
                consent: true,
            },
            Request::Probe {
                path: "/a/b.mp4".into(),
            },
            Request::Download {
                url: "https://example.com/v".into(),
                consent: true,
            },
            Request::DownloadStatus { id: "job".into() },
            Request::DownloadCancel { id: "job".into() },
            Request::Downloads,
            Request::Optimize { id: "a".into() },
            Request::OptimizeStatus { id: "a".into() },
            Request::OptimizeCancel { id: "a".into() },
            Request::FolderStyle {
                id: "f".into(),
                icon: Some("symbol:star.fill".into()),
                color: Some("#E07A5F".into()),
            },
            Request::FolderStyle {
                id: "f".into(),
                icon: Some(String::new()),
                color: None,
            },
            Request::PlaylistList,
            Request::PlaylistCreate {
                name: "Evenings".into(),
                items: vec!["a".into(), "b".into()],
            },
            Request::PlaylistCreate {
                name: "Empty".into(),
                items: Vec::new(),
            },
            Request::PlaylistRename {
                id: "p".into(),
                name: "Mornings".into(),
            },
            Request::PlaylistDelete { id: "p".into() },
            Request::PlaylistAdd {
                id: "p".into(),
                items: vec!["a".into(), "a".into()],
                at: Some(1),
            },
            Request::PlaylistAdd {
                id: "p".into(),
                items: vec!["c".into()],
                at: None,
            },
            Request::PlaylistRemove {
                id: "p".into(),
                entries: vec!["e1".into(), "e2".into()],
            },
            Request::PlaylistMove {
                id: "p".into(),
                entries: vec!["e2".into()],
                to: 0,
            },
            Request::PlaylistSet {
                id: "p".into(),
                patch: json!({ "change": "timer", "minutes": 15, "shuffle": true }),
            },
            Request::PlaylistSlot {
                id: "p".into(),
                entry: "e1".into(),
                ends: Some(18 * 60 + 30),
            },
            Request::PlaylistSlot {
                id: "p".into(),
                entry: "e1".into(),
                ends: None,
            },
            Request::PlaylistPlay {
                id: "p".into(),
                target: ApplyTarget::Default,
                transition: None,
            },
            Request::PlaylistPlay {
                id: "p".into(),
                target: ApplyTarget::Space { space: "s".into() },
                transition: Some(Transition {
                    kind: Some(TransitionKind::Wipe),
                    duration: Some(0.8),
                    ..Transition::default()
                }),
            },
            Request::PlaylistStop {
                target: ApplyTarget::Default,
            },
            Request::PlaylistStop {
                target: ApplyTarget::Space { space: "s".into() },
            },
            Request::PlaylistHotkey {
                id: "p".into(),
                combo: Some("ctrl+opt+cmd+l".into()),
            },
            Request::PlaylistHotkey {
                id: "p".into(),
                combo: None,
            },
            Request::IconImport {
                path: "/tmp/a.png".into(),
            },
            Request::IconList,
            Request::IconRemove {
                icon: "image:a.png".into(),
            },
            Request::Properties { item: "a".into() },
            Request::SetProperty {
                item: "a".into(),
                name: "speed".into(),
                value: Some(json!(1.5)),
            },
            Request::SetProperty {
                item: "a".into(),
                name: "speed".into(),
                value: None,
            },
            Request::SetProperties {
                item: "a".into(),
                changes: BTreeMap::from([
                    ("speed".into(), Some(json!(1.5))),
                    ("glow".into(), None),
                ]),
            },
            Request::WorkshopSearch {
                query: WorkshopQuery {
                    view: WorkshopView::Favorites,
                    text: "night lake".into(),
                    types: vec![WorkshopType::Scene, WorkshopType::Web],
                    genres: vec!["Sci-Fi".into()],
                    resolutions: vec!["3840 x 2160".into()],
                    ratings: vec![WorkshopRating::Everyone, WorkshopRating::Mature],
                    features: vec!["Audio responsive".into()],
                    sort: WorkshopSort::TopRated,
                    span: WorkshopSpan::Month,
                    page: 3,
                },
            },
            Request::WorkshopDownload {
                item: "3213064684".into(),
            },
            Request::WorkshopSignOut,
        ];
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
    fn request_uses_kebab_verbs() {
        let encoded = encode(&RequestEnvelope::new(Request::LibraryList));
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"cmd\":\"library-list\""), "{text}");
        assert!(text.contains("\"v\":1"), "{text}");

        let encoded = encode(&RequestEnvelope::new(Request::TogglePause));
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"cmd\":\"toggle-pause\""), "{text}");

        let encoded = encode(&RequestEnvelope::new(Request::PlaylistList));
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"cmd\":\"playlist-list\""), "{text}");
    }

    #[test]
    fn next_verb_omits_default_transition() {
        let encoded = encode(&RequestEnvelope::new(Request::Next { transition: None }));
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"cmd\":\"next\""), "{text}");
    }

    #[test]
    fn geometry_default_is_identity() {
        let g = Geometry::default();
        assert_eq!((g.x, g.y, g.zoom), (0.0, 0.0, 1.0));
    }
}
