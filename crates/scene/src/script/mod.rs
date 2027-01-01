mod host;
mod preamble;
#[cfg(test)]
mod tests;
mod values;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rquickjs::function::IntoArgs;
use rquickjs::{Context, Ctx, FromJs, Function, Object, Runtime, Value as JsValue};
use serde_json::Value as JsonValue;

use crate::audio::{AudioSpectrumSnapshot, MediaMetadataSnapshot};
use crate::script::host::{MeshQueue, install_mesh_functions, install_time_zone_functions};
use crate::script::preamble::{PREAMBLE_JS, wrap_scenescript_factory};
use crate::script::values::{
    CameraTransformPayload, Json, Numbers, bone_write, format_js_error, js_to_script_value,
    layer_info_to_json, read_layer_change, resolve_script_properties_map, script_value_to_js,
};
pub use crate::script::values::{
    LayerChange, MeshEdit, MeshOp, ParticleCommand, SceneScriptOps, ScriptAttachmentInfo,
    ScriptBoneInfo, ScriptBoneWrite, ScriptLayerBoneOverrides, ScriptLayerBones, ScriptLayerInfo,
    ScriptLayerOp, ScriptValue,
};

const SCRIPT_MEMORY_LIMIT_BYTES: usize = 512 * 1024 * 1024;
const SCRIPT_STACK_LIMIT_BYTES: usize = 512 * 1024;
const SCRIPT_START_TIMEOUT: Duration = Duration::from_secs(10);
const SCRIPT_CALL_TIMEOUT: Duration = Duration::from_millis(500);
const SCRIPT_MAX_UPDATE_ERRORS: u32 = 16;
const SCRIPT_MAX_INTERRUPTS: u32 = 3;

#[derive(Debug)]
pub enum ScriptError {
    RuntimeInit(String),
    Compile { label: String, message: String },
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RuntimeInit(msg) => return write!(f, "SceneScript runtime init failed: {msg}"),
            Self::Compile { label, message } => {
                return write!(f, "SceneScript compile failed for `{label}`: {message}");
            }
        }
    }
}

impl std::error::Error for ScriptError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScriptHandle(usize);

struct CompiledScriptMeta {
    label: String,
    faulted: bool,
    started: bool,
    consecutive_errors: u32,
    interrupts: u32,
    error_logged: bool,
    raw_script_properties: Option<JsonValue>,
    resolved_script_properties: BTreeMap<String, JsonValue>,
}

pub struct SceneScriptEngine {
    context: Context,
    epoch: Instant,
    deadline_ns: Arc<AtomicU64>,
    aborted: Arc<AtomicBool>,
    scripts: Vec<CompiledScriptMeta>,
    uses_audio: bool,
    uses_media: bool,
    uses_bones: bool,
    bone_users: Option<HashSet<u32>>,
    has_cursor_handlers: bool,
    destroyed: bool,
    sent_silent_audio: bool,
    last_media: Option<MediaMetadataSnapshot>,
    meshes: MeshQueue,
    user_properties: BTreeMap<String, JsonValue>,
    property_kinds: BTreeMap<String, String>,
}

impl SceneScriptEngine {
    #[cfg(test)]
    pub fn new(
        canvas_size: (u32, u32),
        user_props: &BTreeMap<String, JsonValue>,
    ) -> Result<Self, ScriptError> {
        return Self::new_with_property_kinds(canvas_size, user_props, &BTreeMap::new());
    }

