use std::process::Child;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use scene::{MediaMetadataSnapshot, MediaPlaybackState};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::app::Event;
use crate::engine::Engine;
use crate::engine::page::rules::{
    MediaProperties, MediaSlot, MediaThumbnail, PlaybackState, media_playback, media_properties,
    media_status, media_thumbnail, media_timeline,
};

use self::adapter::{HEALTHY_RUN, MAX_RESTARTS};
use self::palette::{Palette, ThumbArtifact, ThumbInbox, build_thumbnail, content_type, css, vec3};
use self::payload::{MAX_ARTWORK_CHARS, Timeline, parse_timeline, payload_string};

mod adapter;
mod palette;
mod payload;

#[cfg(test)]
mod tests;

const MAX_THUMB_CACHE: usize = 6;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    return match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
}

#[derive(Default)]
struct Inbox {
    line: Option<Value>,
    ended: bool,
    posted: bool,
}

enum Backoff {
    Restart(Duration),
    GiveUp,
}

fn backoff_plan(restarts: u32) -> Backoff {
    if restarts >= MAX_RESTARTS {
        return Backoff::GiveUp;
    }
    return Backoff::Restart(Duration::from_secs(1_u64 << restarts.min(8)));
}

#[allow(clippy::struct_excessive_bools)]
pub struct MediaFeed {
    demand: bool,
    child: Option<Child>,
    started: Option<Instant>,
    reader: Option<JoinHandle<()>>,
    inbox: Arc<Mutex<Inbox>>,
    restarts: u32,
    next_restart: Option<Instant>,
    gave_up: bool,
    properties: MediaProperties,
    playback: PlaybackState,
    timeline: Option<Timeline>,
    bundle: String,
    track_key: String,
    has_thumbnail: bool,
    data_url: String,
    png: Option<Arc<[u8]>>,
    palette: Palette,
    thumb_rev: u64,
    artist_gen: u64,
    artwork_hash: Option<[u8; 32]>,
    pending_hash: Option<[u8; 32]>,
    thumb_cache: Vec<([u8; 32], Option<ThumbArtifact>)>,
    thumb_inbox: ThumbInbox,
    last_status: Option<Value>,
    last_properties: Option<Value>,
    last_thumb_rev: Option<u64>,
    last_playback: Option<Value>,
    last_timeline: Option<Value>,
    timeline_reported: bool,
    last_scene: Option<MediaMetadataSnapshot>,
}

impl MediaFeed {
    pub fn new() -> Self {
        return Self {
            demand: false,
            child: None,
            started: None,
            reader: None,
            inbox: Arc::new(Mutex::new(Inbox::default())),
            restarts: 0,
            next_restart: None,
            gave_up: false,
            properties: MediaProperties::default(),
            playback: PlaybackState::Stopped,
            timeline: None,
            bundle: String::new(),
            track_key: String::new(),
            has_thumbnail: false,
            data_url: String::new(),
            png: None,
            palette: Palette::plain(),
            thumb_rev: 0,
            artist_gen: 0,
            artwork_hash: None,
            pending_hash: None,
            thumb_cache: Vec::new(),
            thumb_inbox: Arc::new(Mutex::new(Vec::new())),
            last_status: None,
            last_properties: None,
            last_thumb_rev: None,
            last_playback: None,
            last_timeline: None,
            timeline_reported: false,
            last_scene: None,
        };
    }

    pub fn wants_timer(&self) -> bool {
        return self.demand;
    }

    fn clear_artwork(&mut self) {
        self.artist_gen += 1;
        self.pending_hash = None;
        self.artwork_hash = None;
        if self.has_thumbnail || self.png.is_some() || !self.data_url.is_empty() {
            self.thumb_rev += 1;
        }
        self.has_thumbnail = false;
        self.data_url.clear();
        self.png = None;
        self.palette = Palette::plain();
    }

