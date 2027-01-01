use super::*;

#[test]
fn clock_scenescript_formats_local_time_and_respects_user_property_override() {
    let script = r#"
'use strict';

export var scriptProperties = createScriptProperties()
    .addCheckbox({ name: 'use24hFormat', label: '24h', value: true })
    .addCheckbox({ name: 'showSeconds', label: 'sec', value: false })
    .addText({ name: 'delimiter', label: 'delim', value: ':' })
    .finish();

export function update(value) {
    let time = new Date();
    var hours = time.getHours();
    if (!scriptProperties.use24hFormat) {
        hours %= 12;
        if (hours == 0) hours = 12;
    }
    hours = ("00" + hours).slice(-2);
    let minutes = ("00" + time.getMinutes()).slice(-2);
    value = hours + scriptProperties.delimiter + minutes;
    if (scriptProperties.showSeconds) {
        let seconds = ("00" + time.getSeconds()).slice(-2);
        value += scriptProperties.delimiter + seconds;
    }
    return value;
}
"#;

    let mut user_props = BTreeMap::new();
    user_props.insert("_24hrsformat".to_string(), JsonValue::Bool(true));

    let script_props = serde_json::json!({
        "delimiter": ":",
        "showSeconds": true,
        "use24hFormat": { "user": "_24hrsformat", "value": true }
    });

    let mut engine = SceneScriptEngine::new((1920, 1080), &user_props).expect("engine init");
    let (handle, _) = engine
        .compile_property(
            "Clock.text",
            script,
            Some(&script_props),
            &user_props,
            &ScriptValue::String("12:34".into()),
            &ScriptLayerInfo::default(),
        )
        .expect("compile clock script");

    assert!(!engine.uses_audio());
    engine.begin_frame(1.0 / 60.0, 0.016, &AudioSpectrumSnapshot::SILENT, [0.0; 3]);
    let formatted = engine.update_string(handle, "12:34");
    assert_eq!(formatted.len(), 8, "unexpected clock format: {formatted}");
    assert_eq!(&formatted[2..3], ":");
    assert_eq!(&formatted[5..6], ":");
    assert!(formatted[0..2].parse::<u32>().unwrap() < 24);
    assert!(formatted[3..5].parse::<u32>().unwrap() < 60);
    assert!(formatted[6..8].parse::<u32>().unwrap() < 60);
}

#[test]
fn flicker_scenescript_and_isolated_scopes_run_cleanly() {
    let flicker_script = r#"
'use strict';
export var scriptProperties = createScriptProperties()
    .addSlider({ name: 'speed', value: 1, min: 0, max: 2 })
    .addSlider({ name: 'min', value: 0, min: 0, max: 1 })
    .addSlider({ name: 'max', value: 1, min: 0, max: 1 })
    .addSlider({ name: 'smooth', value: 0.5, min: 0, max: 1 })
    .finish();

var initialValue;
var flickerBase = 0;
var flickerUpdateTimer = 0.0;
var lastFlickerValue = 0.0;
var nextFlickerValue = 0.0;
const referenceDelay = 0.1;

export function update() {
    flickerUpdateTimer -= engine.frametime * scriptProperties.speed;
    if (flickerUpdateTimer <= 0.0) {
        ++flickerBase;
        lastFlickerValue = nextFlickerValue;
        var dotProduct = flickerBase * 12.9898 + flickerBase * 78.233;
        nextFlickerValue = (Math.sin(dotProduct) * 43758.5453123) % 1.0;
        flickerUpdateTimer = referenceDelay;
    }
    var flickerTime = Math.pow(flickerUpdateTimer / referenceDelay, scriptProperties.smooth);
    var flickerValue = (nextFlickerValue + (lastFlickerValue - nextFlickerValue) * flickerTime);
    return initialValue + (scriptProperties.min + flickerValue * (scriptProperties.max - scriptProperties.min));
}

export function init(value) {
    initialValue = value;
}
"#;
    let other_script = r#"
'use strict';
export var scriptProperties = createScriptProperties()
    .addText({ name: 'speed', value: 'NOT_A_NUMBER' })
    .finish();
export function update(v) { return scriptProperties.speed; }
"#;

    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let sp = serde_json::json!({ "speed": 0.5, "min": 0.0, "max": 0.5, "smooth": 1.0 });

    let (h_flicker, _) = engine
        .compile_property(
            "Head sway.blend",
            flicker_script,
            Some(&sp),
            &props,
            &ScriptValue::Float(1.0),
            &ScriptLayerInfo::default(),
        )
        .expect("compile flicker");
    let (h_other, _) = engine
        .compile_property(
            "Other.text",
            other_script,
            None,
            &props,
            &ScriptValue::String(String::new()),
            &ScriptLayerInfo::default(),
        )
        .expect("compile other");

    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for i in 0..120 {
        engine.begin_frame(
            1.0 / 60.0,
            i as f32 / 60.0,
            &AudioSpectrumSnapshot::SILENT,
            [0.0; 3],
        );
        let v = engine.update_f32(h_flicker, 1.0);
        assert!(v.is_finite(), "frame {i}: got non-finite {v}");
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    assert!(
        max_v > min_v + 0.01,
        "flicker should vary over time: min={min_v}, max={max_v}"
    );
    assert_eq!(engine.update_string(h_other, ""), "NOT_A_NUMBER");
}

#[test]
fn audio_wemath_and_settimeout_script_reacts_to_live_audio() {
    let script = r#"
'use strict';
import * as WEMath from 'WEMath';

export var scriptProperties = createScriptProperties()
    .addCheckbox({ name: 'media', value: false })
    .addCheckbox({ name: 'invert', value: false })
    .addSlider({ name: 'min', value: 0 })
    .addSlider({ name: 'max', value: 1 })
    .addSlider({ name: 'timerIn', value: 0.05 })
    .addSlider({ name: 'timerOut', value: 0.05 })
    .addSlider({ name: 'fadeInDur', value: 0.1 })
    .addSlider({ name: 'fadeOutDur', value: 0.1 })
    .finish();

const vecToggles = new Vec3(1, 1, 1);
const audioBuffer = engine.registerAudioBuffers(16);
let state, oldState, target, dur = 0, isVector, stopTimeout;

export function update(value) {
    if (oldState == undefined) {
        oldState = state;
        target = state ? scriptProperties.max : scriptProperties.min;
        return target = isVector ? lerp(value, new Vec3(target), vecToggles) : target;
    }
    if (!scriptProperties.media) state = !!(audioBuffer.average.reduce((a, b) => a + b)) ^ scriptProperties.invert;
    if (oldState != state) {
        oldState = state;
        if (stopTimeout) stopTimeout();
        if (state) stopTimeout = engine.setTimeout(() => { setTarget(scriptProperties.max, scriptProperties.fadeInDur); }, scriptProperties.timerIn * 1000);
        else stopTimeout = engine.setTimeout(() => { setTarget(scriptProperties.min, scriptProperties.fadeOutDur); }, scriptProperties.timerOut * 1000);
    }
    return lerp(value, target, dur);
}
function setTarget(targ, fadeDur) {
    target = isVector ? new Vec3(targ) : targ;
    dur = engine.frametime / Math.max(0.0001, fadeDur);
    dur = isVector ? vecToggles.multiply(dur) : dur;
}
function lerp(a, b, value) {
    return Math.max(scriptProperties.min, Math.min(WEMath.mix(a, b, value), scriptProperties.max));
}
export function init(value) {
    isVector = value.hasOwnProperty("x");
    dur = isVector ? new Vec3(dur) : dur;
    if (!scriptProperties.media) {
        state = !!(audioBuffer.average.reduce((a, b) => a + b)) ^ scriptProperties.invert;
        target = state ? scriptProperties.max : scriptProperties.min;
        return target;
    }
}
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let (handle, init_val) = engine
        .compile_property(
            "AudioFade.alpha",
            script,
            None,
            &props,
            &ScriptValue::Float(1.0),
            &ScriptLayerInfo::default(),
        )
        .expect("compile audio script");

    assert!(engine.uses_audio());
    let ScriptValue::Float(mut cur) = init_val else {
        panic!("expected float");
    };
    assert!(cur < 0.01, "silent init should be 0.0, got {cur}");

    let loud = AudioSpectrumSnapshot {
        left_64: [0.6; 64],
        right_64: [0.6; 64],
        peak: 0.6,
    };
    for i in 1..=30 {
        engine.begin_frame(1.0 / 60.0, i as f32 / 60.0, &loud, [0.0; 3]);
        cur = engine.update_f32(handle, cur);
    }
    assert!(
        cur > 0.5,
        "alpha should fade toward 1.0 under live audio, got {cur}"
    );
}

#[test]
fn runaway_infinite_loop_is_aborted_cleanly_by_interrupt_guard() {
    let evil = r#"
export function update(value) {
    while (true) {}
    return 999.0;
}
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let (handle, _) = engine
        .compile_property(
            "Evil.alpha",
            evil,
            None,
            &props,
            &ScriptValue::Float(0.75),
            &ScriptLayerInfo::default(),
        )
        .expect("compile evil");

    let t0 = Instant::now();
    for _ in 0..3 {
        let v = engine.update_f32(handle, 0.75);
        assert!((v - 0.75).abs() < 1e-6);
    }
    let elapsed = t0.elapsed();
    assert!(
        elapsed < SCRIPT_START_TIMEOUT * 2,
        "interrupt guard took too long: {elapsed:?}"
    );

    let t1 = Instant::now();
    let v2 = engine.update_f32(handle, 0.75);
    assert!((v2 - 0.75).abs() < 1e-6);
    assert!(t1.elapsed() < Duration::from_millis(5));
}

#[test]
fn media_listeners_and_get_layer_cross_references_work_live() {
    use crate::audio::MediaPlaybackState;

    let artist_script = r#"
'use strict';
export let __workshopId = '2877039332';
var mediaData = "";
export function update(value) { return mediaData; }
export function mediaPropertiesChanged(event) { mediaData = event.artist; }
"#;
    let sibling_script = r#"
'use strict';
export function update(v) {
    const other = thisScene.getLayer('Artist Name');
    return other ? other.alpha : -1;
}
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let artist_info = ScriptLayerInfo {
        name: "Artist Name".into(),
        alpha: 0.42,
        ..Default::default()
    };
    let (h_artist, _) = engine
        .compile_property(
            "Artist Name.text",
            artist_script,
            None,
            &props,
            &ScriptValue::String("Artist Name".into()),
            &artist_info,
        )
        .expect("compile artist");
    let (h_sib, _) = engine
        .compile_property(
            "Sibling.alpha",
            sibling_script,
            None,
            &props,
            &ScriptValue::Float(1.0),
            &ScriptLayerInfo {
                key: 1,
                name: "Sibling".into(),
                ..Default::default()
            },
        )
        .expect("compile sibling");

    assert!(engine.uses_media());
    assert_eq!(engine.update_string(h_artist, "Artist Name"), "");

    engine.dispatch_media(&MediaMetadataSnapshot {
        title: "Suburbs".into(),
        artist: "ChillLofi".into(),
        state: MediaPlaybackState::Playing,
        position_sec: 12.5,
        duration_sec: 180.0,
        ..Default::default()
    });
    assert_eq!(engine.update_string(h_artist, ""), "ChillLofi");
    assert!((engine.update_f32(h_sib, 1.0) - 0.42).abs() < 1e-4);
}

#[test]
fn media_timeline_and_status_listeners_receive_dispatched_events() {
    use crate::audio::MediaPlaybackState;

    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("init engine");
    let script = r#"
'use strict';
let lastSummary = 'waiting';
export function mediaStatusChanged(ev) {
    if (ev && ev.enabled) lastSummary = 'enabled';
}
export function mediaTimelineChanged(ev) {
    lastSummary = Math.round(ev.position) + '/' + Math.round(ev.duration);
}
export function update() {
    return lastSummary;
}
"#;
    let (h, _) = engine
        .compile_property(
            "lyrics_pos",
            script,
            None,
            &props,
            &ScriptValue::String("waiting".into()),
            &ScriptLayerInfo {
                name: "Lyrics".into(),
                ..Default::default()
            },
        )
        .expect("compile timeline listener");
    assert!(engine.uses_media());
    engine.dispatch_media(&MediaMetadataSnapshot {
        title: "Song".into(),
        artist: "Band".into(),
        state: MediaPlaybackState::Playing,
        position_sec: 42.0,
        duration_sec: 210.0,
        ..Default::default()
    });
    assert_eq!(engine.update_string(h, ""), "42/210");
}

#[test]
fn media_status_playback_and_timeline_events_reach_scripts() {
    use crate::audio::MediaPlaybackState;

    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1280, 720), &props).expect("init engine");
    let script = r#"
