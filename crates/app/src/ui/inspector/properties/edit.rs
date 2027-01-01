use std::collections::BTreeMap;
use std::path::PathBuf;

use objc2_app_kit::{NSColor, NSColorSpace};
use proto::Request;
use serde_json::{Value, json};

use crate::model::ItemId;
use crate::platform::{cancel_timer, schedule_block};
use crate::properties::schema::{format_color, snap_slider};
use crate::ui::view::{Item, Library};
use crate::ui::{open_url, preview, submit, update};

use super::super::Inspector;
use super::choose::ChooseRequest;
use super::{PendingProperties, Row, RowControl, same_value};

const DEBOUNCE: f64 = 0.18;

impl Inspector {
    pub(crate) fn sync_properties(&self, item: &Item) {
        let Some(panel) = &self.property_panel else {
            return;
        };
        panel.sync(&item.properties);
    }

    fn property_row(&self, tag: isize) -> Option<&Row> {
        let index = usize::try_from(tag).ok()?;
        return self.property_panel.as_ref()?.rows.get(index);
    }

    fn property_name(&self, tag: isize) -> Option<String> {
        return self.property_row(tag).map(|row| row.name.clone());
    }

    fn local_set(item: &mut Item, name: &str, value: Value) -> ItemId {
        if let Some(report) = item
            .properties
            .iter_mut()
            .find(|report| report.name == name)
        {
            report.changed = !same_value(&value, &report.default);
            report.value = value;
        }
        return item.id;
    }

    fn queue_property(&mut self, name: String, value: Option<Value>) {
        let Some((id, _, _, _)) = self.shown else {
            return;
        };
        let replace = self
            .property_pending
            .as_ref()
            .is_none_or(|pending| pending.item != id);
        if replace {
            if let Some(mut old) = self.property_pending.take() {
                cancel_timer(old.timer.take());
            }
            self.property_pending = Some(PendingProperties {
                item: id,
                timer: None,
                changes: BTreeMap::new(),
            });
        }
        preview(Request::SetProperties {
            item: id.to_string(),
            changes: BTreeMap::from([(name.clone(), value.clone())]),
        });
        if let Some(pending) = self.property_pending.as_mut() {
            pending.changes.insert(name, value);
            cancel_timer(pending.timer.take());
            pending.timer = Some(schedule_block(DEBOUNCE, false, || {
                update(|ui, _| ui.inspector.flush_properties());
            }));
        }
    }

    fn drop_pending(&mut self, name: &str) {
        let empty = if let Some(pending) = self.property_pending.as_mut() {
            pending.changes.remove(name);
            pending.changes.is_empty()
        } else {
            false
        };
        if empty && let Some(mut pending) = self.property_pending.take() {
            cancel_timer(pending.timer.take());
        }
    }

    fn drop_all_pending(&mut self) {
        if let Some(mut pending) = self.property_pending.take() {
            cancel_timer(pending.timer.take());
        }
    }

    pub(crate) fn flush_properties(&mut self) {
        let Some(pending) = self.property_pending.take() else {
            return;
        };
        Self::submit_changes(pending.item, pending.changes);
    }

    fn submit_changes(item: ItemId, changes: BTreeMap<String, Option<Value>>) {
        if changes.is_empty() {
            return;
        }
        let request = Request::SetProperties {
            item: item.to_string(),
            changes,
        };
        submit(move |app| Some(app.dispatch(&request)));
    }

    pub(crate) fn property_bool(
        &mut self,
        library: &mut Library,
        index: usize,
        tag: isize,
        on: bool,
    ) {
        let Some(name) = self.property_name(tag) else {
            return;
        };
        let item = &mut library.items[index];
        let id = Self::local_set(item, &name, json!(on));
        self.sync(library, index);
        Self::submit_changes(id, BTreeMap::from([(name, Some(json!(on)))]));
    }

    pub(crate) fn property_slide(
        &mut self,
        library: &mut Library,
        index: usize,
        tag: isize,
        raw: f64,
    ) {
        let Some(panel) = &self.property_panel else {
            return;
        };
        let Some(row) = panel.rows.get(usize::try_from(tag).unwrap_or(usize::MAX)) else {
            return;
        };
        let RowControl::Slider {
            min,
            max,
            step,
            precision,
            ..
        } = &row.control
        else {
            return;
        };
        let value = snap_slider(raw, *min, *max, *step, *precision);
        let name = row.name.clone();
        let item = &mut library.items[index];
        Self::local_set(item, &name, json!(value));
        self.sync(library, index);
        self.queue_property(name, Some(json!(value)));
    }

    pub(crate) fn property_typed(
        &mut self,
        library: &mut Library,
        index: usize,
        tag: isize,
        raw: f64,
    ) {
        self.property_slide(library, index, tag, raw);
    }

    pub(crate) fn property_combo(
        &mut self,
        library: &mut Library,
        index: usize,
        tag: isize,
        selected: isize,
    ) {
        let Some(panel) = &self.property_panel else {
            return;
        };
        let Some(row) = panel.rows.get(usize::try_from(tag).unwrap_or(usize::MAX)) else {
            return;
        };
        let RowControl::Combo { options, .. } = &row.control else {
            return;
        };
        let Some(option) = usize::try_from(selected)
            .ok()
            .and_then(|selected| options.get(selected))
            .cloned()
        else {
            return;
        };
        let name = row.name.clone();
        let item = &mut library.items[index];
        let id = Self::local_set(item, &name, option.clone());
        self.sync(library, index);
        Self::submit_changes(id, BTreeMap::from([(name, Some(option))]));
    }