    fn set_artwork(&mut self, data: Option<&str>) {
        let Some(data) = data.filter(|value| !value.is_empty()) else {
            if self.has_thumbnail || self.pending_hash.is_some() {
                self.clear_artwork();
            }
            return;
        };
        let mut hasher = Sha256::new();
        hasher.update(data.as_bytes());
        let digest: [u8; 32] = hasher.finalize().into();
        if self.pending_hash == Some(digest) {
            return;
        }
        if self.artwork_hash == Some(digest) {
            if self.pending_hash.take().is_some() {
                self.artist_gen += 1;
            }
            return;
        }
        self.artist_gen += 1;
        let generation = self.artist_gen;
        self.pending_hash = Some(digest);
        if let Some((_, cached)) = self.thumb_cache.iter().find(|(hash, _)| *hash == digest) {
            let cached = cached.clone();
            self.apply_artifact(generation, cached);
            return;
        }
        if data.len() > MAX_ARTWORK_CHARS {
            self.apply_artifact(generation, None);
            return;
        }
        let inbox = Arc::clone(&self.thumb_inbox);
        let owned = data.to_string();
        let spawned = std::thread::Builder::new()
            .name("media-artwork".to_string())
            .spawn(move || {
                let artifact = std::panic::catch_unwind(|| build_thumbnail(&owned))
                    .ok()
                    .flatten();
                lock(&inbox).push((generation, artifact));
                crate::app::post(Event::MediaTick);
            });
        if spawned.is_err() {
            self.apply_artifact(generation, None);
        }
    }

    fn apply_artifact(&mut self, generation: u64, artifact: Option<ThumbArtifact>) {
        if generation != self.artist_gen {
            return;
        }
        let hash = self.pending_hash.take();
        if let Some(hash) = hash {
            if let Some(entry) = self.thumb_cache.iter_mut().find(|(key, _)| *key == hash) {
                entry.1.clone_from(&artifact);
            } else {
                if self.thumb_cache.len() >= MAX_THUMB_CACHE {
                    self.thumb_cache.remove(0);
                }
                self.thumb_cache.push((hash, artifact.clone()));
            }
            self.artwork_hash = Some(hash);
        }
        if let Some(artifact) = artifact {
            self.thumb_rev += 1;
            self.has_thumbnail = true;
            self.palette = artifact.palette;
            self.data_url = artifact.data_url;
            self.png = Some(Arc::from(artifact.png.into_boxed_slice()));
        } else {
            self.thumb_rev += 1;
            self.has_thumbnail = false;
            self.data_url.clear();
            self.png = None;
            self.palette = Palette::plain();
        }
    }