'use strict';
let log = '';
export function mediaStatusChanged(ev) { log += 's' + (ev.enabled ? '1' : '0'); }
export function mediaPlaybackChanged(ev) { log += 'p' + ev.state; }
export function mediaTimelineChanged(ev) { log += 't' + ev.position + '/' + ev.duration; }
export function update() { return log; }
"#;
    let (handle, _) = engine
        .compile_property(
            "timeline",
            script,
            None,
            &props,
            &ScriptValue::String(String::new()),
            &ScriptLayerInfo {
                name: "Timeline".into(),
                ..Default::default()
            },
        )
        .expect("compile media script");
    assert!(engine.uses_media());
    let mut snapshot = MediaMetadataSnapshot {
        title: "Song".into(),
        state: MediaPlaybackState::Playing,
        position_sec: 12.0,
        duration_sec: 180.0,
        ..Default::default()
    };
    engine.dispatch_media(&snapshot);
    assert_eq!(engine.update_string(handle, ""), "s1p1t12/180");
    snapshot.position_sec = 13.0;
    engine.dispatch_media(&snapshot);
    assert_eq!(engine.update_string(handle, ""), "s1p1t12/180t13/180");
    snapshot.state = MediaPlaybackState::Paused;
    engine.dispatch_media(&snapshot);
    assert_eq!(engine.update_string(handle, ""), "s1p1t12/180t13/180p2");
    engine.dispatch_media(&snapshot);
    assert_eq!(engine.update_string(handle, ""), "s1p1t12/180t13/180p2");
    snapshot.position_sec = 40.0;
    snapshot.state = MediaPlaybackState::Stopped;
    engine.dispatch_media(&snapshot);
    assert_eq!(
        engine.update_string(handle, ""),
        "s1p1t12/180t13/180p2p0t40/180"
    );
}

#[test]
fn media_thumbnail_events_and_diffing_reach_scripts() {
    use crate::audio::MediaPlaybackState;

    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1280, 720), &props).expect("init engine");
    let script = r#"
'use strict';
let summary = 'none';
let thumbs = 0;
let props = 0;
export function mediaThumbnailChanged(ev) {
    thumbs += 1;
    summary = (ev.hasThumbnail ? 't' : 'f') + ':' + ev.primaryColor.x.toFixed(2) + ':' + ev.secondaryColor.y.toFixed(2);
}
export function mediaPropertiesChanged(ev) {
    props += 1;
    summary = ev.title + '|' + ev.genres + '|' + ev.contentType;
}
export function update() {
    return summary + '#' + thumbs + '#' + props;
}
"#;
    let (handle, _) = engine
        .compile_property(
            "media",
            script,
            None,
            &props,
            &ScriptValue::String("none".into()),
            &ScriptLayerInfo {
                name: "Media".into(),
                ..Default::default()
            },
        )
        .expect("compile media script");
    assert!(engine.uses_media());
    let mut snapshot = MediaMetadataSnapshot {
        title: "Song".into(),
        artist: "Band".into(),
        genres: "rock, pop".into(),
        content_type: "music".into(),
        state: MediaPlaybackState::Playing,
        has_thumbnail: true,
        primary_color: [1.0, 0.0, 0.0],
        secondary_color: [0.0, 0.5, 0.0],
        ..Default::default()
    };
    engine.dispatch_media(&snapshot);
    assert_eq!(engine.update_string(handle, ""), "t:1.00:0.50#1#1");
    snapshot.title = "Other".into();
    engine.dispatch_media(&snapshot);
    assert_eq!(
        engine.update_string(handle, ""),
        "Other|rock, pop|music#1#2"
    );
    snapshot.primary_color = [0.0, 0.0, 1.0];
    engine.dispatch_media(&snapshot);
    assert_eq!(engine.update_string(handle, ""), "t:0.00:0.50#2#2");
    snapshot.title = "Third".into();
    snapshot.has_thumbnail = true;
    engine.dispatch_media(&snapshot);
    assert_eq!(
        engine.update_string(handle, ""),
        "Third|rock, pop|music#2#3"
    );
    snapshot.title = "Third".into();
    engine.dispatch_media(&snapshot);
    assert_eq!(
        engine.update_string(handle, ""),
        "Third|rock, pop|music#2#3"
    );
}

#[test]
fn interactive_cursor_down_and_cross_layer_mutations_work() {
    let controller_script = r#"
'use strict';
let jumpVelocity = 0.0;
let initialPosition;
let pos;
let walkLayer;
let jumpLayer;
export function init() {
    initialPosition = thisLayer.origin;
    pos = thisLayer.origin;
    walkLayer = thisLayer;
    jumpLayer = thisScene.getLayer('vita_jump');
    localStorage.set('highscore', 7, localStorage.LOCATION_GLOBAL);
}
export function cursorDown(event) {
    if (walkLayer.visible) {
        jumpVelocity = 700;
        walkLayer.visible = false;
        jumpLayer.visible = true;
    }
}
export function update() {
    const dt = engine.frametime;
    if (jumpVelocity > 50.0) {
        pos.y += jumpVelocity * dt;
        jumpVelocity -= jumpVelocity * dt;
    }
    jumpLayer.origin = pos;
    walkLayer.origin = pos;
}
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((343, 193), &props).expect("engine init");
    let walk_info = ScriptLayerInfo {
        name: "mario_walk_1".into(),
        origin: [107.0, 22.8, 0.0],
        visible: true,
        ..Default::default()
    };
    let jump_info = ScriptLayerInfo {
        key: 1,
        name: "vita_jump".into(),
        origin: [68.0, 63.0, 0.0],
        visible: false,
        ..Default::default()
    };
    engine.register_layer_snapshot(&walk_info);
    engine.register_layer_snapshot(&jump_info);

    let (handle, _) = engine
        .compile_property(
            "mario_walk_1.visible",
            controller_script,
            None,
            &props,
            &ScriptValue::Bool(true),
            &walk_info,
        )
        .expect("compile controller");

    engine.dispatch_cursor_down([150.0, 100.0, 0.0]);
    let after_click = engine.take_layer_mutations();
    assert!(!after_click[0].visible.unwrap());
    assert!(after_click[1].visible.unwrap());

    engine.begin_frame(
        1.0 / 30.0,
        1.0 / 30.0,
        &AudioSpectrumSnapshot::SILENT,
        [150.0, 100.0, 0.0],
    );
    let _ = engine.update_bool(handle, false);
    let after_tick = engine.take_layer_mutations();
    let jump = after_tick.iter().find(|c| c.key == 1).unwrap();
    assert!(
        jump.origin.unwrap()[1] > 40.0,
        "expected jump sprite to rise upward, got {:?}",
        jump.origin
    );
    assert!(engine.has_cursor_handlers());
}

#[test]
fn initial_layer_config_round_trips_into_created_layer() {
    let script = r#"
'use strict';
export function init(value) {
    const cfg = thisScene.getInitialLayerConfig(thisLayer);
    if (!cfg || cfg.image !== 'models/source.json' || !cfg.size || cfg.size.x !== 64) return false;
    const made = thisScene.createLayer(cfg);
    if (!made) return false;
    made.origin = new Vec3(7, 8, 9);
    return true;
}
export function update(value) { return value; }
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = ScriptLayerInfo {
        name: "source".into(),
        config: serde_json::json!({
            "image": "models/source.json",
            "size": "64 32",
        }),
        ..Default::default()
    };
    let (_, created) = engine
        .compile_property(
            "source.visible",
            script,
            None,
            &props,
            &ScriptValue::Bool(false),
            &info,
        )
        .expect("compile initial config script");
    assert!(matches!(created, ScriptValue::Bool(true)));
    let ops = engine.take_scene_ops();
    let object = ops
        .layer_ops
        .iter()
        .find_map(|op| match op {
            ScriptLayerOp::Create { object, .. } => Some(object),
            _ => None,
        })
        .expect("created layer op");
    assert_eq!(object["image"], "models/source.json");
    assert_eq!(object["size"], "64 32");
    let mutations = engine.take_layer_mutations();
    let made = mutations
        .iter()
        .find(|change| change.key != 0)
        .expect("created layer mutation");
    assert_eq!(made.origin, Some([7.0, 8.0, 9.0]));
}

