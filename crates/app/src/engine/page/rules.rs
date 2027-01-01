use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

pub const AUDIO_VALUES: usize = 128;
pub const MAX_RANDOM_REQUESTS: usize = 32;
pub const RANDOM_WINDOW: Duration = Duration::from_secs(1);

const LAYOUT_TYPES: [&str; 6] = ["group", "groupend", "title", "text", "image", "divider"];
const RESERVED_KEYS: [&str; 8] = [
    "volume",
    "rate",
    "cameraparallax",
    "alignment",
    "alignmentposition",
    "alignmentx",
    "alignmenty",
    "alignmentz",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageMessage {
    AudioSubscribed,
    AudioUnsubscribed,
    MediaSubscribed,
    MediaUnsubscribed,
    Drawn,
    RandomFile {
        request_id: String,
        property: String,
    },
}

pub fn parse_message(text: &str) -> Option<PageMessage> {
    let value: Value = serde_json::from_str(text).ok()?;
    let kind = value.get("type")?.as_str()?;
    return match kind {
        "audioSubscribed" => Some(PageMessage::AudioSubscribed),
        "audioUnsubscribed" => Some(PageMessage::AudioUnsubscribed),
        "mediaSubscribed" => Some(PageMessage::MediaSubscribed),
        "mediaUnsubscribed" => Some(PageMessage::MediaUnsubscribed),
        "drawn" => Some(PageMessage::Drawn),
        "randomFileRequest" => {
            let request_id = value.get("requestId")?.as_str()?;
            let property = value.get("propertyId")?.as_str()?;
            if request_id.is_empty()
                || request_id.len() > 128
                || property.is_empty()
                || property.len() > 256
            {
                return None;
            }
            return Some(PageMessage::RandomFile {
                request_id: request_id.to_string(),
                property: property.to_string(),
            });
        }
        _ => None,
    };
}

pub fn entry_file(root: &Path, file: &str) -> Option<PathBuf> {
    let file = file.trim().replace('\\', "/");
    let relative = Path::new(&file);
    let plain = !file.is_empty()
        && !file.starts_with('/')
        && !file.contains(':')
        && relative.components().all(|part| {
            matches!(
                part,
                Component::Normal(_) | Component::CurDir | Component::ParentDir
            )
        });
    if !plain {
        return None;
    }
    let extension = relative.extension()?.to_str()?.to_ascii_lowercase();
    if extension != "html" && extension != "htm" {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let entry = root.join(relative).canonicalize().ok()?;
    if !entry.starts_with(&root) || !entry.is_file() {
        return None;
    }
    return Some(entry);
}

pub fn merge_properties(stored: &mut Value, payload: &Value) {
    let (Some(stored), Some(payload)) = (stored.as_object_mut(), payload.as_object()) else {
        return;
    };
    for (key, change) in payload {
        let Some(entry) = stored.get_mut(key).and_then(Value::as_object_mut) else {
            continue;
        };
        if let Some(change) = change.as_object() {
            if let Some(value) = change.get("value") {
                entry.insert("value".into(), value.clone());
            }
        } else {
            entry.insert("value".into(), change.clone());
        }
    }
}

#[derive(Default)]
pub struct RandomLimit {
    window: Option<(Instant, usize)>,
}

impl RandomLimit {
    pub fn allow(&mut self, now: Instant) -> bool {
        let window = self.window.get_or_insert((now, 0));
        if now.duration_since(window.0) >= RANDOM_WINDOW {
            *window = (now, 0);
        }
        if window.1 >= MAX_RANDOM_REQUESTS {
            return false;
        }
        window.1 += 1;
        return true;
    }
}

pub fn properties_payload(project: &Value, overrides: &BTreeMap<String, Value>) -> Value {
    let Some(properties) = project
        .pointer("/general/properties")
        .or_else(|| project.get("properties"))
        .and_then(Value::as_object)
    else {
        return Value::Object(Map::new());
    };
    let mut payload = Map::new();
    for (key, definition) in properties {
        let Some(definition) = definition.as_object() else {
            continue;
        };
        let kind = definition.get("type").and_then(Value::as_str).unwrap_or("");
        if LAYOUT_TYPES.contains(&kind) || RESERVED_KEYS.contains(&key.as_str()) {
            continue;
        }
        let mut entry = definition.clone();
        if let Some(value) = overrides.get(key) {
            entry.insert("value".into(), value.clone());
        }
        payload.insert(key.clone(), Value::Object(entry));
    }
    return Value::Object(payload);
}

fn file_url_value(root: &Path, relative: &str) -> String {
    let path = root.join(relative);
    let raw = path.to_string_lossy().replace('\\', "/");
    let encoded = encode_path(&raw);
    return encoded
        .strip_prefix('/')
        .map_or(encoded.clone(), str::to_string);
}

pub fn directory_files(root: &Path, relative: &str) -> Vec<String> {
    let Ok(canon_root) = root.canonicalize() else {
        return Vec::new();
    };
    let Ok(real) = root.join(relative).canonicalize() else {
        return Vec::new();
    };
    if !real.starts_with(&canon_root) || !real.is_dir() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut pending = vec![real];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if out.len() >= 2048 {
                break;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                out.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out.sort();
    out.truncate(2048);
    return out;
}

pub fn properties_payload_for_page(
    project: &Value,
    overrides: &BTreeMap<String, Value>,
    root: &Path,
) -> Value {
    let mut payload = properties_payload(project, overrides);
    let Some(definitions) = project
        .pointer("/general/properties")
        .or_else(|| project.get("properties"))
        .and_then(Value::as_object)
    else {
        return payload;
    };
    let Some(entries) = payload.as_object_mut() else {
        return payload;
    };
    for (key, entry) in entries.iter_mut() {
        let Some(kind) = definitions
            .get(key)
            .and_then(Value::as_object)
            .and_then(|definition| definition.get("type"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if !kind.eq_ignore_ascii_case("file") {
            continue;
        }
        let Some(value) = overrides.get(key).and_then(Value::as_str) else {
            continue;
        };
        if !value.starts_with("files/") {
            continue;
        }
        if let Some(object) = entry.as_object_mut() {
            object.insert("value".into(), json!(file_url_value(root, value)));
        }
    }
    return payload;
}

pub fn general_properties(fps: u32, language: &str) -> Value {
    return json!({ "fps": fps, "language": language });
}

fn number(value: f32) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let value = f64::from(value);
    if value == 0.0 {
        return "0".to_string();
    }
    let text = format!("{value:.6}");
    return text.trim_end_matches('0').trim_end_matches('.').to_string();
}

pub fn audio_script(frame: &[f32; AUDIO_VALUES]) -> String {
    let mut out = String::from("window.__livewallHost.deliverAudio([");
    for (index, value) in frame.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&number(*value));
    }
    out.push_str("])");
    return out;
}

pub fn script_string(value: &str) -> String {
    return serde_json::to_string(value)
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
}

pub fn host_call(function: &str, arguments: &[String]) -> String {
    return format!("window.__livewallHost.{function}({})", arguments.join(","));
}

pub fn json_argument(value: &Value) -> String {
    return serde_json::to_string(value)
        .unwrap_or_else(|_| "null".to_string())
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PlaybackState {
    Stopped = 0,
    Playing = 1,
    Paused = 2,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MediaProperties {
    pub title: String,
    pub artist: String,
    pub sub_title: String,
    pub album_title: String,
    pub album_artist: String,
    pub genres: String,
    pub content_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaThumbnail {
    pub data_url: String,
    pub primary: String,
    pub secondary: String,
    pub tertiary: String,
    pub text: String,
    pub high_contrast: String,
}

impl Default for MediaThumbnail {
    fn default() -> Self {
        return Self {
            data_url: "data:image/png;base64,".to_string(),
            primary: "#000000".to_string(),
            secondary: "#000000".to_string(),
            tertiary: "#000000".to_string(),
            text: "#000000".to_string(),
            high_contrast: "#000000".to_string(),
        };
    }
}

pub fn media_status(enabled: bool) -> Value {
    return json!({ "enabled": enabled });
}

pub fn media_properties(properties: &MediaProperties) -> Value {
    return json!({
        "title": properties.title,
        "artist": properties.artist,
        "subTitle": properties.sub_title,
        "albumTitle": properties.album_title,
        "albumArtist": properties.album_artist,
        "genres": properties.genres,
        "contentType": properties.content_type,
    });
}

pub fn media_thumbnail(thumbnail: &MediaThumbnail) -> Value {
    return json!({
        "thumbnail": thumbnail.data_url,
        "primaryColor": thumbnail.primary,
        "secondaryColor": thumbnail.secondary,
        "tertiaryColor": thumbnail.tertiary,
        "textColor": thumbnail.text,
        "highContrastColor": thumbnail.high_contrast,
    });
}

pub fn media_playback(state: PlaybackState) -> Value {
    return json!({ "state": state as u8 });
}

pub fn media_timeline(position: u32, duration: u32) -> Value {
    return json!({ "position": position, "duration": duration });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaSlot {
    Status,
    Properties,
    Thumbnail,
    Playback,
    Timeline,
}

impl MediaSlot {
    pub fn name(self) -> &'static str {
        return match self {
            Self::Status => "status",
            Self::Properties => "properties",
            Self::Thumbnail => "thumbnail",
            Self::Playback => "playback",
            Self::Timeline => "timeline",
        };
    }
}

#[derive(Default)]
pub struct Directory {
    files: Vec<String>,
    bag: Vec<usize>,
    last: Option<usize>,
}

impl Directory {
    pub fn files(&self) -> &[String] {
        return &self.files;
    }

    pub fn set_files(&mut self, files: Vec<String>) {
        self.files = files;
        self.bag.clear();
        self.last = None;
    }

    pub fn added(&mut self, files: &[String], pick: &mut dyn FnMut(usize) -> usize) -> Vec<String> {
        let mut fresh = Vec::new();
        for file in files {
            if self.files.iter().any(|existing| existing == file) {
                continue;
            }
            let index = self.files.len();
            self.files.push(file.clone());
            fresh.push(file.clone());
            if !self.bag.is_empty() {
                let at = pick(self.bag.len() + 1);
                self.bag.insert(at, index);
            }
        }
        return fresh;
    }

    pub fn remove(&mut self, files: &[String]) {
        let before = self.files.len();
        self.files.retain(|file| !files.contains(file));
        if self.files.len() != before {
            self.bag.clear();
            self.last = None;
        }
    }

    pub fn random(&mut self, pick: &mut dyn FnMut(usize) -> usize) -> String {
        if self.files.is_empty() {
            return String::new();
        }
        if self.bag.is_empty() {
            let mut bag: Vec<usize> = (0..self.files.len()).collect();
            for index in (1..bag.len()).rev() {
                let other = pick(index + 1);
                bag.swap(index, other);
            }
            if bag.len() > 1 && Some(bag[0]) == self.last {
                bag.swap(0, 1);
            }
            self.bag = bag;
        }
        let index = self.bag.remove(0);
        self.last = Some(index);
        return self.files[index].clone();
    }
}

pub fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        let plain =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/');
        if plain {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    return out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html></html>").expect("write");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
        std::fs::write(dir.path().join("sub/page.html"), "<html></html>").expect("write");
        std::fs::write(dir.path().join("data.txt"), "x").expect("write");
        return dir;
    }

    #[test]
    fn entry_stays_inside_the_project_folder() {
        let dir = site();
        let root = dir.path();
        assert!(entry_file(root, "index.html").is_some());
        assert!(entry_file(root, "sub/page.html").is_some());
        assert!(entry_file(root, "./sub/../index.html").is_some());
        assert!(entry_file(root, "../index.html").is_none());
        assert!(entry_file(root, "/etc/passwd").is_none());
        assert!(entry_file(root, "data.txt").is_none());
        assert!(entry_file(root, "sub").is_none());
        assert!(entry_file(root, "").is_none());
        assert!(entry_file(root, "C:/x.html").is_none());
        assert!(entry_file(root, "missing.html").is_none());
    }

    #[test]
    fn entry_refuses_symlinks_that_leave_the_folder() {
        let dir = site();
        let outside = tempfile::tempdir().expect("tempdir");
        std::fs::write(outside.path().join("secret.html"), "<html></html>").expect("write");
        std::os::unix::fs::symlink(
            outside.path().join("secret.html"),
            dir.path().join("link.html"),
        )
        .expect("symlink");
        assert!(entry_file(dir.path(), "link.html").is_none());
    }

    #[test]
    fn properties_keep_definitions_and_apply_overrides() {
        let project = json!({
            "general": { "properties": {
                "density": { "type": "slider", "text": "Density", "value": 0.85, "min": 0.3, "max": 1, "order": 100 },
                "title": { "type": "title", "text": "Look" },
                "volume": { "type": "slider", "value": 1 },
                "scheme": { "type": "color", "value": "1 0 0" }
            } }
        });
        let overrides = BTreeMap::from([("density".to_string(), json!(0.5))]);
        let payload = properties_payload(&project, &overrides);
        let map = payload.as_object().expect("object");
        assert_eq!(map.len(), 2);
        assert_eq!(map["density"]["value"], json!(0.5));
        assert_eq!(map["density"]["min"], json!(0.3));
        assert_eq!(map["density"]["text"], json!("Density"));
        assert_eq!(map["scheme"]["value"], json!("1 0 0"));
        assert!(!map.contains_key("title"));
        assert!(!map.contains_key("volume"));
    }

    #[test]
    fn properties_merge_updates_known_values_only() {
        let mut stored = json!({
            "glow": { "type": "slider", "text": "Glow", "value": 1 },
            "music": { "type": "slider", "value": 0 }
        });
        merge_properties(
            &mut stored,
            &json!({
                "glow": { "type": "slider", "value": 1.5 },
                "music": 1,
                "unknown": { "value": 2 }
            }),
        );
        assert_eq!(stored["glow"]["value"], json!(1.5));
        assert_eq!(stored["glow"]["text"], json!("Glow"));
        assert_eq!(stored["music"]["value"], json!(1));
        assert!(stored.get("unknown").is_none());
        let mut missing = Value::Null;
        merge_properties(&mut missing, &json!({ "glow": { "value": 2 } }));
        assert_eq!(missing, Value::Null);
    }

    #[test]
    fn random_limit_allows_a_burst_per_window() {
        let mut limit = RandomLimit::default();
        let start = Instant::now();
        for _ in 0..MAX_RANDOM_REQUESTS {
            assert!(limit.allow(start));
        }
        assert!(!limit.allow(start));
        for _ in 0..MAX_RANDOM_REQUESTS {
            assert!(limit.allow(start + RANDOM_WINDOW));
        }
        assert!(!limit.allow(start + RANDOM_WINDOW));
    }

    #[test]
    fn properties_ignore_a_missing_section() {
        assert_eq!(properties_payload(&json!({}), &BTreeMap::new()), json!({}));
    }

    #[test]
    fn page_payload_turns_copied_files_into_encoded_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let files = dir.path().join("files");
        std::fs::create_dir_all(&files).expect("files dir");
        std::fs::write(files.join("my photo.png"), "x").expect("file");
        let project = json!({
            "general": { "properties": {
                "picture": { "type": "file", "value": "", "fileType": "image" },
                "music": { "type": "directory", "value": "", "mode": "ondemand" },
                "title": { "type": "textinput", "value": "unchanged" }
            } }
        });
        let overrides = BTreeMap::from([
            ("picture".to_string(), json!("files/my photo.png")),
            ("music".to_string(), json!("files")),
        ]);
        let payload = properties_payload_for_page(&project, &overrides, dir.path());
        let picture = payload["picture"]["value"].as_str().expect("picture value");
        assert!(!picture.starts_with('/'));
        assert!(picture.ends_with("/files/my%20photo.png"));
        assert!(!picture.contains(' '));
        assert_eq!(payload["music"]["value"], json!("files"));
        assert_eq!(payload["title"]["value"], json!("unchanged"));
    }

    #[test]
    fn directory_files_walks_subfolders_inside_the_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path().join("files/album");
        std::fs::create_dir_all(folder.join("nested")).expect("nested");
        std::fs::write(folder.join("b.jpg"), "b").expect("b");
        std::fs::write(folder.join("nested/a.jpg"), "a").expect("a");
        let files = directory_files(dir.path(), "files/album");
        assert_eq!(files.len(), 2);
        assert!(
            files
                .iter()
                .any(|file| file.ends_with("/files/album/b.jpg"))
        );
        assert!(
            files
                .iter()
                .any(|file| file.ends_with("/files/album/nested/a.jpg"))
        );
        assert!(directory_files(dir.path(), "files/missing").is_empty());
        assert!(directory_files(dir.path(), "../outside").is_empty());
    }

    #[test]
    fn general_properties_carry_fps_and_language() {
        assert_eq!(
            general_properties(60, "ru-ru"),
            json!({ "fps": 60, "language": "ru-ru" })
        );
    }

    #[test]
    fn messages_are_validated() {
        assert_eq!(
            parse_message(r#"{"type":"audioSubscribed"}"#),
            Some(PageMessage::AudioSubscribed)
        );
        assert_eq!(
            parse_message(r#"{"type":"randomFileRequest","requestId":"r1","propertyId":"photos"}"#),
            Some(PageMessage::RandomFile {
                request_id: "r1".into(),
                property: "photos".into()
            })
        );
        assert_eq!(
            parse_message(r#"{"type":"randomFileRequest","requestId":"","propertyId":"photos"}"#),
            None
        );
        assert_eq!(parse_message("not json"), None);
        assert_eq!(parse_message(r#"{"type":"other"}"#), None);
    }

    #[test]
    fn audio_script_sanitizes_bad_numbers() {
        let mut frame = [0.0_f32; AUDIO_VALUES];
        frame[0] = f32::NAN;
        frame[1] = f32::INFINITY;
        frame[2] = -0.0;
        frame[3] = 0.000_001;
        let script = audio_script(&frame);
        assert!(script.starts_with("window.__livewallHost.deliverAudio([0,0,0,0.000001,"));
    }

    #[test]
    fn media_payloads_match_the_documented_fields() {
        assert_eq!(media_status(false), json!({ "enabled": false }));
        let properties = media_properties(&MediaProperties {
            title: "Song".into(),
            artist: "Artist".into(),
            content_type: "music".into(),
            ..MediaProperties::default()
        });
        let map = properties.as_object().expect("object");
        assert_eq!(map.len(), 7);
        assert_eq!(map["title"], json!("Song"));
        assert_eq!(map["subTitle"], json!(""));
        assert_eq!(map["albumArtist"], json!(""));
        assert_eq!(map["contentType"], json!("music"));
        let thumbnail = media_thumbnail(&MediaThumbnail::default());
        assert_eq!(thumbnail["thumbnail"], json!("data:image/png;base64,"));
        assert_eq!(thumbnail["primaryColor"], json!("#000000"));
        assert_eq!(thumbnail["highContrastColor"], json!("#000000"));
        assert_eq!(
            media_playback(PlaybackState::Playing),
            json!({ "state": 1 })
        );
        assert_eq!(media_playback(PlaybackState::Paused), json!({ "state": 2 }));
        assert_eq!(
            media_playback(PlaybackState::Stopped),
            json!({ "state": 0 })
        );
        assert_eq!(
            media_timeline(12, 200),
            json!({ "position": 12, "duration": 200 })
        );
    }

    #[test]
    fn directory_random_walks_every_file_before_repeating() {
        let mut directory = Directory::default();
        directory.set_files(vec!["a".into(), "b".into(), "c".into()]);
        let mut seen = Vec::new();
        for _ in 0..3 {
            seen.push(directory.random(&mut |bound| bound - 1));
        }
        let mut sorted = seen.clone();
        sorted.sort();
        assert_eq!(sorted, vec!["a", "b", "c"]);
        let fourth = directory.random(&mut |bound| bound - 1);
        assert_ne!(fourth, seen[2]);
        let mut empty = Directory::default();
        assert_eq!(empty.random(&mut |_| 0), "");
    }

    #[test]
    fn directory_random_is_empty_without_files_and_after_removal() {
        let mut directory = Directory::default();
        assert_eq!(directory.random(&mut |_| 0), "");
        directory.set_files(vec!["a".into()]);
        assert_eq!(directory.random(&mut |_| 0), "a");
        assert_eq!(directory.random(&mut |_| 0), "a");
        directory.remove(&["a".into()]);
        assert_eq!(directory.random(&mut |_| 0), "");
    }

    #[test]
    fn directory_added_files_join_the_cycle_once() {
        let mut directory = Directory::default();
        directory.set_files(vec!["a".into(), "b".into()]);
        let first = directory.random(&mut |_| 0);
        assert_eq!(first, "b");
        let fresh = directory.added(&["b".into(), "c".into()], &mut |_| 0);
        assert_eq!(fresh, vec!["c"]);
        let mut seen = vec![first];
        for _ in 0..2 {
            let next = directory.random(&mut |_| 0);
            assert_ne!(next, *seen.last().expect("last"));
            seen.push(next);
        }
        seen.sort();
        assert_eq!(seen, vec!["a", "b", "c"]);
    }

    #[test]
    fn paths_are_percent_encoded_but_keep_slashes() {
        assert_eq!(
            encode_path("/Users/Ana/My Pictures/ü#1.png"),
            "/Users/Ana/My%20Pictures/%C3%BC%231.png"
        );
        assert_eq!(encode_path("C:/a/b.jpg"), "C%3A/a/b.jpg");
    }
}
