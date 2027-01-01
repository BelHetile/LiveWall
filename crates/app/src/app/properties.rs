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

fn page_payload(dir: &Path, overrides: &BTreeMap<String, Value>) -> Option<Value> {
    let bytes = fs::read(dir.join(crate::properties::schema::PROJECT)).ok()?;
    let project: Value = serde_json::from_slice(&bytes).ok()?;
    return Some(properties_payload_for_page(&project, overrides, dir));
}

struct Applied {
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
        let applied = match self.change_properties(item, &changes) {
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
        let applied = match self.change_properties(item, changes) {
            Ok(applied) => applied,
            Err(response) => return response,
        };
        let report = applied.schema.report(&applied.overrides, i18n::language());
        return ok(&serde_json::json!({ "item": applied.id.to_string(), "properties": report }));
    }

    fn change_properties(
        &mut self,
        item: &str,
        changes: &BTreeMap<String, Option<Value>>,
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
        if overrides != before {
            if let Some(entry) = self.library.item_mut(id) {
                entry.properties = overrides.clone();
            }
            self.persist_library();
            self.apply_properties(id, kind, &dir, &overrides);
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
    ) {
        match kind {
            ItemKind::Web => {
                if let Some(payload) = page_payload(dir, overrides) {
                    self.engine.page_set_properties(id, &payload);
                }
            }
            ItemKind::Scene => {
                self.engine.apply_scene_properties(id, &self.library);
                self.publish_status();
            }
            _ => {}
        }
    }
}