#[test]
fn texture_animation_set_frame_reports_tex_frame_mutation() {
    let script = r#"
'use strict';
export function update(value) {
    thisLayer.getTextureAnimation().setFrame(1);
    return value;
}
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = ScriptLayerInfo {
        name: "number.am.pm".into(),
        visible: true,
        ..Default::default()
    };
    engine.register_layer_snapshot(&info);
    let (handle, _) = engine
        .compile_property(
            "number.am.pm.visible",
            script,
            None,
            &props,
            &ScriptValue::Bool(true),
            &info,
        )
        .expect("compile setFrame script");
    assert!(!engine.has_cursor_handlers());
    let _ = engine.update_bool(handle, true);
    let muts = engine.take_layer_mutations();
    assert_eq!(muts[0].tex_frame, Some(1));
}

#[test]
fn extended_we_scenescript_apis_work_without_throwing() {
    let script = r#"
'use strict';
import * as WEMath from 'WEMath';
import * as WEVector from 'WEVector';
export function init(value) {
    shared.greeting = 'ok';
    const tod = engine.timeOfDay;
    const fx = thisLayer.getEffect('blur');
    const anim = thisLayer.getAnimationLayer(0);
    const initLayer = thisScene.getInitialLayer('BG');
    const angle = WEVector.angleVector3(new Vec3(0, 90, 0));
    if (shared.greeting === 'ok'
        && tod >= 0.0 && tod < 1.0
        && fx && fx.visible === true
        && anim && anim.isPlaying()
        && initLayer && initLayer.name === 'BG'
        && engine.isDesktopDevice()
        && engine.isLandscape()
        && WEMath.fract(1.75) > 0.7
        && angle.z > 0.9) {
        return 42.0;
    }
    return -1.0;
}
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let bg = ScriptLayerInfo {
        name: "BG".into(),
        effects: serde_json::json!([{ "name": "blur", "visible": true, "passes": [{}] }]),
        ..Default::default()
    };
    engine.register_layer_snapshot(&bg);
    let (_h, init_val) = engine
        .compile_property(
            "BG.alpha",
            script,
            None,
            &props,
            &ScriptValue::Float(1.0),
            &bg,
        )
        .expect("compile extended API script");
    assert_eq!(init_val, ScriptValue::Float(42.0));
}

#[test]
fn texture_animation_stop_and_play_control_spritesheet_frames() {
    let script = r#"
'use strict';
let started = false;
export function update(value) {
    const ani = thisLayer.getTextureAnimation();
    if (!started) {
        started = true;
        ani.stop();
        if (ani.frameCount !== 10 || Math.abs(ani.duration - 2.0) > 0.01) return false;
        engine.setTimeout(() => { ani.play(); }, 500);
    }
    return value;
}
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = ScriptLayerInfo {
        name: "firework".into(),
        ..Default::default()
    };
    engine.register_layer_snapshot(&info);
    engine.set_layer_texture_animation(0, 10, 2.0);
    let (handle, _) = engine
        .compile_property(
            "firework.visible",
            script,
            None,
            &props,
            &ScriptValue::Bool(true),
            &info,
        )
        .expect("compile firework script");

    let audio = AudioSpectrumSnapshot::default();
    engine.begin_frame(0.1, 0.1, &audio, [0.0; 3]);
    assert!(engine.update_bool(handle, true));
    let muts = engine.take_layer_mutations();
    assert_eq!(muts[0].tex_frame, Some(0));

    engine.begin_frame(0.2, 0.3, &audio, [0.0; 3]);
    assert!(engine.update_bool(handle, true));
    assert!(engine.take_layer_mutations().is_empty());

    engine.begin_frame(0.3, 0.6, &audio, [0.0; 3]);
    let _ = engine.update_bool(handle, true);
    let _ = engine.take_layer_mutations();
    engine.begin_frame(0.6, 1.2, &audio, [0.0; 3]);
    let muts2 = engine.take_layer_mutations();
    assert_eq!(muts2[0].tex_frame, Some(3));
}

#[test]
fn a_minified_script_keeps_its_exports() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = ScriptLayerInfo::default();
    let start = ScriptValue::Float(1.0);
    for script in [
        "'use strict';let n=4;export function update(v){return n}",
        "let n=4;function f(v){return n}export{f as update};",
        "function update(v){return 4}export { update };",
    ] {
        let (handle, _) = engine
            .compile_property("x.alpha", script, None, &props, &start, &info)
            .expect(script);
        assert_eq!(engine.update_f32(handle, 1.0), 4.0, "{script}");
    }
}

#[test]
fn a_video_that_does_not_loop_ends_once() {
    let script = r#"
'use strict';
let ended = 0;
export function init(value) {
    const video = thisLayer.getVideoTexture();
    video.loop = false;
    video.rate = 2;
    video.addEndedCallback(() => { ended += 1; });
    return value;
}
export function update(value) {
    return ended === 1 && !thisLayer.getVideoTexture().isPlaying();
}
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = ScriptLayerInfo::default();
    engine.register_layer_snapshot(&info);
    engine.set_layer_video(0, 3, 2.0);
    let start = ScriptValue::Bool(false);
    let (handle, _) = engine
        .compile_property("clip.visible", script, None, &props, &start, &info)
        .expect("compile video script");
    let audio = AudioSpectrumSnapshot::default();
    let mut seen = Vec::new();
    for step in 1..=6 {
        engine.begin_frame(0.25, step as f32 * 0.25, &audio, [0.0; 3]);
        seen.push(engine.update_bool(handle, false));
    }
    assert_eq!(seen, [false, false, false, true, true, true]);
    let times: Vec<f64> = engine
        .take_scene_ops()
        .layer_ops
        .iter()
        .filter_map(|op| match op {
            ScriptLayerOp::Video { video: 3, time } => Some(*time),
            _ => None,
        })
        .collect();
    assert_eq!(times, [0.5, 1.0, 1.5, 1.999]);
}

#[test]
fn resize_general_settings_and_destroy_events_reach_scripts() {
    let script = r#"
'use strict';
export function init() {
    localStorage.set('resize', '', localStorage.LOCATION_GLOBAL);
    localStorage.set('language', '', localStorage.LOCATION_GLOBAL);
    localStorage.set('destroyed', '', localStorage.LOCATION_GLOBAL);
    return 0;
}
export function resizeScreen(size) {
    localStorage.set('resize', size.x + 'x' + size.y, localStorage.LOCATION_GLOBAL);
}
export function applyGeneralSettings(changed) {
    localStorage.set('language', String(changed.language), localStorage.LOCATION_GLOBAL);
}
export function destroy() {
    localStorage.set('destroyed', 'yes', localStorage.LOCATION_GLOBAL);
}
export function update(value) {
    return value + 1;
}
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((800, 600), &props).expect("engine init");
    let info = ScriptLayerInfo::default();
    engine.register_layer_snapshot(&info);
    let (handle, _) = engine
        .compile_property(
            "alpha",
            script,
            None,
            &props,
            &ScriptValue::Float(0.0),
            &info,
        )
        .expect("compile events script");
    engine.dispatch_resize_screen((800.0, 600.0), (1024.0, 768.0));
    engine.dispatch_general_settings(&serde_json::json!({ "language": "ru" }));
    assert_eq!(engine.update_f32(handle, 0.0), 1.0);
    engine.destroy();
    engine.destroy();
    assert_eq!(engine.update_f32(handle, 5.0), 5.0);
    let saved: JsonValue =
        serde_json::from_str(&engine.take_storage().expect("storage")).expect("json");
    assert_eq!(saved["global"]["resize"], "\"1024x768\"");
    assert_eq!(saved["global"]["language"], "\"ru\"");
    assert_eq!(saved["global"]["destroyed"], "\"yes\"");
}

#[test]
fn init_exceptions_are_tolerated_and_update_errors_retry_until_limit() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = ScriptLayerInfo::default();
    let init_throws = r#"
'use strict';
export function init(v) { throw new Error('init boom'); }
export function update(v) { return v + 1; }
"#;
    let (h, init_val) = engine
        .compile_property(
            "BG.alpha",
            init_throws,
            None,
            &props,
            &ScriptValue::Float(4.0),
            &info,
        )
        .expect("init exception tolerated");
    assert_eq!(init_val, ScriptValue::Float(4.0));
    assert_eq!(engine.update_f32(h, 4.0), 5.0);

    let retry = r#"
'use strict';
let tries = 0;
export function init(v) { return v; }
export function update(v) {
    tries += 1;
    if (tries <= 2) throw new Error('transient');
    return v + 10;
}
"#;
    let (h2, _) = engine
        .compile_property(
            "BG.alpha",
            retry,
            None,
            &props,
            &ScriptValue::Float(1.0),
            &info,
        )
        .expect("compile retrying script");
    assert_eq!(engine.update_f32(h2, 1.0), 1.0);
    assert_eq!(engine.update_f32(h2, 1.0), 1.0);
    assert_eq!(engine.update_f32(h2, 1.0), 11.0);

    let always = r#"
'use strict';
export function init(v) { return v; }
export function update(v) { throw new Error('permanent'); }
"#;
    let (h3, _) = engine
        .compile_property(
            "BG.alpha",
            always,
            None,
            &props,
            &ScriptValue::Float(7.0),
            &info,
        )
        .expect("compile always-failing script");
    for _ in 0..16 {
        assert_eq!(engine.update_f32(h3, 7.0), 7.0);
    }
    assert!(engine.scripts[h3.0].faulted);
}

