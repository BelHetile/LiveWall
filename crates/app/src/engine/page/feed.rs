use std::time::Instant;

use serde_json::Value;

use crate::random;

use super::PageNode;
use super::instance::Instance;
use super::project::chosen_files;
use super::rules;
use super::rules::{
    MediaSlot, audio_script, encode_path, general_properties, host_call, json_argument,
    merge_properties, script_string,
};

const MEDIA_ORDER: [MediaSlot; 5] = [
    MediaSlot::Status,
    MediaSlot::Properties,
    MediaSlot::Thumbnail,
    MediaSlot::Playback,
    MediaSlot::Timeline,
];

impl PageNode {
    pub fn audio_demand(&self) -> bool {
        return self.has_listener(|instance| instance.audio_listening);
    }

    pub fn media_demand(&self) -> bool {
        return self.has_listener(|instance| instance.media_listening);
    }

    fn has_listener(&self, listening: impl Fn(&Instance) -> bool) -> bool {
        return self.playing
            && self.instances.iter().any(|instance| {
                return listening(instance)
                    && instance.is_ready()
                    && !instance.paused
                    && !instance.detached;
            });
    }

    pub fn set_properties(&mut self, payload: &Value) {
        merge_properties(&mut self.project.properties, payload);
        let names: Vec<String> = self.directories.keys().cloned().collect();
        for name in names {
            let Some(change) = payload.get(&name) else {
                continue;
            };
            let chosen = change
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let files = chosen_files(&self.project.root, chosen);
            self.set_directory(&name, &files);
        }
        self.eval_all(&host_call("applyUserProperties", &[json_argument(payload)]));
    }

    fn eval_all(&self, script: &str) {
        for instance in self.instances.iter().filter(|instance| instance.is_ready()) {
            instance.view.eval(script);
        }
    }

    fn eval_instance(&self, index: usize, script: &str) {
        if let Some(instance) = self.instances.get(index)
            && instance.is_ready()
        {
            instance.view.eval(script);
        }
    }

    fn general_script(&self) -> String {
        let payload = general_properties(self.fps, self.project.language);
        return host_call("applyGeneralProperties", &[json_argument(&payload)]);
    }

    pub(super) fn push_general(&self) {
        self.eval_all(&self.general_script());
    }

    pub(super) fn push_general_to(&self, index: usize) {
        self.eval_instance(index, &self.general_script());
    }

    pub(super) fn push_user_properties_to(&self, index: usize) {
        let script = host_call(
            "applyUserProperties",
            &[json_argument(&self.project.properties)],
        );
        self.eval_instance(index, &script);
    }

    fn audio_script(&self) -> String {
        return host_call(
            "setAudio",
            &[
                json_argument(&serde_json::json!(self.volume)),
                json_argument(&serde_json::json!(self.muted)),
            ],
        );
    }

    pub(super) fn push_audio_to(&self, index: usize) {
        self.eval_instance(index, &self.audio_script());
    }

    pub(super) fn push_audio(&self) {
        self.eval_all(&self.audio_script());
    }

    pub(super) fn push_directories_to(&self, index: usize) {
        for (property, directory) in &self.directories {
            if !directory.files().is_empty() {
                let script = files_script(
                    "userDirectoryFilesAddedOrChanged",
                    property,
                    directory.files(),
                );
                self.eval_instance(index, &script);
            }
        }
    }

    pub(super) fn answer_random_file(&mut self, index: usize, request_id: &str, property: &str) {
        let Some(instance) = self.instances.get_mut(index) else {
            return;
        };
        if instance.gave_up || !instance.random_limit.allow(Instant::now()) {
            return;
        }
        let path = self
            .directories
            .get_mut(property)
            .map_or_else(String::new, |directory| {
                directory.random(&mut |bound| random::below(bound))
            });
        let script = host_call(
            "deliverRandomFile",
            &[
                script_string(request_id),
                script_string(property),
                script_string(&path),
            ],
        );
        self.instances[index].view.eval(&script);
    }

    fn set_directory(&mut self, property: &str, files: &[String]) {
        let directory = self.directories.entry(property.to_string()).or_default();
        let removed: Vec<String> = directory
            .files()
            .iter()
            .filter(|file| !files.contains(file))
            .cloned()
            .collect();
        directory.remove(&removed);
        let added = directory.added(files, &mut |bound| random::below(bound));
        if !removed.is_empty() {
            self.eval_all(&files_script(
                "userDirectoryFilesRemoved",
                property,
                &removed,
            ));
        }
        if !added.is_empty() {
            self.eval_all(&files_script(
                "userDirectoryFilesAddedOrChanged",
                property,
                &added,
            ));
        }
    }

    pub fn deliver_audio(&mut self, frame: &[f32; rules::AUDIO_VALUES]) -> bool {
        if !self.playing {
            return false;
        }
        let script = audio_script(frame);
        let mut delivered = false;
        for instance in &self.instances {
            if instance.is_ready()
                && !instance.paused
                && !instance.detached
                && instance.audio_listening
            {
                instance.view.eval(&script);
                delivered = true;
            }
        }
        return delivered;
    }

    pub fn deliver_media(&mut self, slot: MediaSlot, payload: &Value) -> bool {
        if self
            .media_cache
            .iter()
            .any(|(cached, value)| *cached == slot && value == payload)
        {
            return false;
        }
        self.cache_media(slot, payload);
        let script = host_call(
            "deliverMedia",
            &[script_string(slot.name()), json_argument(payload)],
        );
        let mut delivered = false;
        for instance in &self.instances {
            if instance.is_ready() && instance.media_listening {
                instance.view.eval(&script);
                delivered = true;
            }
        }
        return delivered;
    }

    fn cache_media(&mut self, slot: MediaSlot, payload: &Value) {
        cache_media_slot(&mut self.media_cache, slot, payload);
    }

    pub(super) fn replay_media(&self, index: usize) {
        let Some(instance) = self.instances.get(index) else {
            return;
        };
        if !instance.is_ready() || !instance.media_listening {
            return;
        }
        for (slot, payload) in media_replay_slots(&self.media_cache) {
            instance.view.eval(&host_call(
                "deliverMedia",
                &[script_string(slot.name()), json_argument(&payload)],
            ));
        }
    }
}

fn files_script(function: &str, property: &str, files: &[String]) -> String {
    let files: Vec<String> = files.iter().map(|file| encode_path(file)).collect();
    return host_call(
        function,
        &[
            script_string(property),
            json_argument(&serde_json::json!(files)),
        ],
    );
}

pub fn cache_media_slot(cache: &mut Vec<(MediaSlot, Value)>, slot: MediaSlot, payload: &Value) {
    if slot == MediaSlot::Status && payload.get("enabled").and_then(Value::as_bool) == Some(false) {
        cache.retain(|(cached, _)| *cached == MediaSlot::Status);
    }
    if let Some(entry) = cache.iter_mut().find(|(cached, _)| *cached == slot) {
        entry.1 = payload.clone();
    } else {
        cache.push((slot, payload.clone()));
    }
}

pub(super) fn media_replay_slots(cache: &[(MediaSlot, Value)]) -> Vec<(MediaSlot, Value)> {
    return MEDIA_ORDER
        .iter()
        .filter_map(|slot| {
            let (_, payload) = cache.iter().find(|(cached, _)| cached == slot)?;
            return Some((*slot, payload.clone()));
        })
        .collect();
}