    fn apply_payload(&mut self, value: &Value, now: Instant) {
        let payload = value.get("payload").unwrap_or(value);
        let Some(object) = payload.as_object() else {
            return;
        };
        if object.is_empty() {
            self.clear_track();
            return;
        }
        let title = payload_string(payload, "title");
        if title.is_empty() {
            self.clear_track();
            return;
        }
        let artist = payload_string(payload, "artist");
        let album_artist = artist.clone();
        let album = payload_string(payload, "album");
        let bundle = payload_string(payload, "bundleIdentifier");
        let unique = payload_string(payload, "uniqueIdentifier");
        let content = payload_string(payload, "contentItemIdentifier");
        let key =
            format!("{title}\u{0}{artist}\u{0}{album}\u{0}{bundle}\u{0}{unique}\u{0}{content}");
        let changed_track = key != self.track_key;
        if changed_track {
            self.track_key = key;
            self.timeline = None;
        }
        self.bundle = bundle;
        let genre = payload_string(payload, "genre");
        self.properties = MediaProperties {
            title,
            artist,
            sub_title: String::new(),
            album_title: album,
            album_artist,
            genres: genre
                .split([',', ';'])
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
            content_type: content_type(payload.get("mediaType").and_then(Value::as_str)),
        };
        let playing = payload
            .get("playing")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.playback = if playing {
            PlaybackState::Playing
        } else {
            PlaybackState::Paused
        };
        self.set_artwork(payload.get("artworkData").and_then(Value::as_str));
        let now_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |duration| duration.as_secs_f64());
        self.timeline = parse_timeline(payload, playing, now, now_epoch);
    }

    fn clear_track(&mut self) {
        let had_art = self.has_thumbnail || self.png.is_some() || self.pending_hash.is_some();
        self.properties = MediaProperties::default();
        self.playback = PlaybackState::Stopped;
        self.timeline = None;
        self.bundle.clear();
        self.track_key.clear();
        if had_art {
            self.clear_artwork();
        }
    }

    fn drain_inbox(&mut self) -> (Option<Value>, bool) {
        let mut inbox = lock(&self.inbox);
        inbox.posted = false;
        return (inbox.line.take(), inbox.ended);
    }

    fn drain_thumb_results(&mut self) {
        let results: Vec<(u64, Option<ThumbArtifact>)> = {
            let mut inbox = lock(&self.thumb_inbox);
            inbox.drain(..).collect()
        };
        for (generation, artifact) in results {
            self.apply_artifact(generation, artifact);
        }
    }

    fn effective_palette(&self) -> Palette {
        if self.has_thumbnail {
            return self.palette;
        }
        return Palette::plain();
    }

    fn page_properties(&self) -> Value {
        return media_properties(&self.properties);
    }

    fn page_thumbnail(&self) -> Value {
        let palette = self.effective_palette();
        return media_thumbnail(&MediaThumbnail {
            data_url: if self.has_thumbnail {
                self.data_url.clone()
            } else {
                String::new()
            },
            primary: css(palette.primary),
            secondary: css(palette.secondary),
            tertiary: css(palette.tertiary),
            text: css(palette.text),
            high_contrast: css(palette.high_contrast),
        });
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn timeline_seconds(&self, now: Instant) -> Option<(u32, u32)> {
        let timeline = self.timeline?;
        let position = timeline.position(now).floor();
        let duration = timeline.duration.max(0.0).floor();
        return Some((
            u32::try_from(position as u64).unwrap_or(u32::MAX),
            u32::try_from(duration as u64).unwrap_or(u32::MAX),
        ));
    }

    fn scene_snapshot(&self, timeline: Option<(u32, u32)>) -> MediaMetadataSnapshot {
        let palette = self.effective_palette();
        let (position, duration) = timeline.unwrap_or((0, 0));
        return MediaMetadataSnapshot {
            title: self.properties.title.clone(),
            artist: self.properties.artist.clone(),
            sub_title: self.properties.sub_title.clone(),
            album_title: self.properties.album_title.clone(),
            album_artist: self.properties.album_artist.clone(),
            genres: self.properties.genres.clone(),
            content_type: self.properties.content_type.clone(),
            source_app_id: self.bundle.clone(),
            state: match self.playback {
                PlaybackState::Stopped => MediaPlaybackState::Stopped,
                PlaybackState::Playing => MediaPlaybackState::Playing,
                PlaybackState::Paused => MediaPlaybackState::Paused,
            },
            position_sec: f64::from(position),
            duration_sec: f64::from(duration),
            thumbnail_bytes: if self.has_thumbnail {
                self.png.clone()
            } else {
                None
            },
            thumbnail_rev: self.thumb_rev,
            has_thumbnail: self.has_thumbnail,
            primary_color: vec3(palette.primary),
            secondary_color: vec3(palette.secondary),
            tertiary_color: vec3(palette.tertiary),
            text_color: vec3(palette.text),
            high_contrast_color: vec3(palette.high_contrast),
        };
    }

    fn emit(&mut self, engine: &mut Engine, force: bool, now: Instant, clear_timeline: bool) {
        let timeline = self.timeline_seconds(now);
        let snapshot = self.scene_snapshot(timeline);
        if force || self.last_scene.as_ref() != Some(&snapshot) {
            engine.deliver_scene_media(&snapshot);
            self.last_scene = Some(snapshot);
        }
        let status = media_status(true);
        let props = self.page_properties();
        let playback = media_playback(self.playback);
        emit_page(
            engine,
            MediaSlot::Status,
            status,
            &mut self.last_status,
            force,
        );
        emit_page(
            engine,
            MediaSlot::Properties,
            props,
            &mut self.last_properties,
            force,
        );
        if force || self.last_thumb_rev != Some(self.thumb_rev) {
            engine.broadcast_page_media(MediaSlot::Thumbnail, &self.page_thumbnail());
            self.last_thumb_rev = Some(self.thumb_rev);
        }
        emit_page(
            engine,
            MediaSlot::Playback,
            playback,
            &mut self.last_playback,
            force,
        );
        if let Some((position, duration)) = timeline {
            self.timeline_reported = true;
            let value = media_timeline(position, duration);
            emit_page(
                engine,
                MediaSlot::Timeline,
                value,
                &mut self.last_timeline,
                force,
            );
        } else if clear_timeline && self.timeline_reported {
            self.timeline_reported = false;
            let value = media_timeline(0, 0);
            emit_page(
                engine,
                MediaSlot::Timeline,
                value,
                &mut self.last_timeline,
                true,
            );
        }
    }

    pub fn sync(&mut self, engine: &mut Engine, demand: bool, force: bool) {
        let now = Instant::now();
        if demand && !self.demand {
            self.demand = true;
            self.restarts = 0;
            self.gave_up = false;
            self.next_restart = None;
            self.start_child();
            self.emit(engine, true, now, false);
        } else if !demand && self.demand {
            self.demand = false;
            self.stop_child();
            self.gave_up = false;
            self.restarts = 0;
            self.next_restart = None;
        }
        if self.demand {
            self.tick(engine, force);
        }
    }

    pub fn tick(&mut self, engine: &mut Engine, force: bool) {
        if !self.demand {
            return;
        }
        let now = Instant::now();
        let (line, drained_end) = self.drain_inbox();
        self.drain_thumb_results();
        if let Some(line) = line {
            self.apply_payload(&line, now);
        }
        let exited_process = match self.child.as_mut() {
            Some(child) => child.try_wait().ok().flatten().is_some(),
            None => false,
        };
        if drained_end || exited_process {
            let exited = self.child.is_some();
            self.stop_child();
            if exited && self.next_restart.is_none() && !self.gave_up {
                if self
                    .started
                    .is_some_and(|at| now.saturating_duration_since(at) >= HEALTHY_RUN)
                {
                    self.restarts = 0;
                }
                self.child_failed(now);
            }
        }
        if self.gave_up {
            self.emit(engine, force, now, true);
            return;
        }
        if self.child.is_none() && self.next_restart.is_some_and(|at| now >= at) {
            self.start_child();
        }
        self.emit(engine, force, now, true);
    }

    pub fn shutdown(&mut self) {
        self.demand = false;
        self.stop_child();
    }
}

impl Drop for MediaFeed {
    fn drop(&mut self) {
        self.stop_child();
    }
}

fn emit_page(
    engine: &mut Engine,
    slot: MediaSlot,
    value: Value,
    last: &mut Option<Value>,
    force: bool,
) -> bool {
    if !force && last.as_ref() == Some(&value) {
        return false;
    }
    let delivered = engine.broadcast_page_media(slot, &value);
    *last = Some(value);
    return delivered;
}

impl crate::app::App {
    pub(super) fn sync_media_demand(&mut self) {
        let demand = self.engine.media_demand();
        let force = std::mem::take(&mut self.media_force);
        self.media.sync(&mut self.engine, demand, force);
        if self.media.wants_timer() {
            if self.media_timer.is_none() {
                self.media_timer = Some(crate::platform::schedule_timer(1.0, true, || {
                    Event::MediaTick
                }));
            }
        } else {
            crate::platform::cancel_timer(self.media_timer.take());
        }
    }
}