#[test]
fn apply_user_properties_runs_after_all_inits() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = ScriptLayerInfo::default();
    let script = r#"
'use strict';
export function init(v) {
    shared.log = shared.log || [];
    shared.log.push('init' + v);
    return v;
}
export function applyUserProperties(p) {
    shared.log.push('apply');
}
export function update(v) {
    return shared.log.join(',');
}
"#;
    let _ = engine
        .compile_property(
            "A.text",
            script,
            None,
            &props,
            &ScriptValue::String("a".into()),
            &info,
        )
        .expect("compile first");
    let (h, _) = engine
        .compile_property(
            "B.text",
            script,
            None,
            &props,
            &ScriptValue::String("b".into()),
            &info,
        )
        .expect("compile second");
    assert_eq!(engine.update_string(h, "x"), "inita,initb");
    engine.apply_user_properties();
    assert_eq!(engine.update_string(h, "x"), "inita,initb,apply,apply");
}

#[test]
fn camera_transform_api_round_trips_initial_and_scripted_transforms() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = ScriptLayerInfo::default();
    engine.set_initial_camera_transforms([1.0, 2.0, 3.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let script = r#"
'use strict';
export function init(v) {
    const init = thisScene.getInitialCameraTransforms();
    thisScene.setCameraTransforms({ eye: new Vec3(3, 4, 5), center: new Vec3(1, 2, 3), up: new Vec3(0, 1, 0) });
    return init.eye.z;
}
export function update(v) { return v; }
"#;
    let (_, init_val) = engine
        .compile_property(
            "Cam.fov",
            script,
            None,
            &props,
            &ScriptValue::Float(0.0),
            &info,
        )
        .expect("compile camera script");
    assert_eq!(init_val, ScriptValue::Float(3.0));
    assert_eq!(
        engine.take_camera_transforms(),
        Some(([3.0, 4.0, 5.0], [1.0, 2.0, 3.0], [0.0, 1.0, 0.0]))
    );
    assert_eq!(engine.take_camera_transforms(), None);
}

#[test]
fn live_user_property_change_notifies_only_changed_keys_and_updates_script_properties() {
    let script = r#"
'use strict';
export var scriptProperties = createScriptProperties()
    .addSlider({ name: 'speed', value: 1 })
    .addColor({ name: 'tint', value: '0.5 0.5 0.5' })
    .finish();
var lastChangedKeys = [];
globalThis.__tintIsVec3 = false;
export function applyUserProperties(changed) {
    lastChangedKeys = Object.keys(changed);
    if (changed.tint !== undefined) {
        globalThis.__tintIsVec3 = changed.tint instanceof Vec3;
    }
}
export function update(v) {
    return v + scriptProperties.speed + scriptProperties.tint.x
        + engine.userProperties.speed + lastChangedKeys.length
        + (globalThis.__tintIsVec3 ? 0.125 : 0);
}
"#;
    let mut props = BTreeMap::new();
    props.insert("speed".to_string(), JsonValue::from(1));
    props.insert("tint".to_string(), JsonValue::String("0.5 0.5 0.5".into()));
    let mut kinds = BTreeMap::new();
    kinds.insert("speed".to_string(), "slider".to_string());
    kinds.insert("tint".to_string(), "color".to_string());
    let sp = serde_json::json!({
        "speed": { "user": "speed", "value": 1 },
        "tint": { "user": "tint", "value": "0.5 0.5 0.5" }
    });
    let mut engine = SceneScriptEngine::new_with_property_kinds((1920, 1080), &props, &kinds)
        .expect("engine init");
    let (handle, init_val) = engine
        .compile_property(
            "x.alpha",
            script,
            Some(&sp),
            &props,
            &ScriptValue::Float(0.0),
            &ScriptLayerInfo::default(),
        )
        .expect("compile script");
    assert_eq!(init_val, ScriptValue::Float(0.0));
    engine.apply_user_properties();
    let initial = match engine.update_numbers(handle, &ScriptValue::Float(0.0)) {
        ScriptValue::Float(v) => v,
        other => panic!("unexpected {other:?}"),
    };
    assert!((initial - 4.625).abs() < 1e-5, "initial {initial}");

    let mut next = props.clone();
    next.insert("speed".to_string(), JsonValue::from(3));
    let changed = BTreeMap::from([("speed".to_string(), JsonValue::from(3))]);
    engine.apply_user_properties_changed(&next, &changed);
    let moved = match engine.update_numbers(handle, &ScriptValue::Float(0.0)) {
        ScriptValue::Float(v) => v,
        other => panic!("unexpected {other:?}"),
    };
    assert!((moved - 7.625).abs() < 1e-5, "speed change {moved}");

    let mut tinted = next.clone();
    tinted.insert(
        "tint".to_string(),
        JsonValue::String("0.25 0.5 0.75".into()),
    );
    let changed = BTreeMap::from([(
        "tint".to_string(),
        JsonValue::String("0.25 0.5 0.75".into()),
    )]);
    engine.apply_user_properties_changed(&tinted, &changed);
    let color = match engine.update_numbers(handle, &ScriptValue::Float(0.0)) {
        ScriptValue::Float(v) => v,
        other => panic!("unexpected {other:?}"),
    };
    assert!((color - 7.375).abs() < 1e-5, "color change {color}");
}

#[test]
fn live_layer_field_sync_is_visible_to_other_scripts() {
    let script = r#"
'use strict';
export function update(value) {
    return thisScene.getLayer("Target").text;
}
"#;
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let target = ScriptLayerInfo {
        key: 0,
        name: "Target".into(),
        visible: true,
        text: "+1".into(),
        ..Default::default()
    };
    engine.register_layer_snapshot(&target);
    let reader = ScriptLayerInfo {
        key: 1,
        name: "Reader".into(),
        visible: true,
        ..Default::default()
    };
    let (handle, _) = engine
        .compile_property(
            "Reader.text",
            script,
            None,
            &props,
            &ScriptValue::String("+1".into()),
            &reader,
        )
        .expect("compile reader script");
    assert_eq!(engine.update_string(handle, "+1"), "+1");
    engine.sync_layer_field(0, "text", &JsonValue::String("LiveWall Test 42".into()));
    assert_eq!(engine.update_string(handle, "+1"), "LiveWall Test 42");
}

#[test]
fn live_user_property_update_keeps_engine_user_properties_identity() {
    let script = r#"
'use strict';
var cached = null;
export function init(v) {
    cached = engine.userProperties;
    return v;
}
export function update(v) {
    return v + cached.speed;
}
"#;
    let mut props = BTreeMap::new();
    props.insert("speed".to_string(), JsonValue::from(2));
    let kinds = BTreeMap::from([("speed".to_string(), "slider".to_string())]);
    let mut engine = SceneScriptEngine::new_with_property_kinds((1920, 1080), &props, &kinds)
        .expect("engine init");
    let (handle, _) = engine
        .compile_property(
            "x.alpha",
            script,
            None,
            &props,
            &ScriptValue::Float(0.0),
            &ScriptLayerInfo::default(),
        )
        .expect("compile script");
    let first = match engine.update_numbers(handle, &ScriptValue::Float(0.0)) {
        ScriptValue::Float(v) => v,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(first, 2.0);
    let next = BTreeMap::from([("speed".to_string(), JsonValue::from(5))]);
    engine.apply_user_properties_changed(&next, &next);
    let second = match engine.update_numbers(handle, &ScriptValue::Float(0.0)) {
        ScriptValue::Float(v) => v,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(second, 5.0);
}

#[test]
fn user_properties_coerce_integer_like_combos_and_color_values() {
    let script = r#"
'use strict';
var initial = null;
export function init(v) {
    initial = {
        a: engine.userProperties.a,
        b: engine.userProperties.b,
        c: engine.userProperties.c,
        tintIsVec3: engine.userProperties.tint instanceof Vec3,
    };
    return v;
}
export function applyUserProperties(changed) {
    if (changed.a !== undefined) {
        globalThis.__changedA = changed.a;
        globalThis.__changedAType = typeof changed.a;
    }
}
export function update(v) {
    return v
        + (typeof initial.a === 'number' ? initial.a : -100)
        + (typeof initial.b === 'number' ? initial.b : -100)
        + (typeof initial.c === 'string' ? 1 : -100)
        + (initial.tintIsVec3 ? 0.25 : -100)
        + (typeof globalThis.__changedA === 'number' ? globalThis.__changedA : 0)
        + (globalThis.__changedAType === 'number' ? 0.5 : 0);
}
"#;
    let props = BTreeMap::from([
        ("a".to_string(), JsonValue::String("2".into())),
        ("b".to_string(), JsonValue::String("3".into())),
        ("c".to_string(), JsonValue::String("4".into())),
        ("tint".to_string(), JsonValue::String("0.5 0.5 0.5".into())),
    ]);
    let kinds = BTreeMap::from([
        ("a".to_string(), "combo-int".to_string()),
        ("b".to_string(), "combo-any".to_string()),
        ("c".to_string(), "combo-str".to_string()),
        ("tint".to_string(), "color".to_string()),
    ]);
    let mut engine = SceneScriptEngine::new_with_property_kinds((1920, 1080), &props, &kinds)
        .expect("engine init");
    let (handle, _) = engine
        .compile_property(
            "x.alpha",
            script,
            None,
            &props,
            &ScriptValue::Float(0.0),
            &ScriptLayerInfo::default(),
        )
        .expect("compile script");
    let value = |engine: &mut SceneScriptEngine| match engine
        .update_numbers(handle, &ScriptValue::Float(0.0))
    {
        ScriptValue::Float(v) => v,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(value(&mut engine), 6.25);
    let next = BTreeMap::from([("a".to_string(), JsonValue::String("5".into()))]);
    engine.apply_user_properties_changed(&next, &next);
    assert_eq!(value(&mut engine), 11.75);
}

fn test_layer(key: u32, name: &str) -> ScriptLayerInfo {
    return ScriptLayerInfo {
        key,
        name: name.into(),
        visible: true,
        ..Default::default()
    };
}

fn translate_matrix(x: f32, y: f32, z: f32) -> [f32; 16] {
    let mut m = [0.0f32; 16];
    m[0] = 1.0;
    m[5] = 1.0;
    m[10] = 1.0;
    m[15] = 1.0;
    m[12] = x;
    m[13] = y;
    m[14] = z;
    return m;
}

fn compile_update(
    engine: &mut SceneScriptEngine,
    label: &str,
    script: &str,
    info: &ScriptLayerInfo,
) -> ScriptHandle {
    let props = BTreeMap::new();
    let (handle, _) = engine
        .compile_property(
            label,
            script,
            None,
            &props,
            &ScriptValue::String(String::new()),
            info,
        )
        .expect("compile test script");
    return handle;
}

fn json_output(text: &str) -> serde_json::Value {
    return serde_json::from_str(text).expect("json output");
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "expected {expected}, got {actual}"
    );
}

fn array_close(actual: &serde_json::Value, expected: &[f64]) {
    let values = actual.as_array().expect("array");
    assert_eq!(values.len(), expected.len());
    for (value, want) in values.iter().zip(expected) {
        close(value.as_f64().expect("number"), *want, 1e-4);
    }
}

#[test]
fn bone_api_reads_writes_and_reports_ordered_overrides() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let mut target = test_layer(0, "Target");
    target.origin = [10.0, 20.0, 0.0];
    target.bone_count = 2;
    target.bones = vec![
        ScriptBoneInfo {
            name: "root".into(),
            parent: -1,
            local: translate_matrix(10.0, 0.0, 0.0),
        },
        ScriptBoneInfo {
            name: "child".into(),
            parent: 0,
            local: translate_matrix(0.0, 5.0, 0.0),
        },
    ];
    target.attachments = vec![ScriptAttachmentInfo {
        name: "head".into(),
        bone: 1,
        local: translate_matrix(0.0, 0.0, 3.0),
    }];
    engine.register_layer_snapshot(&target);
    let ctrl = test_layer(1, "Controller");
    engine.register_layer_snapshot(&ctrl);
    let query = r#"
'use strict';
export function update() {
    const t = thisScene.getLayer("Target");
    const lo = t.getLocalBoneOrigin("child");
    const la = t.getLocalBoneAngles("child");
    const bt = t.getBoneTransform("child");
    const am = t.getAttachmentMatrix("head");
    const aa = t.getAttachmentAngles("head");
    const na = t.getAttachmentMatrix("missing");
    return JSON.stringify({
        count: t.getBoneCount(),
        index: t.getBoneIndex("child"),
        empty: t.getBoneIndex(""),
        stringNumeric: t.getBoneIndex("1"),
        parent: t.getBoneParentIndex("child"),
        rootParent: t.getBoneParentIndex("root"),
        badParent: t.getBoneParentIndex(99),
        localOrigin: [lo.x, lo.y, lo.z],
        localAngles: [la.x, la.y, la.z],
        bonePos: [bt.m[12], bt.m[13], bt.m[14]],
        missingTransform: t.getBoneTransform("nope") === null,
        missingLocal: t.getLocalBoneTransform("nope") === null,
        attachmentIndex: t.getAttachmentIndex("head"),
        missingAttachment: t.getAttachmentIndex(""),
        attachmentPos: [am.m[12], am.m[13], am.m[14]],
        attachmentAngles: [aa.x, aa.y, aa.z],
        fallbackPos: [na.m[12], na.m[13], na.m[14]],
        blend: [t.getBlendShapeIndex("smile"), t.getBlendShapeIndex(3), t.getBlendShapeWeight(0)],
    });
}
"#;
    let query_handle = compile_update(&mut engine, "Controller.text", query, &ctrl);
    let before = json_output(&engine.update_string(query_handle, ""));
    assert_eq!(before["count"], 2);
    assert_eq!(before["index"], 1);
    assert_eq!(before["empty"], -1);
    assert_eq!(before["stringNumeric"], -1);
    assert_eq!(before["parent"], 0);
    assert_eq!(before["rootParent"], -1);
    assert_eq!(before["badParent"], -1);
    array_close(&before["localOrigin"], &[0.0, 5.0, 0.0]);
    array_close(&before["bonePos"], &[20.0, 25.0, 0.0]);
    array_close(&before["attachmentPos"], &[20.0, 25.0, 3.0]);
    array_close(&before["attachmentAngles"], &[0.0, 0.0, 0.0]);
    assert_eq!(before["missingTransform"], true);
    assert_eq!(before["missingLocal"], true);
    assert_eq!(before["attachmentIndex"], 0);
    assert_eq!(before["missingAttachment"], -1);
    assert_eq!(before["blend"][0], -1);
    assert_eq!(before["blend"][1], -1);
    assert_eq!(before["blend"][2].as_f64().unwrap(), 0.0);

    let mutator = r#"
'use strict';
export function update(v) {
    const t = thisScene.getLayer("Target");
    t.setLocalBoneOrigin("child", new Vec3(1, 2, 3));
    t.setLocalBoneAngles("child", new Vec3(0, 0, Math.PI / 2));
    t.setLocalBoneTransform("root", new Mat4([
        1, 0, 0, 0,
        0, 1, 0, 0,
        0, 0, 1, 0,
        4, 5, 6, 1,
    ]));
    t.setBoneTransform("child", new Mat4([
        1, 0, 0, 0,
        0, 1, 0, 0,
        0, 0, 1, 0,
        20, 30, 40, 1,
    ]));
    t.setLocalBoneOrigin("missing", new Vec3(9, 9, 9));
    t.setLocalBoneTransform("root", "bad");
    t.applyBonePhysicsImpulse("root", new Vec3(1, 0, 0), new Vec3(0, 1, 0));
    t.resetBonePhysicsSimulation("root");
    return v;
}
"#;
    let mutator_layer = test_layer(2, "Mutator");
    engine.register_layer_snapshot(&mutator_layer);
    let mutate_handle = compile_update(&mut engine, "Mutator.text", mutator, &mutator_layer);
    engine.update_string(mutate_handle, "");
    let after = json_output(&engine.update_string(query_handle, ""));
    array_close(&after["localOrigin"], &[1.0, 2.0, 3.0]);
    close(
        after["localAngles"][2].as_f64().unwrap(),
        std::f64::consts::FRAC_PI_2,
        1e-5,
    );
    close(after["bonePos"][0].as_f64().unwrap(), 20.0, 1e-4);
    close(after["bonePos"][1].as_f64().unwrap(), 30.0, 1e-4);
    close(after["bonePos"][2].as_f64().unwrap(), 40.0, 1e-4);
    close(after["attachmentPos"][2].as_f64().unwrap(), 43.0, 1e-4);
    close(after["attachmentAngles"][2].as_f64().unwrap(), 0.0, 1.0);
    let overrides = engine.take_bone_overrides();
    assert_eq!(overrides.len(), 1);
    let (key, writes) = &overrides[0];
    assert_eq!(*key, 0);
    assert_eq!(writes.len(), 3);
    assert_eq!((writes[0].0, writes[0].1), (true, 1));
    assert_eq!((writes[1].0, writes[1].1), (true, 0));
    assert_eq!((writes[2].0, writes[2].1), (false, 1));
    let child_local = writes[0].2;
    close(f64::from(child_local[12]), 1.0, 1e-5);
    close(f64::from(child_local[13]), 2.0, 1e-5);
    close(f64::from(child_local[14]), 3.0, 1e-5);
    let root_local = writes[1].2;
    close(f64::from(root_local[12]), 4.0, 1e-5);
    close(f64::from(root_local[13]), 5.0, 1e-5);
    close(f64::from(root_local[14]), 6.0, 1e-5);
    let child_model = writes[2].2;
    close(f64::from(child_model[12]), 10.0, 1e-5);
    close(f64::from(child_model[13]), 10.0, 1e-5);
    close(f64::from(child_model[14]), 40.0, 1e-5);
    assert!(engine.take_bone_overrides().is_empty());
}

#[test]
fn parent_attachment_snap_and_invalid_configuration_follow_reference() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let mut parent = test_layer(0, "Parent");
    parent.origin = [100.0, 50.0, 0.0];
    parent.angles = [0.0, 0.0, 30.0];
    parent.bone_count = 1;
    parent.bones = vec![ScriptBoneInfo {
        name: "root".into(),
        parent: -1,
        local: translate_matrix(10.0, 0.0, 0.0),
    }];
    parent.attachments = vec![ScriptAttachmentInfo {
        name: "head".into(),
        bone: 0,
        local: translate_matrix(5.0, 0.0, 0.0),
    }];
    engine.register_layer_snapshot(&parent);
    let mut child = test_layer(1, "Child");
    child.origin = [10.0, 0.0, 0.0];
    child.scale = [2.0, 3.0, 4.0];
    engine.register_layer_snapshot(&child);
    let ctrl = test_layer(2, "Controller");
    engine.register_layer_snapshot(&ctrl);
    let script = r#"
'use strict';
export function update() {
    const parent = thisScene.getLayer("Parent");
    const child = thisScene.getLayer("Child");
    const out = {};
    child.setParent("Parent");
    let m = child.getTransformMatrix();
    out.firstParent = child.getParent().name;
    out.firstAttachment = child.getAttachmentMatrix !== undefined;
    out.firstWorld = [m.m[12], m.m[13]];
    child.setParent("Parent", "head", true);
    m = child.getTransformMatrix();
    out.attached = child.getParent().name;
    out.attachedWorld = [m.m[12], m.m[13]];
    out.snappedOrigin = [child.origin.x, child.origin.y, child.origin.z];
    out.snappedAngles = [child.angles.x, child.angles.y, child.angles.z];
    out.snappedScale = [child.scale.x, child.scale.y, child.scale.z];
    out.headIndex = parent.getAttachmentIndex("head");
    child.origin = new Vec3(1, 2, 0);
    child.setParent("Parent", "head", true);
    out.earlyOrigin = [child.origin.x, child.origin.y, child.origin.z];
    child.setParent("Parent", "nope");
    out.invalidAttachment = child.getParent().name;
    child.setParent("Parent", "head");
    m = child.getTransformMatrix();
    const before = [m.m[12], m.m[13]];
    child.setParent("Parent", "nope", true);
    m = child.getTransformMatrix();
    out.keptWorld = [before[0], before[1], m.m[12], m.m[13]];
    out.keptParent = child.getParent().name;
    child.setParent("Parent");
    let cycle = "";
    try { parent.setParent("Child"); } catch (e) { cycle = String(e.message || e); }
    out.cycleError = cycle;
    out.parentRoot = parent.getParent() === null;
    let self = "";
    try { child.setParent("Child"); } catch (e) { self = String(e.message || e); }
    out.selfError = self;
    out.selfDetached = child.getParent() === null;
    child.setParent("Parent");
    child.setParent(999);
    out.invalidNumberDetached = child.getParent() === null;
    child.setParent("Parent");
    child.setParent();
    out.omittedDetached = child.getParent() === null;
    child.setParent("Parent");
    child.setParent(0);
    out.numericParent = child.getParent().name;
    child.removeFromParent();
    out.removed = child.getParent() === null;
    return JSON.stringify(out);
}
"#;
    let handle = compile_update(&mut engine, "Controller.text", script, &ctrl);
    let out = json_output(&engine.update_string(handle, ""));
    assert_eq!(out["firstParent"], "Parent");
    close(
        out["firstWorld"][0].as_f64().unwrap(),
        100.0 + 10.0 * 0.8660254,
        1e-3,
    );
    close(
        out["firstWorld"][1].as_f64().unwrap(),
        50.0 + 10.0 * 0.5,
        1e-3,
    );
    assert_eq!(out["attached"], "Parent");
    close(
        out["attachedWorld"][0].as_f64().unwrap(),
        100.0 + 15.0 * 0.8660254,
        1e-3,
    );
    close(
        out["attachedWorld"][1].as_f64().unwrap(),
        50.0 + 15.0 * 0.5,
        1e-3,
    );
    array_close(&out["snappedOrigin"], &[0.0, 0.0, 0.0]);
    array_close(&out["snappedAngles"], &[0.0, 0.0, 0.0]);
    array_close(&out["snappedScale"], &[2.0, 3.0, 4.0]);
    assert_eq!(out["headIndex"], 0);
    array_close(&out["earlyOrigin"], &[1.0, 2.0, 0.0]);
    assert_eq!(out["invalidAttachment"], "Parent");
    close(
        out["keptWorld"][0].as_f64().unwrap(),
        out["keptWorld"][2].as_f64().unwrap(),
        1e-3,
    );
    close(
        out["keptWorld"][1].as_f64().unwrap(),
        out["keptWorld"][3].as_f64().unwrap(),
        1e-3,
    );
    assert_eq!(out["keptParent"], "Parent");
    assert_eq!(out["cycleError"], "Invalid parent configuration.");
    assert_eq!(out["parentRoot"], true);
    assert_eq!(out["selfError"], "Invalid parent configuration.");
    assert_eq!(out["selfDetached"], true);
    assert_eq!(out["invalidNumberDetached"], true);
    assert_eq!(out["omittedDetached"], true);
    assert_eq!(out["numericParent"], "Parent");
    assert_eq!(out["removed"], true);
}

#[test]
fn look_at_rotate_object_space_and_smooth_turn_behave_as_documented() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let actor = test_layer(0, "Actor");
    engine.register_layer_snapshot(&actor);
    let target = test_layer(1, "Target");
    engine.register_layer_snapshot(&target);
    let mut cam = test_layer(2, "Cam");
    cam.is_camera = true;
    engine.register_layer_snapshot(&cam);
    let ctrl = test_layer(3, "Controller");
    engine.register_layer_snapshot(&ctrl);
    let script = r#"
'use strict';
export function update() {
    const actor = thisScene.getLayer("Actor");
    const cam = thisScene.getLayer("Cam");
    const out = {};
    actor.lookAt(new Vec3(10, 0, 0));
    let f = actor.getTransformMatrix().forward();
    out.lookForward = [f.x, f.y, f.z];
    actor.angles = new Vec3(0, 0, 10);
    actor.origin = new Vec3(4, 5, 6);
    actor.scale = new Vec3(2, 3, 4);
    actor.rotateObjectSpace(new Vec3(0, 0, Math.PI / 2));
    out.rotAngles = [actor.angles.x, actor.angles.y, actor.angles.z];
    out.rotPreserved = [actor.origin.x, actor.origin.y, actor.origin.z, actor.scale.x, actor.scale.y, actor.scale.z];
    actor.origin = new Vec3(0, 0, 0);
    actor.scale = new Vec3(1, 1, 1);
    actor.angles = new Vec3(0, 0, 0);
    actor.lookAtYaw(new Vec3(10, 5, 0));
    f = actor.getTransformMatrix().forward();
    out.yawForward = [f.x, f.y, f.z];
    actor.angles = new Vec3(0, 0, 0);
    actor.lookAt(new Vec3(0, 0, 10));
    cam.lookAt(new Vec3(0, 0, 10));
    f = cam.getTransformMatrix().forward();
    out.camForward = [f.x, f.y, f.z];
    actor.angles = new Vec3(0, 0, 0);
    engine.frametime = 0.5;
    actor.lookAtSmooth(new Vec3(0, 0, -10), 90);
    f = actor.getTransformMatrix().forward();
    out.smoothPartial = [f.x, f.y, f.z];
    engine.frametime = 10;
    actor.lookAtSmooth(new Vec3(0, 0, -10), 90);
    f = actor.getTransformMatrix().forward();
    out.smoothDone = [f.x, f.y, f.z];
    actor.angles = new Vec3(0, 0, 0);
    engine.frametime = 0.5;
    actor.lookAtYawSmooth(new Vec3(0, 0, -10), 90);
    f = actor.getTransformMatrix().forward();
    out.yawSmooth = [f.x, f.y, f.z];
    return JSON.stringify(out);
}
"#;
    let handle = compile_update(&mut engine, "Controller.text", script, &ctrl);
    let out = json_output(&engine.update_string(handle, ""));
    close(out["lookForward"][0].as_f64().unwrap(), 1.0, 1e-4);
    close(out["lookForward"][1].as_f64().unwrap(), 0.0, 1e-4);
    close(out["lookForward"][2].as_f64().unwrap(), 0.0, 1e-4);
    close(out["rotAngles"][2].as_f64().unwrap(), 100.0, 1e-4);
    array_close(&out["rotPreserved"], &[4.0, 5.0, 6.0, 2.0, 3.0, 4.0]);
    close(out["yawForward"][0].as_f64().unwrap(), 1.0, 1e-4);
    close(out["yawForward"][1].as_f64().unwrap(), 0.0, 1e-4);
    close(out["camForward"][2].as_f64().unwrap(), -1.0, 1e-4);
    let partial = out["smoothPartial"][2].as_f64().unwrap();
    assert!(partial > 0.1 && partial < 0.99, "partial {partial}");
    close(out["smoothDone"][2].as_f64().unwrap(), -1.0, 1e-4);
    let yaw = out["yawSmooth"][2].as_f64().unwrap();
    assert!(yaw > 0.1 && yaw < 0.99, "yaw {yaw}");
}

