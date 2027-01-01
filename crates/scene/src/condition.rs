use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use rquickjs::{Context, Function, Runtime};
use serde_json::{Value, json};

use crate::project::Property;

const TIME_LIMIT: Duration = Duration::from_millis(250);
const MEMORY_LIMIT: usize = 32 << 20;

// Conditions are JavaScript, and some of them rename their setting on the way. A broken one hides nothing.
const WORK: &str = "list => {
    const all = {};
    for (const { name, text, value } of list) all[name] = { get value() { return value; }, text };
    const holds = condition => {
        try {
            return Boolean(new Function('all', `with (all) { return (${condition}\\n); }`)(all));
        } catch {
            return true;
        }
    };
    return JSON.stringify(list.map(({ name, condition }) => [!condition || holds(condition), String(all[name].text)]));
}";

fn judge(list: &Value) -> Option<Vec<(bool, String)>> {
    let runtime = Runtime::new().ok()?;
    let end = Instant::now() + TIME_LIMIT;
    runtime.set_memory_limit(MEMORY_LIMIT);
    runtime.set_max_stack_size(256 << 10);
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > end)));
    let context = Context::full(&runtime).ok()?;
    let answer: String = context.with(|ctx| {
        let work: Function<'_> = ctx.eval(WORK).ok()?;
        return work.call((ctx.json_parse(list.to_string()).ok()?,)).ok();
    })?;
    return serde_json::from_str(&answer).ok();
}

pub fn shown(properties: &[Property], changed: &BTreeMap<String, Value>) -> Vec<Property> {
    if properties.iter().all(|property| property.condition.is_none()) {
        return properties.to_vec();
    }
    let note = |property: &Property| {
        let value = changed.get(&property.name).unwrap_or(&property.value);
        return json!({ "name": property.name, "text": property.title, "value": value, "condition": property.condition });
    };
    let Some(verdicts) = judge(&properties.iter().map(note).collect()) else { return properties.to_vec() };
    return properties
        .iter()
        .zip(verdicts)
        .filter(|(_, (visible, _))| *visible)
        .map(|(property, (_, title))| Property { title, ..property.clone() })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Control;

    fn property(name: &str, value: Value, condition: Option<&str>) -> Property {
        let (name, title, condition) = (name.to_string(), format!("{name}: Disabled"), condition.map(str::to_string));
        return Property { name, title, control: Control::Text, value, order: 0.0, condition };
    }

    fn titles(condition: &str) -> Vec<String> {
        let properties = [
            property("mode", json!("single"), None),
            property("cycle", json!(true), None),
            property("track", json!("1"), None),
            property("speed", json!(2.5), None),
            property("off", json!(false), None),
            property("none", Value::Null, None),
            property("tested", json!(true), Some(condition)),
        ];
        let changed = BTreeMap::from([("mode".to_string(), json!("dual"))]);
        return shown(&properties, &changed).into_iter().map(|property| property.title).collect();
    }

    #[test]
    fn conditions_hold_like_in_the_original() {
        for text in [
            "mode.value == \"dual\"",
            "mode.value == 'dual' && cycle.value",
            "cycle.value==1",
            "track.value==1",
            "off.value == 0",
            "speed.value > 2 && speed.value <= 2.5",
            "off.value || (mode.value != \"single\" && track.value === \"1\")",
            "cycle.value ? speed.value > 1 : false",
            "cycle.value && ['dual', 'both'].includes(mode.value)",
        ] {
            assert_eq!(titles(text).len(), 7, "{text}");
        }
        for text in
            ["mode.value == 'single'", "cycle.value == 0", "off.value", "none.value", "!cycle", "speed.value < -1"]
        {
            assert_eq!(titles(text).len(), 6, "{text}");
        }
    }

    #[test]
    fn a_condition_may_rename_its_setting() {
        let text = "tested.value ? tested.text = tested.text.replace('Disabled', 'Enabled') : off.value";
        assert_eq!(titles(text).last().map(String::as_str), Some("tested: Enabled"));
        assert_eq!(titles("mode.value = 'single'").len(), 7, "values are not theirs to change");
    }

    #[test]
    fn unreadable_conditions_hide_nothing() {
        for text in ["", "value==ture", "mode.value ==", "(cycle.value", "cycle.value )", "\"open"] {
            assert_eq!(titles(text).len(), 7, "{text}");
        }
        let started = Instant::now();
        assert_eq!(titles("(() => { while (true); })()").len(), 7);
        assert!(started.elapsed() < TIME_LIMIT * 8, "an endless one is stopped");
    }
}
