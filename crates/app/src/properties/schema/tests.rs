use std::collections::BTreeMap;

use proto::PropertyControl;
use serde_json::{Value, json};

use super::label::plain_text;
use super::value::MAX_TEXT;
use super::*;

fn project() -> Value {
    return json!({
        "general": {
            "localization": {
                "en-us": {
                    "user_glow": "Glow &amp; Shine",
                    "user_opt_a": "First Choice"
                },
                "ru-ru": {
                    "user_glow": "Сияние",
                    "user_opt_a": "Первый вариант"
                }
            },
            "properties": {
                "z_second": { "type": "bool", "text": "Second", "order": 20, "value": true },
                "schemecolor": { "type": "color", "text": "ui_browse_properties_scheme_color", "value": "0.5 0.25 1" },
                "glow": { "type": "slider", "text": "user_glow", "order": 200, "index": 1, "value": 0.5, "min": 0.0, "max": 1.0, "step": 0.01, "precision": 2, "fraction": true, "condition": "other.value" },
                "other": { "type": "bool", "text": "Other", "order": 200, "index": 0, "value": true },
                "mode": { "type": "combo", "text": "Mode", "order": 150, "value": "b", "options": [
                    { "label": "user_opt_a", "value": "a" },
                    { "label": "Second Option", "value": "b" }
                ] },
                "title": { "type": "title", "text": "**Look** [link](https://example.com)" },
                "note": { "text": "<b>Bold</b> text<br/>next line &amp; more" },
                "pick": { "type": "scenetexture", "text": "Picture", "filetype": "image", "order": 120 },
                "group": { "type": "group", "text": "Group", "order": 90 },
                "inside": { "type": "textinput", "text": "Inside", "order": 95, "value": "hi" },
                "groupend": { "type": "groupend", "order": 99 },
                "shortcut": { "type": "usershortcut", "text": "Shortcut", "order": 100 }
            }
        }
    });
}

#[test]
fn parses_and_orders_properties_by_order_then_index() {
    let schema = Schema::parse(&project());
    let names: Vec<&str> = schema
        .definitions()
        .iter()
        .map(|def| def.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "z_second",
            "group",
            "inside",
            "groupend",
            "shortcut",
            "pick",
            "mode",
            "other",
            "glow",
            "note",
            "schemecolor",
            "title"
        ]
    );
    let glow = schema.find("glow").expect("glow");
    assert_eq!(
        (glow.min, glow.max, glow.step, glow.precision, glow.fraction),
        (Some(0.0), Some(1.0), Some(0.01), Some(2), true)
    );
    assert_eq!(glow.condition.as_deref(), Some("other.value"));
    assert_eq!(schema.find("pick").expect("pick").file_type, "image");
    assert_eq!(schema.find("pick").expect("pick").kind, Kind::SceneTexture);
    assert_eq!(schema.find("note").expect("note").kind, Kind::Text);
    assert_eq!(
        schema.find("shortcut").expect("shortcut").kind,
        Kind::UserShortcut
    );
}

#[test]
fn labels_are_localised_cleaned_and_fall_back() {
    let schema = Schema::parse(&project());
    let report = schema.report(&BTreeMap::new(), "en");
    let title = |name: &str| {
        return report
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.title.clone())
            .expect("property");
    };
    assert_eq!(title("schemecolor"), "Scheme Color");
    assert_eq!(title("glow"), "Glow & Shine");
    assert_eq!(title("mode"), "Mode");
    assert_eq!(title("title"), "Look link");
    assert_eq!(title("note"), "Bold text\nnext line & more");
    assert_eq!(title("inside"), "Inside");
    let ru = schema.report(&BTreeMap::new(), "ru");
    let glow = ru.iter().find(|entry| entry.name == "glow").expect("glow");
    assert_eq!(glow.title, "Сияние");
    let mode = ru.iter().find(|entry| entry.name == "mode").expect("mode");
    let PropertyControl::Combo { options } = &mode.control else {
        panic!("combo");
    };
    assert_eq!(options[0].label, "Первый вариант");
    assert_eq!(options[1].label, "Second Option");
    let title_ru = ru
        .iter()
        .find(|entry| entry.name == "title")
        .expect("title");
    assert_eq!(title_ru.title, "Look link");
}