#[test]
fn transform_attachment_to_texture_projects_points_and_handles_degenerate_inputs() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let mut receiver = test_layer(0, "Receiver");
    receiver.origin = [100.0, 50.0, 0.0];
    receiver.size = Some([200.0, 100.0]);
    engine.register_layer_snapshot(&receiver);
    let mut zero = test_layer(1, "Zero");
    zero.size = Some([0.0, 0.0]);
    engine.register_layer_snapshot(&zero);
    let mut singular = test_layer(2, "Singular");
    singular.scale = [0.0, 0.0, 1.0];
    singular.size = Some([200.0, 100.0]);
    engine.register_layer_snapshot(&singular);
    let mut target = test_layer(3, "Target");
    target.origin = [120.0, 70.0, 0.0];
    engine.register_layer_snapshot(&target);
    let mut attached = test_layer(4, "Attached");
    attached.origin = [100.0, 50.0, 10.0];
    engine.register_layer_snapshot(&attached);
    let ctrl = test_layer(5, "Controller");
    engine.register_layer_snapshot(&ctrl);
    let script = r#"
'use strict';
export function update() {
    const receiver = thisScene.getLayer("Receiver");
    const out = {};
    out.missingLayer = receiver.transformAttachmentToTexture("Nope") === null;
    out.zeroSize = thisScene.getLayer("Zero").transformAttachmentToTexture("Target") === null;
    const target = receiver.transformAttachmentToTexture("Target");
    out.target = target === null ? null : target.m;
    const singular = thisScene.getLayer("Singular").transformAttachmentToTexture("Target");
    out.singular = singular === null ? null : singular.m;
    return JSON.stringify(out);
}
"#;
    let handle = compile_update(&mut engine, "Controller.text", script, &ctrl);
    let out = json_output(&engine.update_string(handle, ""));
    assert_eq!(out["missingLayer"], true);
    assert_eq!(out["zeroSize"], true);
    let target = out["target"].as_array().expect("target matrix");
    close(target[0].as_f64().unwrap(), 1.0, 1e-4);
    close(target[1].as_f64().unwrap(), 0.0, 1e-4);
    close(target[2].as_f64().unwrap(), 0.0, 1e-4);
    close(target[3].as_f64().unwrap(), 0.0, 1e-4);
    close(target[4].as_f64().unwrap(), -1.0, 1e-4);
    close(target[6].as_f64().unwrap(), 0.5975, 1e-4);
    close(target[7].as_f64().unwrap(), 0.305, 1e-4);
    let singular = out["singular"].as_array().expect("singular matrix");
    for index in [0, 1, 2, 3, 4, 5] {
        close(singular[index].as_f64().unwrap(), 0.0, 1e-5);
    }
    close(singular[6].as_f64().unwrap(), 0.4975, 1e-5);
    close(singular[7].as_f64().unwrap(), 0.505, 1e-5);
    close(singular[8].as_f64().unwrap(), 1.0, 1e-5);
    engine.set_initial_camera_transforms([0.0, 0.0, 100.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    engine.set_camera_perspective(true);
    let perspective_script = r#"
'use strict';
export function update() {
    const receiver = thisScene.getLayer("Receiver");
    receiver.origin = new Vec3(100, 50, 50);
    const target = receiver.transformAttachmentToTexture("Target");
    return JSON.stringify(target === null ? null : target.m);
}
"#;
    let perspective_handle =
        compile_update(&mut engine, "Controller.text", perspective_script, &ctrl);
    let perspective = json_output(&engine.update_string(perspective_handle, ""));
    let perspective = perspective.as_array().expect("perspective matrix");
    close(perspective[6].as_f64().unwrap(), 0.2975, 1e-3);
    close(perspective[7].as_f64().unwrap(), 0.655, 1e-3);
}

#[test]
fn vector_matrix_helpers_transform_points_directions_and_euler_round_trip() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = test_layer(0, "Probe");
    engine.register_layer_snapshot(&info);
    let script = r#"
'use strict';
export function update() {
    const out = {};
    const m = Mat4.fromEuler(new Vec3(10, 20, 30));
    const e = m.extractEuler();
    out.euler = [e.x, e.y, e.z];
    const t = new Mat4().translation(new Vec3(7, 8, 9));
    out.translation = [t.m[12], t.m[13], t.m[14]];
    const p = t.transformPoint(new Vec3(1, 2, 3));
    out.point = [p.x, p.y, p.z];
    const d = t.transformDirection(new Vec3(1, 2, 3));
    out.direction = [d.x, d.y, d.z];
    const rotated = Mat4.fromRotation(90, new Vec3(0, 0, 1)).transformDirection(new Vec3(1, 0, 0));
    out.rotated = [rotated.x, rotated.y, rotated.z];
    const m3 = Mat3.fromMat4(m);
    out.mat3 = m3.m;
    const m3t = Mat3.fromTranslation(new Vec2(3, 4));
    const p2 = m3t.transformPoint(new Vec2(1, 2));
    out.point2 = [p2.x, p2.y];
    const v4 = t.multiply(new Vec4(1, 0, 0, 1));
    out.vec4 = [v4.x, v4.y, v4.z, v4.w];
    return JSON.stringify(out);
}
"#;
    let handle = compile_update(&mut engine, "Probe.text", script, &info);
    let out = json_output(&engine.update_string(handle, ""));
    close(out["euler"][0].as_f64().unwrap(), 10.0, 1e-4);
    close(out["euler"][1].as_f64().unwrap(), 20.0, 1e-4);
    close(out["euler"][2].as_f64().unwrap(), 30.0, 1e-4);
    array_close(&out["translation"], &[7.0, 8.0, 9.0]);
    array_close(&out["point"], &[8.0, 10.0, 12.0]);
    array_close(&out["direction"], &[1.0, 2.0, 3.0]);
    close(out["rotated"][0].as_f64().unwrap(), 0.0, 1e-5);
    close(out["rotated"][1].as_f64().unwrap(), 1.0, 1e-5);
    array_close(&out["point2"], &[4.0, 6.0]);
    array_close(&out["vec4"], &[8.0, 8.0, 9.0, 1.0]);
    assert_eq!(out["mat3"].as_array().unwrap().len(), 9);
}