    pub(crate) fn property_color(
        &mut self,
        library: &mut Library,
        index: usize,
        tag: isize,
        color: &NSColor,
    ) {
        let Some(name) = self.property_name(tag) else {
            return;
        };
        let Some(converted) = color.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()) else {
            return;
        };
        let text = format_color(
            converted.redComponent(),
            converted.greenComponent(),
            converted.blueComponent(),
        );
        let value = json!(text);
        let item = &mut library.items[index];
        Self::local_set(item, &name, value.clone());
        self.sync(library, index);
        self.queue_property(name, Some(value));
    }

    pub(crate) fn property_text(
        &mut self,
        library: &mut Library,
        index: usize,
        tag: isize,
        text: &str,
    ) {
        let Some(name) = self.property_name(tag) else {
            return;
        };
        let value = json!(text);
        let item = &mut library.items[index];
        let id = Self::local_set(item, &name, value.clone());
        self.sync(library, index);
        Self::submit_changes(id, BTreeMap::from([(name, Some(value))]));
    }

    pub(crate) fn property_link(&self, library: &Library, index: usize, tag: isize) {
        let link = usize::try_from(tag)
            .ok()
            .and_then(|tag| self.property_panel.as_ref()?.rows.get(tag))
            .and_then(|row| {
                let properties = &library.items.get(index)?.properties;
                return properties.iter().find(|report| report.name == row.name);
            })
            .and_then(|report| report.links.first());
        if let Some(link) = link {
            open_url(&link.url);
        }
    }

    pub(crate) fn property_group(&mut self, library: &Library, tag: isize) {
        let Some(panel) = &self.property_panel else {
            return;
        };
        let Some(index) = usize::try_from(tag).ok() else {
            return;
        };
        {
            let mut open = panel.open.borrow_mut();
            let Some(slot) = open.get_mut(index) else {
                return;
            };
            *slot = !*slot;
        }
        let Some((id, _, _, _)) = self.shown else {
            return;
        };
        if let Some(index) = library.position(id) {
            self.sync(library, index);
        }
    }

    pub(crate) fn property_reset(&mut self, library: &mut Library, index: usize, tag: isize) {
        let Some(panel) = &self.property_panel else {
            return;
        };
        let Some(row) = panel.rows.get(usize::try_from(tag).unwrap_or(usize::MAX)) else {
            return;
        };
        if !row.editable() {
            return;
        }
        let name = row.name.clone();
        let Some(default) = library.items[index]
            .properties
            .iter()
            .find(|report| report.name == name)
            .map(|report| report.default.clone())
        else {
            return;
        };
        self.drop_pending(&name);
        let item = &mut library.items[index];
        let id = Self::local_set(item, &name, default);
        self.sync(library, index);
        Self::submit_changes(id, BTreeMap::from([(name, None)]));
    }

    pub(crate) fn property_reset_all(&mut self, library: &mut Library, index: usize) {
        let Some(panel) = &self.property_panel else {
            return;
        };
        let names: Vec<(String, Value)> = panel
            .rows
            .iter()
            .filter(|row| row.editable())
            .filter_map(|row| {
                let report = library.items[index]
                    .properties
                    .iter()
                    .find(|report| report.name == row.name)?;
                return report
                    .changed
                    .then(|| (row.name.clone(), report.default.clone()));
            })
            .collect();
        if names.is_empty() {
            return;
        }
        self.drop_all_pending();
        let item = &mut library.items[index];
        let mut id = item.id;
        for (name, default) in &names {
            id = Self::local_set(item, name, default.clone());
        }
        self.sync(library, index);
        let changes: BTreeMap<String, Option<Value>> =
            names.into_iter().map(|(name, _)| (name, None)).collect();
        Self::submit_changes(id, changes);
    }

    pub(crate) fn choose_request(
        &self,
        library: &Library,
        index: usize,
        tag: isize,
    ) -> Option<ChooseRequest> {
        let panel = self.property_panel.as_ref()?;
        let row = panel.rows.get(usize::try_from(tag).ok()?)?;
        let RowControl::Choose { pick, .. } = &row.control else {
            return None;
        };
        let item = library.items.get(index)?;
        return Some(ChooseRequest {
            item: item.id,
            name: row.name.clone(),
            pick: pick.clone(),
            item_dir: PathBuf::from(&item.path),
        });
    }

    pub(crate) fn property_chosen(
        &mut self,
        library: &mut Library,
        item: ItemId,
        name: &str,
        relative: &str,
    ) {
        let Some(index) = library.position(item) else {
            return;
        };
        let value = json!(relative);
        let known = library.items[index]
            .properties
            .iter()
            .any(|report| report.name == name);
        if known {
            Self::local_set(&mut library.items[index], name, value.clone());
            if self.shown.is_some_and(|(shown, _, _, _)| shown == item) {
                self.sync(library, index);
            }
        }
        Self::submit_changes(item, BTreeMap::from([(name.to_string(), Some(value))]));
    }
}
