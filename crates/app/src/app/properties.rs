use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use proto::{ErrorCode, PropertiesReport, Response};
use serde_json::Value;

use crate::engine::page::rules::properties_payload_for_page;
use crate::i18n;
use crate::model::{ItemId, ItemKind};
use crate::properties::{PropertyError, Schema};

use super::App;
use super::NO_SUCH_ITEM;
use super::route::{NO_PROPERTIES, ok, parse_item};

const UNKNOWN_PROPERTY: &str = i18n::key("unknown property");
const FIXED_PROPERTY: &str = i18n::key("this property cannot be changed");
const INVALID_PROPERTY_VALUE: &str = i18n::key("invalid value for this property");

fn page_payload(
    dir: &Path,
    overrides: &BTreeMap<String, Value>,
    changes: &BTreeMap<String, Option<Value>>,
) -> Option<Value> {
    let bytes = fs::read(dir.join(crate::properties::schema::PROJECT)).ok()?;
    let project: Value = serde_json::from_slice(&bytes).ok()?;
    let mut payload = properties_payload_for_page(&project, overrides, dir);
    if let Some(entries) = payload.as_object_mut() {
        entries.retain(|name, _| changes.contains_key(name));
    }
    return Some(payload);
}

pub(super) struct Applied {
    id: ItemId,
    schema: Schema,
    overrides: BTreeMap<String, Value>,
}

impl App {
    pub(super) fn properties(&self, item: &str) -> Response {
        let id = match parse_item(item) {
            Ok(id) => id,
            Err(response) => return response,
        };
        let Some(entry) = self.library.item(id) else {
            return Response::err(ErrorCode::NotFound, NO_SUCH_ITEM);
        };
        if !matches!(entry.kind, ItemKind::Scene | ItemKind::Web) {
            return Response::err(ErrorCode::Invalid, NO_PROPERTIES);
        }
        let schema = Schema::load(Path::new(&entry.path));
        if schema.definitions().is_empty() {
            return Response::err(ErrorCode::Invalid, NO_PROPERTIES);
        }
        let report: PropertiesReport = schema.report_response(&entry.properties, i18n::language());
        return ok(&report);
    }

    pub(super) fn set_property(
        &mut self,
        item: &str,
        name: &str,
        value: Option<&Value>,
    ) -> Response {
        let changes = BTreeMap::from([(name.to_string(), value.cloned())]);
        let applied = match self.change_properties(item, &changes, false) {
            Ok(applied) => applied,
            Err(response) => return response,
        };
        let Some(report) = applied
            .schema
            .report_value(&applied.overrides, name, i18n::language())
        else {
            return Response::err(ErrorCode::Invalid, UNKNOWN_PROPERTY);
        };
        return ok(&serde_json::json!({ "item": applied.id.to_string(), "property": report }));
    }

    pub(super) fn set_properties(
        &mut self,
        item: &str,
        changes: &BTreeMap<String, Option<Value>>,
    ) -> Response {
        let applied = match self.change_properties(item, changes, false) {
            Ok(applied) => applied,
            Err(response) => return response,
        };
        let report = applied.schema.report(&applied.overrides, i18n::language());
        return ok(&serde_json::json!({ "item": applied.id.to_string(), "properties": report }));
    }

    pub(super) fn change_properties(
        &mut self,
        item: &str,
        changes: &BTreeMap<String, Option<Value>>,
        preview: bool,
    ) -> Result<Applied, Response> {
        let id = parse_item(item)?;
        let Some(entry) = self.library.item(id) else {
            return Err(Response::err(ErrorCode::NotFound, NO_SUCH_ITEM));
        };
        let kind = entry.kind;
        if !matches!(kind, ItemKind::Scene | ItemKind::Web) {
            return Err(Response::err(ErrorCode::Invalid, NO_PROPERTIES));
        }
        let dir = PathBuf::from(&entry.path);
        let schema = Schema::load(&dir);
        if schema.definitions().is_empty() {
            return Err(Response::err(ErrorCode::Invalid, NO_PROPERTIES));
        }
        let before = entry.properties.clone();
        let mut overrides = before.clone();
        for (name, value) in changes {
            let result = match value {
                Some(value) => schema
                    .set(&mut overrides, name, Some(value.clone()))
                    .map(|_| ()),
                None => schema.reset(&mut overrides, Some(name)),
            };
            if let Err(error) = result {
                return Err(match error {
                    PropertyError::Unknown => Response::err(ErrorCode::Invalid, UNKNOWN_PROPERTY),
                    PropertyError::NotEditable => Response::err(ErrorCode::Invalid, FIXED_PROPERTY),
                    PropertyError::Invalid => {
                        Response::err(ErrorCode::Invalid, INVALID_PROPERTY_VALUE)
                    }
                });
            }
        }
        let edited = overrides != before;
        let unsaved = !preview && self.previewed.remove(&id);
        if edited && let Some(entry) = self.library.item_mut(id) {
            entry.properties = overrides.clone();
        }
        if preview && edited {
            self.previewed.insert(id);
        } else if edited || unsaved {
            self.persist_library();
        }
        if edited || (unsaved && kind == ItemKind::Scene) {
            self.apply_properties(id, kind, &dir, &overrides, changes, preview);
        }
        return Ok(Applied {
            id,
            schema,
            overrides,
        });
    }

    fn apply_properties(
        &mut self,
        id: ItemId,
        kind: ItemKind,
        dir: &Path,
        overrides: &BTreeMap<String, Value>,
        changes: &BTreeMap<String, Option<Value>>,
        preview: bool,
    ) {
        match kind {
            ItemKind::Web => {
                if let Some(payload) = page_payload(dir, overrides, changes) {
                    self.engine.page_set_properties(id, &payload);
                }
            }
            ItemKind::Scene => {
                if preview {
                    self.engine.preview_scene_properties(id, &self.library);
                    return;
                }
                self.engine.apply_scene_properties(id, &self.library);
                self.publish_status();
            }
            _ => {}
        }
    }
}
