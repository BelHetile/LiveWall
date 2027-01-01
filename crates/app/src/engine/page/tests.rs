use serde_json::json;

use super::feed::{cache_media_slot, media_replay_slots};
use super::rules::MediaSlot;

#[test]
fn media_cache_updates_slots_and_replays_in_documented_order() {
    let mut cache = Vec::new();
    let timeline = json!({ "position": 12, "duration": 200 });
    let status = json!({ "enabled": true });
    let properties = json!({ "title": "Song" });
    let thumbnail = json!({ "thumbnail": "data:image/png;base64," });
    let playback = json!({ "state": 1 });
    cache_media_slot(&mut cache, MediaSlot::Timeline, &timeline);
    cache_media_slot(&mut cache, MediaSlot::Playback, &playback);
    cache_media_slot(&mut cache, MediaSlot::Thumbnail, &thumbnail);
    cache_media_slot(&mut cache, MediaSlot::Properties, &properties);
    cache_media_slot(&mut cache, MediaSlot::Status, &status);
    let slots: Vec<MediaSlot> = media_replay_slots(&cache)
        .into_iter()
        .map(|(slot, _)| slot)
        .collect();
    assert_eq!(
        slots,
        vec![
            MediaSlot::Status,
            MediaSlot::Properties,
            MediaSlot::Thumbnail,
            MediaSlot::Playback,
            MediaSlot::Timeline,
        ]
    );
    let updated = json!({ "title": "Next" });
    cache_media_slot(&mut cache, MediaSlot::Properties, &updated);
    let replayed = media_replay_slots(&cache);
    assert_eq!(replayed.len(), 5);
    assert_eq!(replayed[1].1, updated);
    assert_eq!(replayed[0].1, status);
}

#[test]
fn media_cache_keeps_status_and_drops_the_rest_when_disabled() {
    let mut cache = Vec::new();
    cache_media_slot(&mut cache, MediaSlot::Status, &json!({ "enabled": true }));
    cache_media_slot(
        &mut cache,
        MediaSlot::Properties,
        &json!({ "title": "Song" }),
    );
    cache_media_slot(
        &mut cache,
        MediaSlot::Thumbnail,
        &json!({ "thumbnail": "data:image/png;base64," }),
    );
    cache_media_slot(&mut cache, MediaSlot::Playback, &json!({ "state": 1 }));
    cache_media_slot(
        &mut cache,
        MediaSlot::Timeline,
        &json!({ "position": 1, "duration": 2 }),
    );
    cache_media_slot(&mut cache, MediaSlot::Status, &json!({ "enabled": false }));
    let replayed = media_replay_slots(&cache);
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].0, MediaSlot::Status);
    assert_eq!(replayed[0].1, json!({ "enabled": false }));
}

#[test]
fn media_cache_replays_only_reported_slots() {
    let mut cache = Vec::new();
    cache_media_slot(&mut cache, MediaSlot::Status, &json!({ "enabled": true }));
    cache_media_slot(&mut cache, MediaSlot::Playback, &json!({ "state": 2 }));
    let replayed = media_replay_slots(&cache);
    assert_eq!(replayed.len(), 2);
    assert_eq!(replayed[0].0, MediaSlot::Status);
    assert_eq!(replayed[1].0, MediaSlot::Playback);
}