#[test]
fn no_puppet_blend_shape_and_physics_calls_are_safe() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = test_layer(0, "Plain");
    engine.register_layer_snapshot(&info);
    let script = r#"
'use strict';
export function update() {
    thisLayer.setBlendShapeWeight(0, 0.5);
    thisLayer.applyBonePhysicsImpulse(0, new Vec3(1, 0, 0), new Vec3(0, 1, 0));
    thisLayer.resetBonePhysicsSimulation(0);
    return JSON.stringify({
        bones: thisLayer.getBoneCount(),
        bone: thisLayer.getBoneTransform(0) === null,
        origin: thisLayer.getLocalBoneOrigin(0) === null,
        angles: thisLayer.getLocalBoneAngles(0) === null,
        blendIndex: thisLayer.getBlendShapeIndex("smile"),
        blendWeight: thisLayer.getBlendShapeWeight(0),
        attachmentIndex: thisLayer.getAttachmentIndex("head"),
        parent: thisLayer.getBoneParentIndex(0),
    });
}
"#;
    let handle = compile_update(&mut engine, "Plain.text", script, &info);
    let out = json_output(&engine.update_string(handle, ""));
    assert_eq!(out["bones"], 0);
    assert_eq!(out["bone"], true);
    assert_eq!(out["origin"], true);
    assert_eq!(out["angles"], true);
    assert_eq!(out["blendIndex"], -1);
    assert_eq!(out["blendWeight"], 0.0);
    assert_eq!(out["attachmentIndex"], -1);
    assert_eq!(out["parent"], -1);
}

