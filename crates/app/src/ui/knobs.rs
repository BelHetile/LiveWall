use std::collections::BTreeMap;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSColor, NSColorWell, NSColorWellStyle, NSControl, NSControlSize, NSControlStateValueOff, NSControlStateValueOn,
    NSLayoutConstraintOrientation, NSPopUpButton, NSSlider, NSStackView, NSSwitch, NSTextAlignment, NSTextField,
    NSView,
};
use objc2_core_foundation::{CGFloat, CGRect};
use objc2_foundation::{NSArray, NSString};
use scene::project::{Control, Project, Property};
use scene::value;
use serde_json::Value;

use crate::ui::palette::{Rgb, Theme};
use crate::ui::widgets::{self, Weight};

const NAME_WIDTH: CGFloat = 134.0;
const SLIDER_WIDTH: CGFloat = 104.0;
const NUMBER_WIDTH: CGFloat = 44.0;
const WIDE: CGFloat = 154.0;
const SCHEME: &str = "schemecolor";

enum Field {
    Switch(Retained<NSSwitch>),
    Slider(Retained<NSSlider>, Retained<NSTextField>),
    Color(Retained<NSColorWell>),
    Choice(Retained<NSPopUpButton>),
    Text(Retained<NSTextField>),
}

// The settings a scene brings along, as rows of the inspector.
pub struct Knobs {
    rows: Vec<(Property, Field)>,
}

fn decimals(step: f64) -> usize {
    return if step >= 1.0 {
        0
    } else if step >= 0.1 {
        1
    } else {
        2
    };
}

fn stepped(value: f64, min: f64, max: f64, step: f64) -> f64 {
    let value = if step > 0.0 { min + ((value - min) / step).round() * step } else { value };
    return value.clamp(min, max);
}

#[allow(clippy::cast_possible_truncation)]
fn number(value: f64) -> Value {
    let whole = value.fract().abs() < 1e-9 && value.abs() < 1e15;
    return if whole { Value::from(value.round() as i64) } else { Value::from((value * 1e6).round() / 1e6) };
}

fn title(property: &Property) -> String {
    return if property.name == SCHEME { crate::i18n::tr("Main Color") } else { property.title.clone() };
}

