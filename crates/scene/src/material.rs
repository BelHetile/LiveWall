use std::collections::BTreeMap;

use serde_json::Value;

use crate::Error;
use crate::files::Files;
use crate::shader::{self, Program, Source, annotation};
use crate::value::{self, Data};

pub const SLOTS: usize = 9;
const LARGEST_FIT: u32 = 4096;
const FORMATS: [(&str, i64); 6] = [
    ("FORMAT_RGBA8888", 0),
    ("FORMAT_DXT5", 4),
    ("FORMAT_DXT3", 6),
    ("FORMAT_DXT1", 7),
    ("FORMAT_RG88", 8),
    ("FORMAT_R8", 9),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Blending {
    #[default]
    Normal,
    Translucent,
    Additive,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pass {
    pub shader: String,
    pub blending: Blending,
    pub textures: Vec<Option<String>>,
    pub combos: BTreeMap<String, i64>,
    pub constants: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Draw { pass: Pass, target: Option<String>, binds: Vec<(usize, String)> },
    Copy { source: String, target: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Buffer {
    pub name: String,
    pub scale: f32,
    pub format: String,
    pub fit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Effect {
    pub steps: Vec<Step>,
    pub buffers: Vec<Buffer>,
}

#[derive(Debug, Clone)]
pub struct Parameter {
    pub uniform: String,
    pub material: Option<String>,
    pub default: Option<Data>,
}

#[derive(Debug, Clone)]
pub struct Shader {
    pub program: Program,
    pub parameters: Vec<Parameter>,
    pub textures: Vec<Option<String>>,
}

fn blending(value: &Value) -> Blending {
    return match value.as_str().unwrap_or_default() {
        "translucent" | "alphatocoverage" => Blending::Translucent,
        "additive" => Blending::Additive,
        _ => Blending::Normal,
    };
}

impl Pass {
    fn read(value: &Value) -> Option<Self> {
        let mut pass = Self {
            shader: value.get("shader")?.as_str()?.to_string(),
            blending: blending(value.get("blending").unwrap_or(&Value::Null)),
            ..Self::default()
        };
        pass.adjust(value);
        return Some(pass);
    }

    pub fn adjust(&mut self, value: &Value) {
        for (name, value) in value.get("combos").and_then(Value::as_object).into_iter().flatten() {
            if let Some(number) = annotation::integer(value::plain(value)) {
                self.combos.insert(name.to_uppercase(), number);
            }
        }
        for (name, value) in value.get("constantshadervalues").and_then(Value::as_object).into_iter().flatten() {
            self.constants.insert(name.clone(), value.clone());
        }
        for (slot, texture) in value.get("textures").and_then(Value::as_array).into_iter().flatten().enumerate() {
            if let Some(name) = texture.as_str().filter(|name| !name.is_empty() && slot < SLOTS) {
                self.bind(slot, name);
            }
        }
        for (slot, texture) in value.get("usertextures").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let system = texture.get("type").and_then(Value::as_str) == Some("system");
            if let Some(name) = texture.get("name").and_then(Value::as_str).filter(|_| system && slot < SLOTS) {
                self.bind(slot, name);
            }
        }
    }

    pub fn bind(&mut self, slot: usize, name: &str) {
        if self.textures.len() <= slot {
            self.textures.resize(slot + 1, None);
        }
        self.textures[slot] = Some(name.to_string());
    }

    pub fn texture(&self, slot: usize) -> Option<&str> {
        return self.textures.get(slot).and_then(Option::as_deref);
    }

    pub fn combo(&self, name: &str) -> i64 {
        return self.combos.get(name).copied().unwrap_or(0);
    }
}

pub fn passes(files: &Files, name: &str) -> Result<Vec<Pass>, Error> {
    let material = files.json(name)?;
    let list: Vec<Pass> =
        material.get("passes").and_then(Value::as_array).into_iter().flatten().filter_map(Pass::read).collect();
    if list.is_empty() {
        return Err(Error::Missing(format!("{name}: passes")));
    }
    return Ok(list);
}

impl Effect {
    pub fn load(files: &Files, name: &str) -> Result<Self, Error> {
        let root = files.json(name)?;
        let mut effect = Self::default();
        for buffer in root.get("fbos").and_then(Value::as_array).into_iter().flatten() {
            let Some(name) = buffer.get("name").and_then(Value::as_str) else { continue };
            let fit = value::identifier(&buffer["fit"]).and_then(|fit| u32::try_from(fit).ok());
            effect.buffers.push(Buffer {
                name: name.to_string(),
                // More detail than the layer has would only cost time and memory.
                scale: value::number(&buffer["scale"], 1.0).max(1.0),
                format: buffer.get("format").and_then(Value::as_str).unwrap_or("rgba8888").to_ascii_lowercase(),
                fit: fit.filter(|fit| (1..=LARGEST_FIT).contains(fit)),
            });
        }
        for step in root.get("passes").and_then(Value::as_array).into_iter().flatten() {
            let text = |key: &str| step.get(key).and_then(Value::as_str).map(str::to_string);
            if let Some(material) = text("material") {
                let mut binds = Vec::new();
                for bind in step.get("bind").and_then(Value::as_array).into_iter().flatten() {
                    let slot = value::identifier(&bind["index"]).and_then(|index| usize::try_from(index).ok());
                    if let (Some(slot), Some(name)) = (slot.filter(|slot| *slot < SLOTS), bind["name"].as_str()) {
                        binds.push((slot, name.to_string()));
                    }
                }
                let pass = passes(files, &material)?.swap_remove(0);
                effect.steps.push(Step::Draw { pass, target: text("target"), binds });
            } else if let (Some(source), Some(target)) = (text("source"), text("target")) {
                effect.steps.push(Step::Copy { source, target });
            }
        }
        return Ok(effect);
    }
}

pub struct Setup<'a> {
    pub defines: &'a [(&'a str, i64)],
    pub formats: &'a [Option<i64>],
}

impl Shader {
    pub fn load(files: &Files, pass: &Pass, setup: &Setup<'_>) -> Result<Self, Error> {
        let source = |suffix: &str| {
            let name = format!("shaders/{}.{suffix}", pass.shader);
            return files.text(&name).ok_or(Error::Missing(name));
        };
        let (vertex, fragment) = (source("vert")?, source("frag")?);
        let mut defines: BTreeMap<String, i64> = BTreeMap::new();
        let mut parameters: Vec<Parameter> = Vec::new();
        let mut textures: Vec<Option<String>> = vec![None; SLOTS];
        for text in [&vertex, &fragment] {
            let notes = annotation::read(text);
            for combo in notes.combos {
                defines.entry(combo.name).or_insert(combo.value);
            }
            for parameter in notes.parameters {
                if let Some(slot) = parameter.texture.filter(|slot| *slot < SLOTS) {
                    let given = pass.texture(slot);
                    if let Some(combo) = parameter.combo {
                        defines.insert(combo, i64::from(given.is_some()));
                    }
                    let fallback = parameter.default.as_ref().and_then(Value::as_str).filter(|name| !name.is_empty());
                    textures[slot] = given.or(fallback).map(str::to_string);
                } else if !parameters.iter().any(|known| known.uniform == parameter.uniform) {
                    parameters.push(Parameter {
                        uniform: parameter.uniform,
                        material: parameter.material,
                        default: parameter.default.as_ref().and_then(Data::read),
                    });
                }
            }
        }
        for (slot, texture) in textures.iter_mut().enumerate().filter(|(_, texture)| texture.is_none()) {
            *texture = pass.texture(slot).map(str::to_string);
        }
        defines.extend(FORMATS.map(|(name, value)| (name.to_string(), value)));
        for (slot, format) in setup.formats.iter().enumerate() {
            if let Some(format) = format {
                defines.insert(format!("TEX{slot}FORMAT"), *format);
            }
        }
        defines.extend(pass.combos.iter().map(|(name, value)| (name.clone(), *value)));
        defines.extend(setup.defines.iter().map(|(name, value)| ((*name).to_string(), *value)));
        let source = Source { name: &pass.shader, vertex: &vertex, fragment: &fragment };
        let program = shader::translate(&source, &defines, &|name| files.include(name))?;
        return Ok(Self { program, parameters, textures });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::{Package, pack};

    fn files(list: &[(&str, &str)]) -> Files {
        let list: Vec<(&str, &[u8])> = list.iter().map(|(name, text)| (*name, text.as_bytes())).collect();
        return Files::new(Package::parse(pack(&list).expect("pack")).expect("package"), None);
    }

    const VERTEX: &str = "attribute vec3 a_Position;\nvoid main() { gl_Position = vec4(a_Position, 1.0); }";
    const FRAGMENT: &str = "// [COMBO] {\"combo\":\"MODE\",\"default\":2}\n\
        uniform sampler2D g_Texture0; // {\"default\":\"util/white\"}\n\
        uniform sampler2D g_Texture1; // {\"combo\":\"MASK\",\"default\":\"util/black\"}\n\
        uniform float u_Speed; // {\"material\":\"speed\",\"default\":0.5}\n\
        void main() {\n#if MODE == 2 && MASK == 0 && HLSL\ngl_FragColor = texSample2D(g_Texture0, vec2(u_Speed));\n\
        #else\ngl_FragColor = texSample2D(g_Texture1, vec2(0.0));\n#endif\n}";

    #[test]
    fn a_pass_collects_everything_it_needs() {
        let files = files(&[
            ("shaders/a.vert", VERTEX),
            ("shaders/a.frag", FRAGMENT),
            ("m.json", r#"{"passes":[{"shader":"a","blending":"additive","textures":["sky"],"combos":{"mode":2}}]}"#),
        ]);
        let mut pass = passes(&files, "m.json").expect("passes").swap_remove(0);
        assert_eq!(pass.blending, Blending::Additive);
        let setup = Setup { defines: &[("HLSL", 1)], formats: &[] };
        let plain = Shader::load(&files, &pass, &setup).expect("shader");
        assert_eq!(plain.program.fragment.textures, ["g_Texture0"]);
        assert_eq!(plain.textures[..2], [Some("sky".to_string()), Some("util/black".to_string())]);
        let speed = plain.parameters.iter().find(|parameter| parameter.uniform == "u_Speed").expect("speed");
        assert_eq!((speed.material.as_deref(), speed.default.clone()), (Some("speed"), Some(Data::Number(0.5))));
        pass.adjust(&serde_json::json!({ "textures": [null, "mask"], "constantshadervalues": { "speed": 2 } }));
        let masked = Shader::load(&files, &pass, &setup).expect("shader");
        pass.adjust(&serde_json::json!({ "usertextures": [{ "name": "$mediaThumbnail", "type": "system" }, "own"] }));
        assert_eq!((pass.texture(0), pass.texture(1)), (Some("$mediaThumbnail"), Some("mask")));
        pass.bind(0, "sky");
        assert_eq!(masked.program.fragment.textures, ["g_Texture1"]);
        assert_eq!(pass.texture(0), Some("sky"));
    }

    #[test]
    fn effects_list_their_steps_and_buffers() {
        let files = files(&[
            ("m.json", r#"{"passes":[{"shader":"a"}]}"#),
            (
                "e.json",
                r#"{"passes":[{"material":"m.json","target":"half","bind":[{"name":"previous","index":0}]},
                {"command":"copy","source":"half","target":"kept"},{"material":"m.json"}],
                "fbos":[{"name":"half","scale":2,"format":"RGBA8888"},{"name":"kept","fit":512},
                {"name":"huge","scale":0.001,"fit":100000},{"name":"odd","scale":"a lot"}]}"#,
            ),
        ]);
        let effect = Effect::load(&files, "e.json").expect("effect");
        assert_eq!(effect.steps.len(), 3);
        assert!(matches!(&effect.steps[0], Step::Draw { target: Some(target), binds, .. }
            if target == "half" && binds[..] == [(0, "previous".to_string())]));
        assert!(matches!(&effect.steps[1], Step::Copy { source, target } if source == "half" && target == "kept"));
        let sizes: Vec<(f32, Option<u32>)> = effect.buffers.iter().map(|buffer| (buffer.scale, buffer.fit)).collect();
        assert_eq!(sizes, [(2.0, None), (1.0, Some(512)), (1.0, None), (1.0, None)]);
        assert!(matches!(Effect::load(&files, "gone.json"), Err(Error::Missing(_))));
    }
}
