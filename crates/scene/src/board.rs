use std::collections::{BTreeMap, BTreeSet};

use glam::{Vec2, Vec3};

use crate::document::Document;
use crate::spectrum::Levels;
use crate::value::Data;

const MAX_NOTES: usize = 200;
const MAX_MEMORY: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub object: usize,
    pub place: Vec3,
}

pub struct Board {
    pub document: Document,
    pub properties: BTreeMap<String, Data>,
    pub changed: BTreeSet<String>,
    pub clock: f64,
    pub step: f32,
    pub screen: Vec2,
    pub pointer: Vec2,
    pub pressed: bool,
    pub names: BTreeSet<String>,
    pub watched: BTreeSet<usize>,
    pub hits: Vec<Hit>,
    pub memory: BTreeMap<String, String>,
    pub notes: Vec<String>,
    pub levels: Levels,
    pub listens: bool,
}

impl Board {
    pub fn new(document: Document) -> Self {
        return Self {
            screen: document.general.size,
            document,
            properties: BTreeMap::new(),
            changed: BTreeSet::new(),
            clock: 0.0,
            step: 0.0,
            pointer: Vec2::splat(0.5),
            pressed: false,
            names: BTreeSet::new(),
            watched: BTreeSet::new(),
            hits: Vec::new(),
            memory: BTreeMap::new(),
            notes: Vec::new(),
            levels: Levels::default(),
            listens: false,
        };
    }

    pub fn note(&mut self, text: String) {
        if self.notes.len() < MAX_NOTES && !self.notes.contains(&text) {
            self.notes.push(text);
        }
    }

    pub fn remember(&mut self, key: String, text: String) {
        let used: usize = self.memory.iter().map(|(key, text)| key.len() + text.len()).sum();
        if used + key.len() + text.len() <= MAX_MEMORY {
            self.memory.insert(key, text);
        }
    }

    pub fn set_property(&mut self, name: &str, data: &Data) {
        if self.properties.get(name) == Some(data) {
            return;
        }
        self.properties.insert(name.to_string(), data.clone());
        self.changed.insert(name.to_string());
        self.document.use_property(name, data);
    }

    pub fn locate(&self, name: &str, workshop: &str) -> String {
        let shared = name.split_once('/').map(|(folder, rest)| format!("{folder}/workshop/{workshop}/{rest}"));
        let shared = shared.filter(|shared| !workshop.is_empty() && self.names.contains(&shared.to_ascii_lowercase()));
        return shared.unwrap_or_else(|| name.to_string());
    }

    pub fn pointer_place(&self) -> Vec2 {
        return Vec2::new(self.pointer.x, 1.0 - self.pointer.y) * self.document.general.size;
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_property_is_passed_on_only_when_it_changes() {
        let mut board = Board::new(Document::parse(&json!({
            "objects": [{ "alpha": { "user": "fade", "value": 1 } }],
        })));
        board.set_property("fade", &Data::Number(0.5));
        assert_eq!(board.document.objects[0].alpha.to_bits(), 0.5_f32.to_bits());
        assert!(board.changed.contains("fade"));
        board.changed.clear();
        board.set_property("fade", &Data::Number(0.5));
        assert!(board.changed.is_empty());
        board.names.insert("models/workshop/7/bar.json".into());
        assert_eq!(board.locate("models/Bar.json", "7"), "models/workshop/7/Bar.json");
        assert_eq!(board.locate("models/bar.json", "8"), "models/bar.json");
        board.pointer = Vec2::new(0.25, 0.0);
        assert_eq!(board.pointer_place(), Vec2::new(480.0, 1080.0));
    }
}
