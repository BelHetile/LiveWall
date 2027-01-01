use std::cell::RefCell;
use std::collections::BTreeMap;

use objc2::rc::Retained;
use objc2_app_kit::{
    NSButton, NSColor, NSColorWell, NSPopUpButton, NSSlider, NSStackView, NSTextField, NSView,
};
use objc2_core_foundation::CGFloat;
use objc2_foundation::NSTimer;
use proto::PropertyReport;
use serde_json::Value;

use self::choose::Pick;
use crate::model::ItemId;
use crate::properties::schema::parse_color;
use crate::ui::{controls, ns};

mod build;
mod choose;
mod edit;
mod rows;

pub(super) use self::choose::choose;

const LABEL_WIDTH: CGFloat = 96.0;

pub(super) struct PendingProperties {
    pub item: ItemId,
    pub timer: Option<Retained<NSTimer>>,
    pub changes: BTreeMap<String, Option<Value>>,
}

struct Group {
    parent: Option<usize>,
    condition: Option<String>,
}

enum RowControl {
    Bool(Retained<NSButton>),
    Slider {
        slider: Retained<NSSlider>,
        field: Retained<NSTextField>,
        min: f64,
        max: f64,
        step: f64,
        precision: u32,
    },
    Combo {
        popup: Retained<NSPopUpButton>,
        options: Vec<Value>,
    },
    Color(Retained<NSColorWell>),
    TextInput(Retained<NSTextField>),
    Choose {
        field: Retained<NSTextField>,
        pick: Pick,
    },
    Group {
        index: usize,
        header: Retained<NSButton>,
    },
    Static,
}

struct Row {
    name: String,
    condition: Option<String>,
    path: Vec<usize>,
    container: Retained<NSView>,
    control: RowControl,
    reset: Option<Retained<NSButton>>,
}

pub(super) struct PropertyPanel {
    section: Retained<NSStackView>,
    rows: Vec<Row>,
    groups: Vec<Group>,
    open: RefCell<Vec<bool>>,
    reset_all: Retained<NSButton>,
}

impl Row {
    fn editable(&self) -> bool {
        return matches!(
            self.control,
            RowControl::Bool(_)
                | RowControl::Slider { .. }
                | RowControl::Combo { .. }
                | RowControl::Color(_)
                | RowControl::TextInput(_)
                | RowControl::Choose { .. }
        );
    }
}

impl PropertyPanel {
    pub(super) fn view(&self) -> Retained<NSStackView> {
        return self.section.clone();
    }

    fn sync(&self, reports: &[PropertyReport]) {
        let values: BTreeMap<String, Value> = reports
            .iter()
            .map(|report| (report.name.clone(), report.value.clone()))
            .collect();
        let open = self.open.borrow().clone();
        let by_name: BTreeMap<&str, &PropertyReport> = reports
            .iter()
            .map(|report| (report.name.as_str(), report))
            .collect();
        let mut any_changed = false;
        for row in &self.rows {
            let shown = row_shown(self, &open, &values, row);
            row.container.setHidden(!shown);
            if let RowControl::Group { index, header } = &row.control {
                let is_open = open.get(*index).copied().unwrap_or(false);
                let symbol = if is_open {
                    "chevron.down"
                } else {
                    "chevron.right"
                };
                if let Some(image) = controls::symbol(symbol) {
                    header.setImage(Some(&image));
                }
                continue;
            }
            let Some(report) = by_name.get(row.name.as_str()) else {
                continue;
            };
            if report.changed {
                any_changed = true;
            }
            if let Some(reset) = &row.reset {
                reset.setHidden(!report.changed);
            }
            match &row.control {
                RowControl::Bool(button) => {
                    let on = report.value.as_bool().unwrap_or(false);
                    button.setState(controls::state(on));
                }
                RowControl::Slider {
                    slider, field, min, ..
                } => {
                    let value = number_value(report).unwrap_or(*min);
                    if (slider.doubleValue() - value).abs() > 1e-6 {
                        slider.setDoubleValue(value);
                    }
                    field.setDoubleValue(value);
                }
                RowControl::Combo { popup, options } => {
                    let selected = options
                        .iter()
                        .position(|option| same_value(option, &report.value));
                    match selected {
                        Some(index) => {
                            popup.selectItemAtIndex(isize::try_from(index).unwrap_or(0));
                        }
                        None => popup.selectItemAtIndex(-1),
                    }
                }
                RowControl::Color(well) => {
                    if !well.isActive()
                        && let Some((r, g, b)) = report.value.as_str().and_then(parse_color)
                    {
                        let color = NSColor::colorWithSRGBRed_green_blue_alpha(
                            r as CGFloat,
                            g as CGFloat,
                            b as CGFloat,
                            1.0,
                        );
                        well.setColor(&color);
                    }
                }
                RowControl::TextInput(field) => {
                    let text = report.value.as_str().unwrap_or_default();
                    if field.currentEditor().is_none() && field.stringValue().to_string() != text {
                        field.setStringValue(&ns(text));
                    }
                }
                RowControl::Choose { field, .. } => {
                    let text = report.value.as_str().unwrap_or_default();
                    if field.stringValue().to_string() != text {
                        field.setStringValue(&ns(text));
                    }
                    field.setToolTip(Some(&ns(text)));
                }
                RowControl::Group { .. } | RowControl::Static => {}
            }
        }
        self.reset_all.setEnabled(any_changed);
    }
}

fn number_value(report: &PropertyReport) -> Option<f64> {
    return match &report.value {
        Value::Number(number) => number.as_f64().filter(|n| n.is_finite()),
        Value::String(text) => text.trim().parse::<f64>().ok().filter(|n| n.is_finite()),
        _ => None,
    };
}

fn same_value(left: &Value, right: &Value) -> bool {
    if let (Some(a), Some(b)) = (left.as_f64(), right.as_f64()) {
        return (a - b).abs() <= 1e-9;
    }
    return left == right;
}

fn group_shown(
    panel: &PropertyPanel,
    open: &[bool],
    values: &BTreeMap<String, Value>,
    index: usize,
) -> bool {
    let Some(group) = panel.groups.get(index) else {
        return false;
    };
    if !crate::properties::condition::visible(group.condition.as_deref(), values) {
        return false;
    }
    return match group.parent {
        None => true,
        Some(parent) => {
            group_shown(panel, open, values, parent) && open.get(parent).copied().unwrap_or(false)
        }
    };
}

fn row_shown(
    panel: &PropertyPanel,
    open: &[bool],
    values: &BTreeMap<String, Value>,
    row: &Row,
) -> bool {
    return crate::properties::condition::visible(row.condition.as_deref(), values)
        && row.path.iter().all(|group| {
            group_shown(panel, open, values, *group) && open.get(*group).copied().unwrap_or(false)
        });
}