#[test]
fn world_time_scene_scripts_turn_empty_difference_text_into_nan_clock() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let mut difference = test_layer(0, "Time Difference 2");
    difference.text = "+12".into();
    engine.register_layer_snapshot(&difference);
    let clock = test_layer(1, "World Time 2 Time");
    engine.register_layer_snapshot(&clock);
    let date = test_layer(2, "World Time 2 Date");
    engine.register_layer_snapshot(&date);
    let time_script = r#"
'use strict';
let militarytime = false;
export function applyUserProperties(property) {
    if (property._24hourtime == true) militarytime = true;
    if (property._24hourtime == false) militarytime = false;
}
export function update(value) {
    let difference = parseFloat(thisScene.getLayer("Time Difference 2").text);
    let time = new Date(Date.now() + (difference * 3600000));
    var hours = time.getHours();
    var minutes = time.getMinutes();
    var seconds = time.getSeconds();
    if (militarytime === false) {
        hours %= 12;
        if (hours == 0) hours = 12;
    }
    hours = ("00" + hours).slice(-2);
    minutes = ("00" + minutes).slice(-2);
    seconds = ("00" + seconds).slice(-2);
    value = hours + ":" + minutes + ":" + seconds;
    return value;
}
"#;
    let date_script = r#"
'use strict';
export function update(value) {
    let difference = parseInt(thisScene.getLayer("Time Difference 2").text);
    let day = new Date(Date.now() + difference * 3600000).getDate();
    if (day < 10) {
        day = '0' + day.toString();
        value = day;
    } else {
        value = day;
    }
    return value;
}
"#;
    let time_handle = compile_update(&mut engine, "World Time 2 Time.text", time_script, &clock);
    let date_handle = compile_update(&mut engine, "World Time 2 Date.text", date_script, &date);
    let time = engine.update_string(time_handle, "00:00:00");
    assert_eq!(time.len(), 8);
    assert_eq!(time.chars().filter(|c| *c == ':').count(), 2);
    assert!(!time.contains("aN"));
    let day = engine.update_string(date_handle, "01");
    assert!(day.parse::<u32>().is_ok(), "day {day}");
    engine.sync_layer_field(0, "text", &JsonValue::String(String::new()));
    assert_eq!(engine.update_string(time_handle, time.as_str()), "aN:aN:aN");
    assert_eq!(engine.update_string(date_handle, "01"), "NaN");
    engine.sync_layer_field(0, "text", &JsonValue::String("-7".into()));
    assert!(engine.update_string(time_handle, "aN:aN:aN").contains(':'));
    assert_ne!(engine.update_string(date_handle, "NaN"), "NaN");
}

#[test]
fn intl_and_locale_date_methods_honor_locale_and_time_zone_options() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let info = test_layer(0, "Probe");
    engine.register_layer_snapshot(&info);
    let script = r#"
'use strict';
export function update() {
    const ms = Date.UTC(2027, 0, 15, 17, 30, 0);
    const out = {};
    out.intl = typeof Intl;
    out.localeString = new Date(ms).toLocaleString('en-US', { timeZone: 'America/New_York' });
    out.localeTime = new Date(ms).toLocaleTimeString('en-US', { timeZone: 'America/New_York' });
    out.localeDateTokyo = new Date(ms).toLocaleDateString('en-US', { timeZone: 'Asia/Tokyo' });
    out.intlTokyo = new Intl.DateTimeFormat('en-US', {
        timeZone: 'Asia/Tokyo', hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false,
    }).format(new Date(ms));
    out.intlNewYork = new Intl.DateTimeFormat('en-US', {
        timeZone: 'America/New_York', hour: 'numeric', minute: '2-digit', hour12: true, timeZoneName: 'short',
    }).format(new Date(ms));
    out.fixed = new Intl.DateTimeFormat('en-US', {
        timeZone: '+05:30', hour: '2-digit', minute: '2-digit', hour12: false,
    }).format(new Date(ms));
    const parts = new Intl.DateTimeFormat('en-US', {
        timeZone: 'UTC', hour: '2-digit', minute: '2-digit', hour12: false,
    }).formatToParts(new Date(ms));
    out.partTypes = parts.map((p) => p.type);
    out.resolvedZone = new Intl.DateTimeFormat('en-US', { timeZone: 'Asia/Tokyo' }).resolvedOptions().timeZone;
    try {
        new Intl.DateTimeFormat('en-US', { timeZone: 'Mars/Olympus' });
        out.invalidZone = 'none';
    } catch (e) {
        out.invalidZone = e.name;
    }
    out.parsed = new Date('2027-05-09T00:00:00Z').getTime();
    return JSON.stringify(out);
}
"#;
    let handle = compile_update(&mut engine, "Probe.text", script, &info);
    let out = json_output(&engine.update_string(handle, ""));
    assert_eq!(out["intl"], "object");
    assert_eq!(out["localeString"], "1/15/2027, 12:30:00 PM");
    assert_eq!(out["localeTime"], "12:30:00 PM");
    assert_eq!(out["localeDateTokyo"], "1/16/2027");
    assert_eq!(out["intlTokyo"], "02:30:00");
    assert_eq!(out["intlNewYork"], "12:30 PM EST");
    assert_eq!(out["fixed"], "23:00");
    assert_eq!(
        out["partTypes"],
        serde_json::json!(["hour", "literal", "minute"])
    );
    assert_eq!(out["resolvedZone"], "Asia/Tokyo");
    assert_eq!(out["invalidZone"], "RangeError");
    assert_eq!(out["parsed"], 1809820800000i64);
}