    pub fn new_with_property_kinds(
        canvas_size: (u32, u32),
        user_props: &BTreeMap<String, JsonValue>,
        property_kinds: &BTreeMap<String, String>,
    ) -> Result<Self, ScriptError> {
        let runtime =
            Runtime::new().map_err(|e| ScriptError::RuntimeInit(format!("Runtime::new: {e}")))?;
        runtime.set_memory_limit(SCRIPT_MEMORY_LIMIT_BYTES);
        runtime.set_max_stack_size(SCRIPT_STACK_LIMIT_BYTES);
        runtime.set_gc_threshold(256 * 1024);

        let epoch = Instant::now();
        let deadline_ns = Arc::new(AtomicU64::new(0));
        let aborted = Arc::new(AtomicBool::new(false));
        let deadline_for_cb = Arc::clone(&deadline_ns);
        let aborted_for_cb = Arc::clone(&aborted);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let limit = deadline_for_cb.load(Ordering::Relaxed);
            if limit == 0 {
                return false;
            }
            let elapsed = epoch.elapsed().as_nanos() as u64;
            if elapsed >= limit {
                aborted_for_cb.store(true, Ordering::Relaxed);
                return true;
            }
            return false;
        })));

        let context = Context::full(&runtime)
            .map_err(|e| ScriptError::RuntimeInit(format!("Context::full: {e}")))?;

        let engine = Self {
            context,
            epoch,
            deadline_ns,
            aborted,
            scripts: Vec::new(),
            uses_audio: false,
            uses_media: false,
            uses_bones: false,
            bone_users: None,
            has_cursor_handlers: false,
            destroyed: false,
            sent_silent_audio: true,
            last_media: None,
            meshes: MeshQueue::default(),
            user_properties: user_props.clone(),
            property_kinds: property_kinds.clone(),
        };
        engine.with_timeout(SCRIPT_START_TIMEOUT, |ctx| {
            install_mesh_functions(ctx, Rc::clone(&engine.meshes))
                .and_then(|()| install_time_zone_functions(ctx))
                .and_then(|()| ctx.eval::<(), _>(PREAMBLE_JS))
                .map_err(|e| ScriptError::RuntimeInit(format_js_error(ctx, e)))
        })?;
        let (width, height) = (canvas_size.0 as f32, canvas_size.1 as f32);
        engine.set_screen_size((width, height), (width, height))?;
        engine.set_user_properties(user_props)?;
        return Ok(engine);
    }

    pub const fn uses_audio(&self) -> bool {
        return self.uses_audio;
    }

    pub const fn uses_media(&self) -> bool {
        return self.uses_media;
    }

    pub const fn uses_bones(&self) -> bool {
        return self.uses_bones;
    }

    pub const fn has_cursor_handlers(&self) -> bool {
        return self.has_cursor_handlers;
    }

    pub fn register_layer_snapshot(&mut self, info: &ScriptLayerInfo) {
        self.call_global("__weRegisterLayer", (Json(layer_info_to_json(info)),));
    }

    pub fn dispatch_cursor_down(&mut self, [x, y, z]: [f32; 3]) {
        if !self.destroyed {
            self.call_global("__weDispatchCursorDown", (x, y, z));
        }
    }

    pub fn dispatch_cursor_up(&mut self, [x, y, z]: [f32; 3]) {
        if !self.destroyed {
            self.call_global("__weDispatchCursorUp", (x, y, z));
        }
    }

    pub fn dispatch_cursor_move(&mut self, [x, y, z]: [f32; 3]) {
        if self.has_cursor_handlers && !self.destroyed {
            self.call_global("__weDispatchCursorMove", (x, y, z));
        }
    }

    pub fn link_parents(&mut self, links: &[(u32, u32, Option<String>)]) {
        self.call_global("__weLinkParents", (Json::of(&links),));
    }

    pub fn sync_layer_bones(&mut self, entries: &[ScriptLayerBones]) {
        let mut data = Vec::new();
        for (key, locals, worlds) in entries {
            data.extend([f64::from(*key), locals.len() as f64]);
            data.extend(
                locals
                    .iter()
                    .chain(worlds)
                    .flatten()
                    .copied()
                    .map(f64::from),
            );
        }
        self.call_global("__weSyncLayerBones", (Numbers(data),));
    }

    pub fn reads_bones_of(&self, key: u32) -> bool {
        return self
            .bone_users
            .as_ref()
            .is_none_or(|users| users.contains(&key));
    }

    pub fn take_bone_overrides(&mut self) -> Vec<ScriptLayerBoneOverrides> {
        let users = self.take_numbers("__weTakeBoneUsers");
        self.bone_users
            .get_or_insert_default()
            .extend(users.iter().map(|key| *key as u32));
        let numbers = self.take_numbers("__weTakeBoneOverrides");
        let mut rest = numbers.as_slice();
        let mut out = Vec::new();
        while let [key, count, tail @ ..] = rest {
            let Some((writes, tail)) = tail.split_at_checked(*count as usize * 18) else {
                break;
            };
            rest = tail;
            out.push((
                *key as u32,
                writes.as_chunks().0.iter().map(bone_write).collect(),
            ));
        }
        return out;
    }

    pub fn restore_storage(&mut self, saved: &str) {
        self.call_global("__weLoadStorage", (saved,));
    }

    pub fn take_storage(&mut self) -> Option<String> {
        return self.take_text("__weTakeStorage");
    }

    pub fn take_layer_mutations(&mut self) -> Vec<LayerChange> {
        let mut numbers = self.take_numbers("__weTakeLayerMutations").into_iter();
        return std::iter::from_fn(|| return read_layer_change(&mut numbers)).collect();
    }

    pub fn take_scene_ops(&mut self) -> SceneScriptOps {
        return self.take_json("__weTakeSceneOps").unwrap_or_default();
    }

    pub fn set_camera_perspective(&mut self, perspective: bool) {
        self.call_global("__weSetCameraPerspective", (perspective,));
    }

    pub fn set_initial_camera_transforms(&mut self, eye: [f32; 3], center: [f32; 3], up: [f32; 3]) {
        let camera = serde_json::json!({ "eye": eye, "center": center, "up": up });
        self.call_global("__weSetInitialCameraTransforms", (camera.to_string(),));
    }

    pub fn take_camera_transforms(&mut self) -> Option<([f32; 3], [f32; 3], [f32; 3])> {
        let camera: CameraTransformPayload = self.take_json("__weTakeCameraTransforms")?;
        return Some((camera.eye, camera.center, camera.up));
    }

    pub fn take_mesh_ops(&mut self) -> Vec<MeshOp> {
        return std::mem::take(&mut *self.meshes.borrow_mut());
    }

    fn take_numbers(&self, function: &str) -> Vec<f64> {
        return match self.invoke::<Option<Numbers>>(function, ()) {
            Ok(numbers) => numbers.map(|numbers| numbers.0).unwrap_or_default(),
            Err(error) => {
                tracing::warn!("{function}: {error}");
                Vec::new()
            }
        };
    }

    fn take_text(&self, function: &str) -> Option<String> {
        return self.invoke(function, ()).unwrap_or_else(|error| {
            tracing::warn!("{function}: {error}");
            return None;
        });
    }

    fn take_json<T: serde::de::DeserializeOwned>(&self, function: &str) -> Option<T> {
        let text = self.take_text(function)?;
        return serde_json::from_str(&text)
            .inspect_err(|error| {
                tracing::warn!("{function} returned something unexpected: {error}");
            })
            .ok();
    }

    pub fn dispatch_media(&mut self, snap: &MediaMetadataSnapshot) {
        if !self.uses_media || self.destroyed {
            return;
        }
        let previous = self.last_media.as_ref();
        let status_changed = previous.is_none();
        let props_changed = previous.is_none_or(|last| {
            return last.title != snap.title
                || last.artist != snap.artist
                || last.sub_title != snap.sub_title
                || last.album_title != snap.album_title
                || last.album_artist != snap.album_artist
                || last.genres != snap.genres
                || last.content_type != snap.content_type;
        });
        let thumb_changed = previous.is_none_or(|last| {
            return last.has_thumbnail != snap.has_thumbnail
                || last.thumbnail_rev != snap.thumbnail_rev
                || last.primary_color != snap.primary_color
                || last.secondary_color != snap.secondary_color
                || last.tertiary_color != snap.tertiary_color
                || last.text_color != snap.text_color
                || last.high_contrast_color != snap.high_contrast_color;
        });
        let playback_changed = previous.is_none_or(|last| last.state != snap.state);
        let position = snap.position_sec.max(0.0).round();
        let duration = snap.duration_sec.max(0.0).round();
        let timeline_changed = previous.is_none_or(|last| {
            return last.position_sec.max(0.0).round() != position
                || last.duration_sec.max(0.0).round() != duration;
        });
        if !status_changed
            && !props_changed
            && !thumb_changed
            && !playback_changed
            && !timeline_changed
        {
            return;
        }
        let mut events = serde_json::Map::new();
        if status_changed {
            events.insert(
                "status".into(),
                serde_json::json!({ "type": "mediaStatusChanged", "enabled": true }),
            );
        }
        if props_changed {
            events.insert(
                "properties".into(),
                serde_json::json!({
                    "type": "mediaPropertiesChanged",
                    "title": snap.title,
                    "artist": snap.artist,
                    "subTitle": snap.sub_title,
                    "albumTitle": snap.album_title,
                    "albumArtist": snap.album_artist,
                    "genres": snap.genres,
                    "contentType": snap.content_type,
                }),
            );
        }
        if thumb_changed {
            events.insert(
                "thumbnail".into(),
                serde_json::json!({
                    "hasThumbnail": snap.has_thumbnail,
                    "primaryColor": snap.primary_color,
                    "secondaryColor": snap.secondary_color,
                    "tertiaryColor": snap.tertiary_color,
                    "textColor": snap.text_color,
                    "highContrastColor": snap.high_contrast_color,
                }),
            );
        }
        if playback_changed {
            events.insert("playback".into(), serde_json::json!(snap.state.as_we_u32()));
        }
        if timeline_changed {
            events.insert(
                "timeline".into(),
                serde_json::json!({
                    "position": position,
                    "duration": duration,
                }),
            );
        }
        let result = self.invoke::<()>("__weDispatchMedia", (Json::of(&events),));
        match result {
            Ok(()) => self.last_media = Some(snap.clone()),
            Err(error) => tracing::warn!("media event: {error}"),
        }
    }

    pub fn compile_property(
        &mut self,
        label: &str,
        source: &str,
        script_properties: Option<&JsonValue>,
        user_props: &BTreeMap<String, JsonValue>,
        initial_value: &ScriptValue,
        layer_info: &ScriptLayerInfo,
    ) -> Result<(ScriptHandle, ScriptValue), ScriptError> {
        let factory_js = wrap_scenescript_factory(source);
        let resolved_script_properties =
            resolve_script_properties_map(script_properties, user_props);
        let lower_source = source.to_ascii_lowercase();
        if lower_source.contains("bone")
            || lower_source.contains("attachment")
            || lower_source.contains("setparent")
        {
            self.uses_bones = true;
        }
        let raw_script_properties = script_properties.cloned();
        let layer_json = layer_info_to_json(layer_info);
        let id = self.scripts.len();
        let prop = label.rsplit('.').next().unwrap_or_default();

        let failed = |step: &str, message: String| ScriptError::Compile {
            label: label.to_string(),
            message: format!("{step}: {message}"),
        };
        let after_init = self.with_timeout(SCRIPT_START_TIMEOUT, |ctx| {
            let at = |step| move |error| failed(step, format_js_error(ctx, error));
            let factory: Function = ctx.eval(factory_js).map_err(at("source"))?;
            let layer: JsValue = global(ctx, "__weRegisterLayer")
                .and_then(|register| register.call((Json(layer_json),)))
                .map_err(at("thisLayer"))?;
            let scene: JsValue = ctx.globals().get("__weScene").map_err(at("thisScene"))?;
            let record: JsValue = factory
                .call((
                    layer.clone(),
                    scene,
                    layer,
                    Json::of(&resolved_script_properties),
                ))
                .map_err(at("instantiate"))?;
            ctx.globals()
                .get::<_, Object>("__weScripts")
                .and_then(|scripts| scripts.set(id as u32, record))
                .map_err(at("record"))?;
            let initial = script_value_to_js(ctx, initial_value)?;
            let value = global(ctx, "__weEvalInit")
                .and_then(|init| init.call::<_, JsValue>((id as u32, initial, prop)));
            return Ok(match value {
                Ok(value) => js_to_script_value(&value, initial_value),
                Err(error) => {
                    tracing::warn!(
                        "SceneScript `{label}` init(): {}",
                        format_js_error(ctx, error)
                    );
                    initial_value.clone()
                }
            });
        })?;

        self.scripts.push(CompiledScriptMeta {
            label: label.to_string(),
            faulted: false,
            started: false,
            consecutive_errors: 0,
            interrupts: 0,
            error_logged: false,
            raw_script_properties,
            resolved_script_properties,
        });

        self.uses_audio = self.uses_audio || self.ask("__weHasAudioBuffers");
        self.uses_media = self.uses_media || self.ask("__weHasMediaListeners");
        self.has_cursor_handlers = self.has_cursor_handlers || self.ask("__weHasCursorHandlers");

        return Ok((ScriptHandle(id), after_init));
    }

    pub fn apply_user_properties(&mut self) {
        let props = self.user_properties.clone();
        self.apply_user_properties_changed(&props, &props);
    }

    pub fn apply_user_properties_changed(
        &mut self,
        user_props: &BTreeMap<String, JsonValue>,
        changed: &BTreeMap<String, JsonValue>,
    ) {
        if self.destroyed {
            return;
        }
        self.user_properties.clone_from(user_props);
        if let Err(error) = self.set_user_properties(user_props) {
            tracing::warn!("user properties: {error}");
        }
        if !changed.is_empty() {
            self.update_script_properties(user_props);
        }
        let changed = Json::of(changed).0;
        let kinds = Json::of(&self.property_kinds).0;
        for id in 0..self.scripts.len() {
            self.call_global(
                "__weApplyUserProperties",
                (id as u32, changed.as_str(), kinds.as_str()),
            );
        }
    }

    fn set_user_properties(
        &self,
        user_props: &BTreeMap<String, JsonValue>,
    ) -> Result<(), ScriptError> {
        let (props, kinds) = (Json::of(user_props), Json::of(&self.property_kinds));
        return self.invoke("__weSetUserProperties", (props.0, kinds.0));
    }

    fn update_script_properties(&mut self, user_props: &BTreeMap<String, JsonValue>) {
        for id in 0..self.scripts.len() {
            let meta = &self.scripts[id];
            let Some(raw) = &meta.raw_script_properties else {
                continue;
            };
            let mut changed = resolve_script_properties_map(Some(raw), user_props);
            changed.retain(|key, value| meta.resolved_script_properties.get(key) != Some(value));
            if changed.is_empty() {
                continue;
            }
            match self.invoke::<()>(
                "__weUpdateScriptProperties",
                (id as u32, Json::of(&changed).0),
            ) {
                Ok(()) => self.scripts[id].resolved_script_properties.extend(changed),
                Err(error) => tracing::warn!("script properties: {error}"),
            }
        }
    }

    pub fn set_layer_texture_animation(&mut self, key: u32, frame_count: usize, duration: f32) {
        self.call_global("__weSetLayerTexAnim", (key, frame_count as i32, duration));
    }

    pub fn set_layer_video(&mut self, key: u32, video: usize, duration: f64) {
        self.call_global("__weSetLayerVideo", (key, video as i32, duration));
    }

    pub fn set_layer_particle(&mut self, key: u32, fields: &HashMap<String, Vec<f32>>) {
        self.call_global("__weSetLayerParticle", (key, Json::of(fields).0));
    }

    pub fn set_layer_playing(&mut self, key: u32, playing: bool) {
        self.call_global("__weSetLayerPlaying", (key, playing));
    }

    pub fn sync_layer_field(&mut self, key: u32, field: &str, value: &JsonValue) {
        self.call_global("__weSyncLayerField", (key, field, value.to_string()));
    }

    pub fn dispatch_resize_screen(&mut self, canvas: (f32, f32), screen: (f32, f32)) {
        if self.destroyed {
            return;
        }
        if let Err(error) = self.set_screen_size(canvas, screen) {
            tracing::warn!("screen size: {error}");
        }
        self.call_global("__weDispatchResizeScreen", screen);
    }

    fn set_screen_size(&self, canvas: (f32, f32), screen: (f32, f32)) -> Result<(), ScriptError> {
        return self.invoke(
            "__weSetScreenSize",
            (canvas.0, canvas.1, screen.0, screen.1),
        );
    }

    pub fn dispatch_general_settings(&mut self, changed: &JsonValue) {
        if !self.destroyed {
            self.call_global("__weDispatchGeneralSettings", (Json::of(changed),));
        }
    }

    pub fn destroy(&mut self) {
        if !std::mem::replace(&mut self.destroyed, true) {
            self.call_global("__weDispatchDestroy", ());
        }
    }

    pub fn begin_frame(
        &mut self,
        frametime: f32,
        runtime: f32,
        audio: &AudioSpectrumSnapshot,
        [x, y, z]: [f32; 3],
    ) {
        if self.destroyed {
            return;
        }
        self.call_global("__weTickFrame", (frametime, runtime, x, y, z));
        if !self.uses_audio {
            return;
        }
        let was_silent = std::mem::replace(&mut self.sent_silent_audio, audio.is_silent());
        if !was_silent || !self.sent_silent_audio {
            self.call_global(
                "__weUpdateAudioBuffers",
                (audio.left_64.to_vec(), audio.right_64.to_vec()),
            );
        }
    }

    pub fn update_f32(&mut self, handle: ScriptHandle, current: f32) -> f32 {
        match self.eval_update(handle, &ScriptValue::Float(current)) {
            ScriptValue::Float(v) if v.is_finite() => return v,
            _ => return current,
        }
    }

    pub fn update_bool(&mut self, handle: ScriptHandle, current: bool) -> bool {
        match self.eval_update(handle, &ScriptValue::Bool(current)) {
            ScriptValue::Bool(v) => return v,
            _ => return current,
        }
    }

    pub fn update_string(&mut self, handle: ScriptHandle, current: &str) -> String {
        match self.eval_update(handle, &ScriptValue::String(current.to_string())) {
            ScriptValue::String(s) => return s,
            _ => return current.to_string(),
        }
    }

    pub fn update_vec3(&mut self, handle: ScriptHandle, current: [f32; 3]) -> [f32; 3] {
        match self.eval_update(handle, &ScriptValue::Vec3(current)) {
            ScriptValue::Vec3(v) if v.iter().all(|c| c.is_finite()) => return v,
            _ => return current,
        }
    }

    pub fn update_numbers(&mut self, handle: ScriptHandle, current: &ScriptValue) -> ScriptValue {
        let value = self.eval_update(handle, current);
        let is_valid = match &value {
            ScriptValue::Float(v) => v.is_finite(),
            ScriptValue::Vec3(v) => v.iter().all(|c| c.is_finite()),
            _ => false,
        };
        return if is_valid { value } else { current.clone() };
    }

    fn eval_update(&mut self, handle: ScriptHandle, fallback: &ScriptValue) -> ScriptValue {
        let Some(meta) = self.scripts.get(handle.0) else {
            return fallback.clone();
        };
        if meta.faulted || self.destroyed {
            return fallback.clone();
        }
        let limit = if meta.started {
            SCRIPT_CALL_TIMEOUT
        } else {
            SCRIPT_START_TIMEOUT
        };
        let result = self.with_timeout(limit, |ctx| {
            let current = script_value_to_js(ctx, fallback)?;
            let value: JsValue = global(ctx, "__weEvalUpdate")
                .and_then(|update| update.call((handle.0 as u32, current)))
                .map_err(|e| ScriptError::RuntimeInit(format_js_error(ctx, e)))?;
            return Ok(js_to_script_value(&value, fallback));
        });
        let timed_out = self.aborted.load(Ordering::Relaxed);
        let meta = &mut self.scripts[handle.0];
        meta.started = true;
        let error = match result {
            Ok(value) => {
                meta.consecutive_errors = 0;
                meta.interrupts = 0;
                return value;
            }
            Err(error) => error,
        };
        if !std::mem::replace(&mut meta.error_logged, true) {
            tracing::warn!("SceneScript `{}` update error: {error}", meta.label);
        }
        if timed_out {
            meta.interrupts += 1;
        } else {
            meta.consecutive_errors += 1;
        }
        if meta.interrupts >= SCRIPT_MAX_INTERRUPTS
            || meta.consecutive_errors >= SCRIPT_MAX_UPDATE_ERRORS
        {
            tracing::warn!("Disabling faulted SceneScript `{}`: {error}", meta.label);
            meta.faulted = true;
        }
        return fallback.clone();
    }

    fn with_timeout<T>(
        &self,
        limit: Duration,
        work: impl FnOnce(&Ctx<'_>) -> Result<T, ScriptError>,
    ) -> Result<T, ScriptError> {
        let now_ns = self.epoch.elapsed().as_nanos() as u64;
        let limit = now_ns.saturating_add(limit.as_nanos() as u64);
        self.aborted.store(false, Ordering::Relaxed);
        self.deadline_ns.store(limit, Ordering::Relaxed);
        let result = self.context.with(|ctx| work(&ctx));
        self.deadline_ns.store(0, Ordering::Relaxed);
        return result;
    }

    fn invoke<R>(&self, name: &str, args: impl for<'js> IntoArgs<'js>) -> Result<R, ScriptError>
    where
        R: for<'js> FromJs<'js>,
    {
        return self.with_timeout(SCRIPT_CALL_TIMEOUT, |ctx| {
            return global(ctx, name)
                .and_then(|function| function.call(args))
                .map_err(|e| ScriptError::RuntimeInit(format_js_error(ctx, e)));
        });
    }

    fn call_global(&self, name: &str, args: impl for<'js> IntoArgs<'js>) {
        if let Err(error) = self.invoke::<()>(name, args) {
            tracing::warn!("{name}: {error}");
        }
    }

    fn ask(&self, name: &str) -> bool {
        return self.invoke(name, ()).unwrap_or_else(|error| {
            tracing::warn!("{name}: {error}");
            return false;
        });
    }
}

fn global<'js>(ctx: &Ctx<'js>, name: &str) -> rquickjs::Result<Function<'js>> {
    return ctx.globals().get(name);
}
