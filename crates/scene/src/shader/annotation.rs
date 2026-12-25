use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combo {
    pub name: String,
    pub value: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Parameter {
    pub uniform: String,
    pub texture: Option<usize>,
    pub material: Option<String>,
    pub default: Option<Value>,
    pub combo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Annotations {
    pub combos: Vec<Combo>,
    pub parameters: Vec<Parameter>,
}

pub fn read(source: &str) -> Annotations {
    let mut found = Annotations::default();
    for line in source.lines().map(str::trim) {
        if let Some(declaration) = line.strip_prefix("uniform ") {
            found.parameters.extend(parameter(declaration));
        } else if let Some((before, note)) = line.strip_prefix("//").and_then(|note| note.split_once("[COMBO]"))
            && before.trim().is_empty()
        {
            found.combos.extend(combo(note));
        }
    }
    return found;
}

pub fn integer(value: &Value) -> Option<i64> {
    return match value {
        Value::Bool(on) => Some(i64::from(*on)),
        Value::String(text) => text.trim().parse().ok(),
        #[allow(clippy::cast_possible_truncation)]
        Value::Number(number) => number.as_i64().or_else(|| number.as_f64().map(|value| value as i64)),
        _ => None,
    };
}

fn combo(note: &str) -> Option<Combo> {
    let note = object(note)?;
    let name = note.get("combo")?.as_str()?.to_string();
    return Some(Combo { name, value: note.get("default").and_then(integer).unwrap_or(0) });
}

fn parameter(declaration: &str) -> Option<Parameter> {
    let (code, note) = declaration.split_once("//").unwrap_or((declaration, ""));
    let name = code.split([';', '[', '=']).next()?.split_whitespace().last()?;
    let note = object(note).unwrap_or_default();
    let text = |key: &str| note.get(key).and_then(Value::as_str).map(str::to_string);
    return Some(Parameter {
        uniform: name.to_string(),
        texture: name.strip_prefix("g_Texture").and_then(|number| number.parse().ok()),
        material: text("material"),
        default: note.get("default").cloned(),
        combo: text("combo"),
    });
}

fn object(note: &str) -> Option<Map<String, Value>> {
    let start = note.find('{')?;
    let value = serde_json::Deserializer::from_str(&note[start..]).into_iter::<Value>().next()?.ok()?;
    return match value {
        Value::Object(map) => Some(map),
        _ => None,
    };
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn combos_and_parameters_are_collected() {
        let source = concat!(
            "// [COMBO] {\"material\":\"Mode\",\"combo\":\"MODE\",\"type\":\"options\",\"default\":2}\n",
            "// [OFF_COMBO] {\"combo\":\"UNUSED\",\"default\":1}\n",
            "uniform sampler2D g_Texture1; // {\"material\":\"mask\",\"combo\":\"MASK\",\"default\":\"util/white\"}\n",
            "  uniform mediump float u_Speed; // {\"material\":\"speed\",\"default\":0.5} trailing words\n",
            "uniform vec4 g_Texture0Resolution;\n",
            "uniform float g_Levels[16];\n",
        );
        let found = read(source);
        assert_eq!(found.combos, [Combo { name: "MODE".into(), value: 2 }]);
        let names: Vec<&str> = found.parameters.iter().map(|parameter| parameter.uniform.as_str()).collect();
        assert_eq!(names, ["g_Texture1", "u_Speed", "g_Texture0Resolution", "g_Levels"]);
        let mask = &found.parameters[0];
        assert_eq!((mask.texture, mask.combo.as_deref()), (Some(1), Some("MASK")));
        assert_eq!(mask.default, Some(json!("util/white")));
        let speed = &found.parameters[1];
        assert_eq!((speed.texture, speed.material.as_deref()), (None, Some("speed")));
        assert_eq!(speed.default, Some(json!(0.5)));
        assert_eq!(found.parameters[2].texture, None);
    }

    #[test]
    fn broken_notes_are_ignored() {
        let found = read("// [COMBO] {\"combo\":\nuniform float u_Size; // {\"material\":");
        assert!(found.combos.is_empty());
        assert_eq!(found.parameters.len(), 1);
        assert!(found.parameters[0].material.is_none());
    }

    #[test]
    fn combo_values_accept_every_spelling() {
        assert_eq!(integer(&json!(3)), Some(3));
        assert_eq!(integer(&json!(1.0)), Some(1));
        assert_eq!(integer(&json!(true)), Some(1));
        assert_eq!(integer(&json!(" 4 ")), Some(4));
        assert_eq!(integer(&json!("many")), None);
    }
}