fn row(mtm: MainThreadMarker, property: &Property, control: &NSView) -> Retained<NSStackView> {
    let title = title(property);
    let name = widgets::raw_label(mtm, &title, 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
    name.setToolTip(Some(&widgets::raw(&title)));
    name.widthAnchor().constraintLessThanOrEqualToConstant(NAME_WIDTH).setActive(true);
    let gap = widgets::spacer(mtm);
    let row = widgets::stack(mtm, &[&name, &gap, control], false, 8.0);
    row.setDistribution(objc2_app_kit::NSStackViewDistribution::Fill);
    row.heightAnchor().constraintEqualToConstant(26.0).setActive(true);
    return row;
}

fn small(control: &NSControl) {
    control.setControlSize(NSControlSize::Small);
    control.setFont(Some(&widgets::font(12.0, &Weight::Regular)));
}

fn wire(control: &NSControl, tag: isize, target: &AnyObject) {
    control.setTag(tag);
    unsafe {
        control.setTarget(Some(target));
        control.setAction(Some(sel!(property:)));
    }
}

fn build(
    mtm: MainThreadMarker,
    property: &Property,
    tag: isize,
    theme: &Theme,
    target: &AnyObject,
) -> (Field, Retained<NSView>) {
    match &property.control {
        Control::Switch => {
            let switch = NSSwitch::new(mtm);
            switch.setControlSize(NSControlSize::Small);
            wire(&switch, tag, target);
            let view = widgets::view(&switch);
            return (Field::Switch(switch), view);
        }
        Control::Slider { min, max, .. } => {
            let slider = NSSlider::new(mtm);
            slider.setMinValue(*min);
            slider.setMaxValue(*max);
            slider.setTrackFillColor(Some(&theme.accent));
            slider.setControlSize(NSControlSize::Small);
            slider.widthAnchor().constraintEqualToConstant(SLIDER_WIDTH).setActive(true);
            wire(&slider, tag, target);
            let shown = widgets::label(mtm, "", 11.0, &Weight::Regular, &NSColor::secondaryLabelColor());
            shown.setFont(Some(&widgets::digits()));
            shown.setAlignment(NSTextAlignment::Right);
            shown.widthAnchor().constraintEqualToConstant(NUMBER_WIDTH).setActive(true);
            let view = widgets::view(&widgets::stack(mtm, &[&slider, &shown], false, 6.0));
            return (Field::Slider(slider, shown), view);
        }
        Control::Color => {
            let well = NSColorWell::colorWellWithStyle(NSColorWellStyle::Minimal, mtm);
            well.setSupportsAlpha(false);
            well.widthAnchor().constraintEqualToConstant(44.0).setActive(true);
            wire(&well, tag, target);
            let view = widgets::view(&well);
            return (Field::Color(well), view);
        }
        Control::Choice(options) => {
            let popup = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
            let titles: Vec<Retained<NSString>> = options.iter().map(|(label, _)| widgets::raw(label)).collect();
            popup.addItemsWithTitles(&NSArray::from_retained_slice(&titles));
            small(&popup);
            popup.widthAnchor().constraintLessThanOrEqualToConstant(WIDE).setActive(true);
            wire(&popup, tag, target);
            let view = widgets::view(&popup);
            return (Field::Choice(popup), view);
        }
        Control::Text => {
            let field = widgets::input(mtm, "", WIDE);
            small(&field);
            wire(&field, tag, target);
            if let Some(cell) = field.cell() {
                cell.setSendsActionOnEndEditing(true);
            }
            field.setContentCompressionResistancePriority_forOrientation(
                750.0,
                NSLayoutConstraintOrientation::Horizontal,
            );
            let view = widgets::view(&field);
            return (Field::Text(field), view);
        }
    }
}

impl Knobs {
    pub fn new(
        mtm: MainThreadMarker,
        project: &Project,
        changed: &BTreeMap<String, Value>,
        theme: &Theme,
        target: &AnyObject,
    ) -> (Self, Option<Retained<NSStackView>>) {
        let mut rows = Vec::new();
        let mut views = Vec::new();
        for (index, property) in project.shown(changed).into_iter().enumerate() {
            let tag = isize::try_from(index).unwrap_or(-1);
            let (field, view) = build(mtm, property, tag, theme, target);
            views.push(row(mtm, property, &view));
            rows.push((property.clone(), field));
        }
        let refs: Vec<&NSView> = views.iter().map(|view| &***view).collect();
        let section = (!refs.is_empty()).then(|| widgets::section(mtm, "Scene Settings", &refs));
        return (Self { rows }, section);
    }

    pub fn fits(&self, project: &Project, changed: &BTreeMap<String, Value>) -> bool {
        let shown = project.shown(changed);
        return shown.len() == self.rows.len()
            && shown.iter().zip(&self.rows).all(|(property, (row, _))| property.name == row.name);
    }

    pub fn sync(&self, changed: &BTreeMap<String, Value>) {
        for (property, field) in &self.rows {
            let value = changed.get(&property.name).unwrap_or(&property.value);
            let data = property.data(value);
            match field {
                Field::Switch(switch) => {
                    switch.setState(if data.flag() { NSControlStateValueOn } else { NSControlStateValueOff });
                }
                Field::Slider(slider, shown) => {
                    let value = f64::from(data.number());
                    slider.setDoubleValue(value);
                    show_number(property, shown, value);
                }
                Field::Color(well) => {
                    let color = data.vec3();
                    well.setColor(&Rgb::from_channels([color.x, color.y, color.z].map(f64::from)).color(1.0));
                }
                Field::Choice(popup) => {
                    let Control::Choice(options) = &property.control else { continue };
                    let current = value::text(value).unwrap_or_default();
                    let index = options.iter().position(|(_, option)| *option == current);
                    popup.selectItemAtIndex(index.and_then(|index| isize::try_from(index).ok()).unwrap_or(-1));
                }
                Field::Text(field) if field.currentEditor().is_none() => {
                    field.setStringValue(&widgets::raw(&data.text()));
                }
                Field::Text(_) => {}
            }
        }
    }

    // What the control with this tag stands at now, as the scene keeps it.
    pub fn read(&self, tag: isize) -> Option<(String, Value)> {
        let (property, field) = self.rows.get(usize::try_from(tag).ok()?)?;
        let value = match field {
            Field::Switch(switch) => Value::from(switch.state() == NSControlStateValueOn),
            Field::Slider(slider, shown) => {
                let Control::Slider { min, max, step } = property.control else { return None };
                let value = stepped(slider.doubleValue(), min, max, step);
                show_number(property, shown, value);
                number(value)
            }
            Field::Color(well) => {
                let [red, green, blue] = Rgb::from_color(&well.color())?.channels();
                Value::from(format!("{red:.5} {green:.5} {blue:.5}"))
            }
            Field::Choice(popup) => {
                let Control::Choice(options) = &property.control else { return None };
                Value::from(options.get(usize::try_from(popup.indexOfSelectedItem()).ok()?)?.1.clone())
            }
            Field::Text(field) => Value::from(field.stringValue().to_string()),
        };
        return Some((property.name.clone(), value));
    }
}

fn show_number(property: &Property, label: &NSTextField, value: f64) {
    let step = if let Control::Slider { step, .. } = property.control { step } else { 1.0 };
    label.setStringValue(&widgets::raw(&format!("{value:.*}", decimals(step))));
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn slider_values_follow_their_step() {
        assert!((stepped(0.337, 0.0, 1.0, 0.05) - 0.35).abs() < 1e-9);
        assert!((stepped(7.0, 1.0, 5.0, 2.0) - 5.0).abs() < 1e-9);
        assert!((stepped(0.337, 0.0, 1.0, 0.0) - 0.337).abs() < 1e-9);
        assert_eq!((number(2.0), number(0.35), number(-3.0)), (json!(2), json!(0.35), json!(-3)));
        assert_eq!((decimals(1.0), decimals(0.1), decimals(0.01)), (0, 1, 2));
    }
}