#[test]
fn random_mixed_bone_writes_match_naive_recompute() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let parents: [i32; 6] = [-1, 0, 0, 1, 1, 4];
    let mut layer = test_layer(0, "Rig");
    layer.bone_count = parents.len();
    let mut locals = Vec::new();
    for (index, &parent) in parents.iter().enumerate() {
        let local = translate_matrix(0.0, (index + 1) as f32 * 3.0, 0.0);
        layer.bones.push(ScriptBoneInfo {
            name: format!("b{index}"),
            parent,
            local,
        });
        locals.push(local);
    }
    layer.attachments = vec![ScriptAttachmentInfo {
        name: "tip".into(),
        bone: 4,
        local: translate_matrix(0.0, 0.0, 3.0),
    }];
    engine.register_layer_snapshot(&layer);
    let mut worlds = vec![[0.0f32; 16]; parents.len()];
    for index in 0..parents.len() {
        let parent = parents[index];
        let local = locals[index];
        if parent >= 0 {
            let parent_world = worlds[parent as usize];
            for col in 0..4 {
                for row in 0..4 {
                    let mut sum = 0.0f32;
                    for k in 0..4 {
                        sum += parent_world[k * 4 + row] * local[col * 4 + k];
                    }
                    worlds[index][col * 4 + row] = sum;
                }
            }
        } else {
            worlds[index] = local;
        }
    }
    engine.sync_layer_bones(&[(0, locals, worlds)]);
    let script = r#"
'use strict';
export function update() {
    const layer = thisLayer;
    const n = layer.getBoneCount();
    const parents = [];
    for (let i = 0; i < n; i++) parents.push(layer.getBoneParentIndex(i));
    const names = [];
    for (let i = 0; i < n; i++) names.push(i);
    const local = [];
    const world = [];
    for (let i = 0; i < n; i++) {
        local.push(Array.from(layer.getLocalBoneTransform(i).m));
        world.push(Array.from(layer.getBoneTransform(i).m));
    }
    const attLocal = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 3, 1];
    const mul = (a, b) => {
        const out = new Array(16).fill(0);
        for (let col = 0; col < 4; col++) {
            for (let k = 0; k < 4; k++) {
                const weight = b[col * 4 + k];
                for (let row = 0; row < 4; row++) out[col * 4 + row] += a[k * 4 + row] * weight;
            }
        }
        return out;
    };
    const recompute = (root) => {
        const affected = new Array(n).fill(false);
        affected[root] = true;
        let changed = true;
        while (changed) {
            changed = false;
            for (let i = 0; i < n; i++) {
                if (affected[i]) continue;
                const p = parents[i];
                if (p >= 0 && p < n && affected[p]) {
                    affected[i] = true;
                    changed = true;
                }
            }
        }
        for (let pass = 0; pass < n; pass++) {
            for (let i = 0; i < n; i++) {
                if (!affected[i]) continue;
                const p = parents[i];
                world[i] = p >= 0 && p < n ? mul(world[p], local[i]) : local[i].slice();
            }
        }
    };
    const writes = [];
    const record = (bone, isLocal, matrix) => {
        if (isLocal) {
            local[bone] = matrix.slice();
            recompute(bone);
        } else {
            world[bone] = matrix.slice();
        }
        for (let i = writes.length - 1; i >= 0; i--) {
            if (writes[i].bone === bone && writes[i].local === isLocal) writes.splice(i, 1);
        }
        writes.push({ bone: bone, local: isLocal, matrix: matrix.slice() });
    };
    let state = 123456789;
    const rand = () => {
        state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
        return state / 4294967296;
    };
    const randomBone = () => Math.floor(rand() * n) % n;
    const makeMatrix = () => {
        const tx = (rand() - 0.5) * 40;
        const ty = (rand() - 0.5) * 40;
        const tz = (rand() - 0.5) * 40;
        const angle = (rand() - 0.5) * 1.8;
        const scale = 0.7 + rand() * 0.6;
        const c = Math.cos(angle), s = Math.sin(angle);
        return [c * scale, s * scale, 0, 0, -s * scale, c * scale, 0, 0, 0, 0, scale, 0, tx, ty, tz, 1];
    };
    let mismatches = 0;
    let maxErr = 0;
    let checks = 0;
    const compare = (label, actual, expected) => {
        for (let i = 0; i < expected.length; i++) {
            const err = Math.abs(actual[i] - expected[i]);
            if (!(err <= 1e-7)) {
                mismatches++;
                if (!(err <= maxErr)) maxErr = err;
                if (mismatches <= 3) label;
            }
        }
        checks++;
    };
    for (let step = 0; step < 240; step++) {
        const bone = randomBone();
        const kind = Math.floor(rand() * 4) % 4;
        if (kind === 0) {
            const matrix = makeMatrix();
            layer.setLocalBoneTransform(bone, new Mat4(matrix));
            record(bone, true, matrix);
        } else if (kind === 1) {
            const matrix = makeMatrix();
            layer.setBoneTransform(bone, new Mat4(matrix));
            record(bone, false, matrix);
        } else if (kind === 2) {
            const v = new Vec3((rand() - 0.5) * 40, (rand() - 0.5) * 40, (rand() - 0.5) * 40);
            layer.setLocalBoneOrigin(names[bone], v);
            const matrix = local[bone].slice();
            matrix[12] = v.x;
            matrix[13] = v.y;
            matrix[14] = v.z;
            record(bone, true, matrix);
        } else {
            const v = new Vec3((rand() - 0.5) * 2.4, (rand() - 0.5) * 2.4, (rand() - 0.5) * 2.4);
            layer.setLocalBoneAngles(bone, v);
            const m = local[bone].slice();
            const cx = Math.cos(v.x), sx = Math.sin(v.x);
            const cy = Math.cos(v.y), sy = Math.sin(v.y);
            const cz = Math.cos(v.z), sz = Math.sin(v.z);
            m[0] = cy * cz; m[1] = cy * sz; m[2] = -sy; m[3] = 0;
            m[4] = sy * cz * sx - cx * sz; m[5] = sy * sz * sx + cx * cz; m[6] = sx * cy; m[7] = 0;
            m[8] = cx * cz * sy + sx * sz; m[9] = cx * sz * sy - sx * cz; m[10] = cx * cy; m[11] = 0;
            record(bone, true, m);
        }
        const readBone = randomBone();
        compare('world', Array.from(layer.getBoneTransform(readBone).m), world[readBone]);
        if (rand() < 0.5) {
            compare('local', Array.from(layer.getLocalBoneTransform(readBone).m), local[readBone]);
        }
        if (rand() < 0.25) {
            const att = layer.getAttachmentMatrix('tip').m;
            compare('attachment', Array.from(att), mul(world[4], attLocal));
        }
    }
    for (let i = 0; i < n; i++) {
        compare('finalWorld', Array.from(layer.getBoneTransform(i).m), world[i]);
        compare('finalLocal', Array.from(layer.getLocalBoneTransform(i).m), local[i]);
    }
    return JSON.stringify({ mismatches: mismatches, maxErr: maxErr, checks: checks, writes: writes });
}
"#;
    let handle = compile_update(&mut engine, "Rig.text", script, &layer);
    let out = json_output(&engine.update_string(handle, ""));
    assert_eq!(out["mismatches"], 0, "max err {}", out["maxErr"]);
    assert!(out["checks"].as_i64().unwrap() > 240);
    let expected = out["writes"].as_array().expect("writes");
    let overrides = engine.take_bone_overrides();
    assert_eq!(overrides.len(), 1);
    let (key, actual) = &overrides[0];
    assert_eq!(*key, 0);
    assert_eq!(actual.len(), expected.len());
    for (write, want) in actual.iter().zip(expected) {
        let bone = want["bone"].as_u64().unwrap() as usize;
        let local = want["local"].as_bool().unwrap();
        assert_eq!((write.1, write.0), (bone, local));
        for (index, value) in write.2.iter().enumerate() {
            let expected_value = want["matrix"][index].as_f64().unwrap() as f32;
            close(f64::from(*value), f64::from(expected_value), 1e-4);
        }
    }
    assert!(engine.take_bone_overrides().is_empty());
}

#[test]
fn returned_origin_moves_the_cached_world_matrix() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let layer = test_layer(0, "Moved");
    let (origin, _) = engine
        .compile_property(
            "Moved.origin",
            "'use strict'; export function update(value) { return new Vec3(value.x + 5, 0, 0); }",
            None,
            &props,
            &ScriptValue::Vec3([0.0; 3]),
            &layer,
        )
        .expect("compile origin script");
    let read = compile_update(
        &mut engine,
        "Moved.text",
        "'use strict'; export function update() { return String(thisLayer.getAttachmentMatrix('').m[12]); }",
        &layer,
    );
    assert_eq!(engine.update_string(read, ""), "0");
    let moved = engine.update_vec3(origin, [0.0; 3]);
    assert_eq!(engine.update_string(read, ""), "5");
    engine.update_vec3(origin, moved);
    assert_eq!(engine.update_string(read, ""), "10");
}

#[test]
fn a_value_set_every_frame_is_reported_every_frame() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let layer = test_layer(0, "Steady");
    let handle = compile_update(
        &mut engine,
        "Steady.text",
        "'use strict'; export function update(value) { thisLayer.alpha = 0.5; return value; }",
        &layer,
    );
    for _ in 0..3 {
        engine.update_string(handle, "");
        let changes = engine.take_layer_mutations();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].alpha, Some(0.5));
    }
}

#[test]
fn a_layer_stays_synced_after_a_frame_without_bone_reads() {
    let props = BTreeMap::new();
    let mut engine = SceneScriptEngine::new((1920, 1080), &props).expect("engine init");
    let mut layer = test_layer(0, "Rig");
    layer.bone_count = 1;
    let handle = compile_update(
        &mut engine,
        "Rig.text",
        "'use strict'; let n = 0; export function update() { return n++ % 2 ? '' : String(thisLayer.getBoneCount()); }",
        &layer,
    );
    for _ in 0..4 {
        engine.update_string(handle, "");
        engine.take_bone_overrides();
        assert!(engine.reads_bones_of(0));
        assert!(!engine.reads_bones_of(1));
    }
}