#[test]
fn settings_round_to_step_and_compare_with_defaults() {
    let schema = Schema::parse(&project());
    let mut overrides = BTreeMap::new();
    assert_eq!(
        schema.set(&mut overrides, "glow", Some(json!(0.734))),
        Ok(json!(0.73))
    );
    assert_eq!(overrides["glow"], json!(0.73));
    assert!(
        schema
            .report(&overrides, "en")
            .iter()
            .any(|p| p.name == "glow" && p.changed)
    );
    assert_eq!(
        schema.set(&mut overrides, "glow", Some(json!(5))),
        Ok(json!(1.0))
    );
    assert_eq!(
        schema.set(&mut overrides, "glow", Some(json!(0.5))),
        Ok(json!(0.5))
    );
    assert!(!overrides.contains_key("glow"));
    assert!((snap_slider(0.4, 0.3, 1.0, 0.25, 2) - 0.3).abs() < 1e-9);
    assert!((snap_slider(0.52, 0.3, 1.0, 0.25, 2) - 0.55).abs() < 1e-9);
    assert!((snap_slider(0.68, 0.3, 1.0, 0.25, 2) - 0.8).abs() < 1e-9);
    assert!((snap_slider(0.3, 0.3, 1.0, 0.25, 2) - 0.3).abs() < 1e-9);
    assert_eq!(
        schema.set(&mut overrides, "other", Some(json!(false))),
        Ok(json!(false))
    );
    assert_eq!(schema.set(&mut overrides, "other", None), Ok(json!(true)));
    assert!(overrides.is_empty());
    assert_eq!(
        schema.set(&mut overrides, "mode", Some(json!("a"))),
        Ok(json!("a"))
    );
    assert_eq!(
        schema.set(&mut overrides, "mode", Some(json!("nope"))),
        Err(PropertyError::Invalid)
    );
    assert_eq!(
        schema.set(&mut overrides, "schemecolor", Some(json!("0.1 0.2 0.3"))),
        Ok(json!("0.1 0.2 0.3"))
    );
    assert_eq!(
        schema.set(&mut overrides, "schemecolor", Some(json!("0.5 0.25 1.0"))),
        Ok(json!("0.5 0.25 1"))
    );
    assert_eq!(
        schema.set(&mut overrides, "title", Some(json!("x"))),
        Err(PropertyError::NotEditable)
    );
    assert_eq!(
        schema.set(&mut overrides, "missing", Some(json!(1))),
        Err(PropertyError::Unknown)
    );
    assert_eq!(
        schema.set(&mut overrides, "pick", Some(json!("files/a.png"))),
        Ok(json!("files/a.png"))
    );
    assert_eq!(
        schema.set(&mut overrides, "pick", Some(json!("../secret.png"))),
        Err(PropertyError::Invalid)
    );
    assert_eq!(
        schema.set(&mut overrides, "inside", Some(json!("changed"))),
        Ok(json!("changed"))
    );
    assert_eq!(
        schema.set(
            &mut overrides,
            "inside",
            Some(json!("x".repeat(MAX_TEXT + 1)))
        ),
        Err(PropertyError::Invalid)
    );
    schema.reset(&mut overrides, Some("inside")).expect("reset");
    assert!(!overrides.contains_key("inside"));
    schema.reset(&mut overrides, None).expect("reset all");
    assert!(overrides.is_empty());
}

#[test]
fn reported_values_and_conditions_use_effective_values() {
    let schema = Schema::parse(&project());
    let overrides = BTreeMap::from([
        ("glow".to_string(), json!(0.73)),
        ("mode".to_string(), json!("a")),
    ]);
    let report = schema.report(&overrides, "en");
    let glow = report
        .iter()
        .find(|entry| entry.name == "glow")
        .expect("glow");
    assert_eq!(glow.value, json!(0.73));
    assert_eq!(glow.default, json!(0.5));
    assert!(glow.changed);
    let other = report
        .iter()
        .find(|entry| entry.name == "other")
        .expect("other");
    assert!(!other.changed);
    assert_eq!(other.value, json!(true));
    let values = BTreeMap::from([
        ("other".to_string(), json!(true)),
        ("glow".to_string(), json!(0.73)),
    ]);
    assert!(crate::properties::condition::visible(
        glow.condition.as_deref(),
        &values
    ));
    let mut off = values.clone();
    off.insert("other".to_string(), json!(false));
    assert!(!crate::properties::condition::visible(
        glow.condition.as_deref(),
        &off
    ));
}

#[test]
fn plain_text_reduces_html_markdown_and_entities() {
    assert_eq!(
        plain_text("<center><p><b>Hello</b> &nbsp;world</p></center>"),
        "Hello world"
    );
    assert_eq!(plain_text("a<br>b<br/>c"), "a\nb\nc");
    assert_eq!(plain_text("**bold** and *em* ~~gone~~"), "bold and em gone");
    assert_eq!(
        plain_text("[Bilibili](https://space.bilibili.com/1)"),
        "Bilibili"
    );
    assert_eq!(plain_text("1 < 2 & 3 > 2"), "1 < 2 & 3 > 2");
    assert_eq!(plain_text("line1\r\nline2"), "line1\nline2");
    assert_eq!(plain_text("&#1055;&#x440;&#1080;"), "При");
    assert_eq!(plain_text(""), "");
}

#[test]
fn missing_and_hostile_definitions_do_not_break_parsing() {
    let schema = Schema::parse(&json!({ "general": { "properties": {
            "bad": 5,
            "weird": { "type": "slider", "min": "abc", "max": "10", "value": "3.5" },
            "huge": { "type": "text", "text": "x".repeat(MAX_LABEL + 100) }
        } } }));
    assert_eq!(schema.definitions().len(), 2);
    assert_eq!(schema.find("weird").expect("weird").value, json!(3.5));
    assert!(schema.find("huge").expect("huge").text.chars().count() <= MAX_LABEL);
    assert!(Schema::parse(&json!({})).definitions().is_empty());
}
