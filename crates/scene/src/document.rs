use std::collections::BTreeMap;

use glam::{Mat4, Vec2, Vec3};
use serde_json::Value;

use crate::curve::Animation;
use crate::particles::Tuning;
use crate::value::{self, Data, flag, number, vec2, vec3};

const MAX_OBJECTS: usize = 4096;
const DEFAULT_SIZE: Vec2 = Vec2::new(1920.0, 1080.0);

#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    Name,
    Visible,
    Origin,
    Scale,
    Angles,
    Alpha,
    Color,
    Brightness,
    Parallax,
    Alignment,
    Size,
    Text,
    PointSize,
    Font,
    HorizontalAlign,
    VerticalAlign,
    Volume,
    Playing,
    Intensity,
    Radius,
    EffectVisible(usize),
    Constant { effect: usize, pass: usize, name: String },
    Particle(String),
    Motion(usize, String),
    Film(String),
    General(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clock {
    pub playing: bool,
    pub rate: f32,
    pub seconds: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub animation: Animation,
    pub clock: Clock,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UserBinding {
    pub name: String,
    pub condition: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    pub code: String,
    pub properties: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Retired,
    User(UserBinding),
    Script(Script),
    Animation(Track),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Driver {
    pub object: Option<usize>,
    pub field: Field,
    pub start: Data,
    pub source: Source,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectUse {
    pub file: String,
    pub name: String,
    pub visible: bool,
    pub passes: Vec<Value>,
    pub constants: Vec<BTreeMap<String, Data>>,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnimationLayer {
    pub name: String,
    pub animation: i64,
    pub clock: Clock,
    pub reel: (f32, f32),
    pub blend: f32,
    pub additive: bool,
    pub visible: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BoneNote {
    pub name: String,
    pub parent: Option<usize>,
    pub local: Mat4,
    pub placed: Mat4,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BoneOrder {
    Local(Mat4),
    Placed(Mat4),
    Push { along: Vec3, spin: f32 },
    Reset,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageObject {
    pub model: String,
    pub size: Option<Vec2>,
    pub blend_mode: i64,
    pub copy_background: bool,
    pub instance: Option<Value>,
    pub layers: Vec<AnimationLayer>,
    pub film: Clock,
    pub reel: (f32, f32),
    pub passthrough: bool,
    // The bones of a puppet as they were drawn last, and what scripts want from them in the next frame.
    pub bones: Vec<BoneNote>,
    pub orders: Vec<(usize, BoneOrder)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextObject {
    pub font: String,
    pub text: String,
    pub point_size: f32,
    pub horizontal: Horizontal,
    pub vertical: Vertical,
    pub anchor: String,
    pub spacing: Vec2,
    pub max_width: Option<f32>,
    pub max_rows: Option<usize>,
    pub ellipsis: bool,
    pub background: Option<Vec3>,
    pub padding: f32,
    pub blend_mode: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Horizontal {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vertical {
    Top,
    Center,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playlist {
    Loop,
    Random,
    Single,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SoundObject {
    pub files: Vec<String>,
    pub volume: f32,
    pub playlist: Playlist,
    pub pause: (f32, f32),
    pub playing: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LightObject {
    pub color: Vec3,
    pub intensity: f32,
    pub radius: f32,
    pub exponent: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParticleObject {
    pub file: String,
    pub tuning: Tuning,
    pub playing: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Group,
    Image(Box<ImageObject>),
    Text(Box<TextObject>),
    Particles(Box<ParticleObject>),
    Sound(SoundObject),
    Light(LightObject),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub id: i64,
    pub name: String,
    pub parent: Option<i64>,
    pub attachment: Option<String>,
    pub origin: Vec3,
    pub scale: Vec3,
    pub angles: Vec3,
    pub parallax: Vec2,
    pub visible: bool,
    pub alpha: f32,
    pub color: Vec3,
    pub brightness: f32,
    pub alignment: String,
    pub perspective: bool,
    pub solid: bool,
    pub size: Vec2,
    pub dependencies: Vec<i64>,
    pub effects: Vec<EffectUse>,
    pub content: Content,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct General {
    pub size: Vec2,
    pub zoom: f32,
    pub clear: Option<Vec3>,
    pub ambient: Vec3,
    pub skylight: Vec3,
    pub hdr: bool,
    pub bloom: bool,
    pub bloom_strength: f32,
    pub bloom_threshold: f32,
    pub bloom_tint: Vec3,
    pub parallax: bool,
    pub parallax_amount: f32,
    pub parallax_delay: f32,
    pub parallax_mouse: f32,
    pub shake: bool,
    pub shake_amplitude: f32,
    pub shake_roughness: f32,
    pub shake_speed: f32,
    pub fov: f32,
    pub gravity: Vec3,
    pub wind: Vec3,
}

// Script handles can outlive a layer. Store only live objects, and never recycle a handle for another layer.
#[derive(Debug, Clone, PartialEq)]
pub struct Objects {
    live: BTreeMap<usize, Object>,
    next: usize,
    last_id: i64,
    pub(crate) revision: u64,
}

impl Objects {
    pub fn len(&self) -> usize {
        self.live.len()
    }
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }
    pub fn get(&self, index: usize) -> Option<&Object> {
        self.live.get(&index)
    }
    pub fn get_mut(&mut self, index: usize) -> Option<&mut Object> {
        self.live.get_mut(&index)
    }
    pub fn iter(&self) -> std::collections::btree_map::Values<'_, usize, Object> {
        self.live.values()
    }
    pub(crate) fn entries(&self) -> impl Iterator<Item = (usize, &Object)> {
        self.live.iter().map(|(index, object)| (*index, object))
    }
}

impl<'a> IntoIterator for &'a Objects {
    type Item = &'a Object;
    type IntoIter = std::collections::btree_map::Values<'a, usize, Object>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl std::ops::Index<usize> for Objects {
    type Output = Object;
    fn index(&self, index: usize) -> &Object {
        &self.live[&index]
    }
}

impl std::ops::IndexMut<usize> for Objects {
    fn index_mut(&mut self, index: usize) -> &mut Object {
        self.live.get_mut(&index).expect("live layer")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub general: General,
    pub objects: Objects,
    pub order: Vec<usize>,
    pub drivers: Vec<Driver>,
}

impl Default for Clock {
    fn default() -> Self {
        return Self { playing: true, rate: 1.0, seconds: 0.0 };
    }
}

impl Clock {
    pub fn advance(&mut self, seconds: f32) {
        if self.playing {
            self.seconds += f64::from(seconds * self.rate);
        }
    }

    pub fn set(&mut self, name: &str, data: &Data) {
        match name {
            "rate" => self.rate = data.number(),
            "playing" => self.playing = data.flag(),
            "seconds" => self.seconds = f64::from(data.number()),
            _ => {}
        }
    }

    pub fn get(&self, name: &str) -> Option<Data> {
        return match name {
            "rate" => Some(Data::Number(self.rate)),
            "playing" => Some(Data::Flag(self.playing)),
            #[allow(clippy::cast_possible_truncation)]
            "seconds" => Some(Data::Number(self.seconds as f32)),
            _ => None,
        };
    }
}

impl Horizontal {
    fn read(word: &str) -> Self {
        return match word {
            "left" => Self::Left,
            "right" => Self::Right,
            _ => Self::Center,
        };
    }

    pub fn word(self) -> &'static str {
        return match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        };
    }
}

impl Vertical {
    fn read(word: &str) -> Self {
        return match word {
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            _ => Self::Center,
        };
    }

    pub fn word(self) -> &'static str {
        return match self {
            Self::Top => "top",
            Self::Center => "center",
            Self::Bottom => "bottom",
        };
    }
}

impl Field {
    pub fn named(name: &str) -> Option<Self> {
        return Some(match name {
            "name" => Self::Name,
            "visible" => Self::Visible,
            "origin" => Self::Origin,
            "scale" => Self::Scale,
            "angles" => Self::Angles,
            "alpha" => Self::Alpha,
            "color" => Self::Color,
            "brightness" => Self::Brightness,
            "parallaxDepth" => Self::Parallax,
            "alignment" => Self::Alignment,
            "size" => Self::Size,
            "text" => Self::Text,
            "pointsize" => Self::PointSize,
            "font" => Self::Font,
            "horizontalalign" => Self::HorizontalAlign,
            "verticalalign" => Self::VerticalAlign,
            "volume" => Self::Volume,
            "playing" => Self::Playing,
            "intensity" => Self::Intensity,
            "radius" => Self::Radius,
            _ => return None,
        });
    }

    pub fn name(&self) -> &str {
        return match self {
            Self::Name => "name",
            Self::Visible | Self::EffectVisible(_) => "visible",
            Self::Origin => "origin",
            Self::Scale => "scale",
            Self::Angles => "angles",
            Self::Alpha => "alpha",
            Self::Color => "color",
            Self::Brightness => "brightness",
            Self::Parallax => "parallaxDepth",
            Self::Alignment => "alignment",
            Self::Size => "size",
            Self::Text => "text",
            Self::PointSize => "pointsize",
            Self::Font => "font",
            Self::HorizontalAlign => "horizontalalign",
            Self::VerticalAlign => "verticalalign",
            Self::Volume => "volume",
            Self::Playing => "playing",
            Self::Intensity => "intensity",
            Self::Radius => "radius",
            Self::Constant { name, .. }
            | Self::Particle(name)
            | Self::Motion(_, name)
            | Self::Film(name)
            | Self::General(name) => name,
        };
    }
}

impl General {
    pub fn set(&mut self, name: &str, data: &Data) {
        match name {
            "zoom" => self.zoom = data.number(),
            "clearcolor" => self.clear = self.clear.map(|_| data.vec3()),
            "ambientcolor" => self.ambient = data.vec3(),
            "skylightcolor" => self.skylight = data.vec3(),
            "bloom" => self.bloom = data.flag(),
            "bloomstrength" => self.bloom_strength = data.number(),
            "bloomthreshold" => self.bloom_threshold = data.number(),
            "bloomtint" => self.bloom_tint = data.vec3(),
            "cameraparallax" => self.parallax = data.flag(),
            "cameraparallaxamount" => self.parallax_amount = data.number(),
            "cameraparallaxdelay" => self.parallax_delay = data.number(),
            "cameraparallaxmouseinfluence" => self.parallax_mouse = data.number(),
            "camerashake" => self.shake = data.flag(),
            "camerashakeamplitude" => self.shake_amplitude = data.number(),
            "camerashakeroughness" => self.shake_roughness = data.number(),
            "camerashakespeed" => self.shake_speed = data.number(),
            _ => {}
        }
    }

    pub fn get(&self, name: &str) -> Option<Data> {
        return Some(match name {
            "zoom" => Data::Number(self.zoom),
            "clearcolor" => color(self.clear?),
            "ambientcolor" => color(self.ambient),
            "skylightcolor" => color(self.skylight),
            "bloom" => Data::Flag(self.bloom),
            "bloomstrength" => Data::Number(self.bloom_strength),
            "bloomthreshold" => Data::Number(self.bloom_threshold),
            "bloomtint" => color(self.bloom_tint),
            "cameraparallax" => Data::Flag(self.parallax),
            "cameraparallaxamount" => Data::Number(self.parallax_amount),
            "cameraparallaxdelay" => Data::Number(self.parallax_delay),
            "cameraparallaxmouseinfluence" => Data::Number(self.parallax_mouse),
            "camerashake" => Data::Flag(self.shake),
            _ => return None,
        });
    }
}

struct Reader {
    drivers: Vec<Driver>,
}

impl Reader {
    fn watch(&mut self, object: Option<usize>, field: &Field, value: &Value) {
        let Some(map) = value.as_object() else {
            return;
        };
        let start = Data::read(value).unwrap_or(Data::Number(0.0));
        let start = if *field == Field::Text { Data::Text(value::text(value).unwrap_or_default()) } else { start };
        let mut add = |source: Source| {
            self.drivers.push(Driver { object, field: field.clone(), start: start.clone(), source });
        };
        if let Some(user) = map.get("user").and_then(user_binding) {
            add(Source::User(user));
        }
        if let Some(note) = map.get("animation")
            && let Some(animation) = Animation::parse(note)
        {
            let playing = !flag(&note["options"]["startpaused"], false);
            add(Source::Animation(Track { animation, clock: Clock { playing, ..Clock::default() } }));
        }
        if let Some(code) = map.get("script").and_then(Value::as_str) {
            let properties = map.get("scriptproperties").cloned().unwrap_or(Value::Null);
            add(Source::Script(Script { code: code.to_string(), properties }));
        }
    }

    fn general(&mut self, root: &Value) -> General {
        let general = &root["general"];
        for (name, value) in general.as_object().into_iter().flatten() {
            self.watch(None, &Field::General(name.clone()), value);
        }
        let projection = &general["orthogonalprojection"];
        let size = Vec2::new(number(&projection["width"], 0.0), number(&projection["height"], 0.0));
        let vector = |name: &str, fallback: Vec3| vec3(&general[name], fallback);
        let clear = flag(&general["clearenabled"], true).then(|| vector("clearcolor", Vec3::ZERO));
        let wind = flag(&general["windenabled"], false);
        return General {
            size: if size.min_element() >= 1.0 { size.min(Vec2::splat(16_384.0)) } else { DEFAULT_SIZE },
            zoom: number(&general["zoom"], 1.0),
            clear,
            ambient: vector("ambientcolor", Vec3::splat(0.2)),
            skylight: vector("skylightcolor", Vec3::splat(0.3)),
            hdr: flag(&general["hdr"], false),
            bloom: flag(&general["bloom"], false),
            bloom_strength: number(&general["bloomstrength"], 2.0),
            bloom_threshold: number(&general["bloomthreshold"], 0.65),
            bloom_tint: vector("bloomtint", Vec3::ONE),
            parallax: flag(&general["cameraparallax"], false),
            parallax_amount: number(&general["cameraparallaxamount"], 0.5),
            parallax_delay: number(&general["cameraparallaxdelay"], 0.1),
            parallax_mouse: number(&general["cameraparallaxmouseinfluence"], 0.5),
            shake: flag(&general["camerashake"], false),
            shake_amplitude: number(&general["camerashakeamplitude"], 0.5),
            shake_roughness: number(&general["camerashakeroughness"], 1.0),
            shake_speed: number(&general["camerashakespeed"], 3.0),
            fov: number(&general["perspectiveoverridefov"], number(&general["fov"], 50.0)).clamp(1.0, 170.0),
            gravity: vector("gravitydirection", Vec3::NEG_Y) * number(&general["gravitystrength"], 0.0),
            wind: if wind {
                vector("winddirection", Vec3::X) * number(&general["windstrength"], 0.0)
            } else {
                Vec3::ZERO
            },
        };
    }

    fn effects(&mut self, index: usize, value: &Value) -> Vec<EffectUse> {
        let mut effects = Vec::new();
        for effect in value.as_array().into_iter().flatten() {
            let Some(file) = effect.get("file").and_then(Value::as_str) else { continue };
            let position = effects.len();
            self.watch(Some(index), &Field::EffectVisible(position), &effect["visible"]);
            let passes: Vec<Value> = effect.get("passes").and_then(Value::as_array).cloned().unwrap_or_default();
            for (number, pass) in passes.iter().enumerate() {
                for (name, value) in pass["constantshadervalues"].as_object().into_iter().flatten() {
                    let field = Field::Constant { effect: position, pass: number, name: name.clone() };
                    self.watch(Some(index), &field, value);
                }
            }
            let constants = passes.iter().map(|pass| {
                let listed = pass["constantshadervalues"].as_object().into_iter().flatten();
                return listed.filter_map(|(name, value)| Some((name.clone(), Data::read(value)?))).collect();
            });
            effects.push(EffectUse {
                file: file.to_string(),
                name: effect.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                visible: flag(&effect["visible"], true),
                constants: constants.collect(),
                changed: false,
                passes,
            });
        }
        return effects;
    }

    fn animation_layers(&mut self, index: usize, value: &Value) -> Vec<AnimationLayer> {
        let mut layers = Vec::new();
        for layer in value.as_array().into_iter().flatten() {
            let position = layers.len();
            for name in ["rate", "blend", "visible"] {
                self.watch(Some(index), &Field::Motion(position, name.to_string()), &layer[name]);
            }
            layers.push(AnimationLayer {
                name: value::text(&layer["name"]).unwrap_or_default(),
                animation: value::identifier(&layer["animation"]).unwrap_or(0),
                clock: Clock { rate: number(&layer["rate"], 1.0), ..Clock::default() },
                reel: (30.0, 0.0),
                blend: number(&layer["blend"], 1.0),
                additive: flag(&layer["additive"], false),
                visible: flag(&layer["visible"], true),
            });
        }
        return layers;
    }

    fn content(&mut self, index: usize, object: &Value) -> Content {
        let blend_mode = value::identifier(&object["colorBlendMode"]).unwrap_or(0);
        if let Some(model) = object.get("image").and_then(Value::as_str) {
            let size = vec2(&object["size"], Vec2::ZERO);
            return Content::Image(Box::new(ImageObject {
                model: model.to_string(),
                size: Some(size).filter(|size| size.min_element() > 0.0),
                blend_mode,
                copy_background: flag(&object["copybackground"], false),
                instance: object.get("instance").filter(|instance| instance.is_object()).cloned(),
                layers: self.animation_layers(index, &object["animationlayers"]),
                film: Clock::default(),
                reel: (30.0, 0.0),
                passthrough: flag(&object["config"]["passthrough"], false),
                bones: Vec::new(),
                orders: Vec::new(),
            }));
        }
        if let Some(file) = object.get("particle").and_then(Value::as_str) {
            let change = &object["instanceoverride"];
            for (name, value) in change.as_object().into_iter().flatten() {
                self.watch(Some(index), &Field::Particle(name.clone()), value);
            }
            let tuning = Tuning::read(change);
            return Content::Particles(Box::new(ParticleObject { file: file.to_string(), tuning, playing: true }));
        }
        if object.get("text").is_some_and(|text| !text.is_null()) {
            self.watch(Some(index), &Field::Text, &object["text"]);
            self.watch(Some(index), &Field::PointSize, &object["pointsize"]);
            return Content::Text(Box::new(text_object(object, blend_mode)));
        }
        if let Some(files) = object.get("sound").and_then(Value::as_array) {
            self.watch(Some(index), &Field::Volume, &object["volume"]);
            return Content::Sound(SoundObject {
                files: files.iter().filter_map(Value::as_str).map(str::to_string).collect(),
                volume: number(&object["volume"], 1.0).clamp(0.0, 1.0),
                playlist: match object["playbackmode"].as_str().unwrap_or("loop") {
                    "random" => Playlist::Random,
                    "single" => Playlist::Single,
                    _ => Playlist::Loop,
                },
                pause: (number(&object["mintime"], 0.0), number(&object["maxtime"], 0.0)),
                playing: !flag(&object["startsilent"], false),
            });
        }
        if object.get("light").is_some_and(Value::is_string) {
            self.watch(Some(index), &Field::Intensity, &object["intensity"]);
            self.watch(Some(index), &Field::Radius, &object["radius"]);
            return Content::Light(LightObject {
                color: vec3(&object["color"], Vec3::ONE),
                intensity: number(&object["intensity"], 1.0),
                radius: number(&object["radius"], 1000.0),
                exponent: number(&object["exponent"], 1.0),
            });
        }
        return Content::Group;
    }

    fn object(&mut self, index: usize, object: &Value) -> Object {
        for (name, field) in [
            ("visible", Field::Visible),
            ("origin", Field::Origin),
            ("scale", Field::Scale),
            ("angles", Field::Angles),
            ("alpha", Field::Alpha),
            ("color", Field::Color),
            ("brightness", Field::Brightness),
            ("parallaxDepth", Field::Parallax),
        ] {
            self.watch(Some(index), &field, &object[name]);
        }
        let content = self.content(index, object);
        let list = object.get("dependencies").and_then(Value::as_array);
        return Object {
            id: value::identifier(&object["id"]).unwrap_or(-1),
            name: value::text(&object["name"]).unwrap_or_default(),
            parent: value::identifier(&object["parent"]),
            attachment: object.get("attachment").and_then(Value::as_str).map(str::to_string),
            origin: vec3(&object["origin"], Vec3::ZERO),
            scale: vec3(&object["scale"], Vec3::ONE),
            angles: vec3(&object["angles"], Vec3::ZERO),
            parallax: vec2(&object["parallaxDepth"], Vec2::ONE),
            visible: flag(&object["visible"], true),
            alpha: number(&object["alpha"], 1.0),
            color: vec3(&object["color"], Vec3::ONE),
            brightness: number(&object["brightness"], 1.0),
            alignment: value::text(&object["alignment"]).unwrap_or_else(|| "center".to_string()),
            perspective: flag(&object["perspective"], false),
            solid: flag(&object["solid"], true),
            size: vec2(&object["size"], Vec2::ZERO),
            dependencies: list.into_iter().flatten().filter_map(value::identifier).collect(),
            effects: self.effects(index, &object["effects"]),
            content,
        };
    }
}

fn user_binding(value: &Value) -> Option<UserBinding> {
    if let Some(name) = value.as_str() {
        return Some(UserBinding { name: name.to_string(), condition: None });
    }
    return Some(UserBinding {
        name: value.get("name")?.as_str()?.to_string(),
        condition: value.get("condition").and_then(|condition| {
            return condition.as_bool().map(|on| on.to_string()).or_else(|| value::text(condition));
        }),
    });
}

fn text_object(object: &Value, blend_mode: i64) -> TextObject {
    let word = |name: &str| object[name].as_str().unwrap_or("center").to_ascii_lowercase();
    let limit = |name: &str| flag(&object[name], false);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = number(&object["maxrows"], 1.0).clamp(1.0, 1000.0) as usize;
    return TextObject {
        font: object["font"].as_str().unwrap_or_default().to_string(),
        text: value::text(&object["text"]).unwrap_or_default(),
        point_size: number(&object["pointsize"], 32.0).clamp(1.0, 1000.0),
        horizontal: Horizontal::read(&word("horizontalalign")),
        vertical: Vertical::read(&word("verticalalign")),
        anchor: word("anchor"),
        spacing: vec2(&object["spacing"], Vec2::ZERO),
        max_width: limit("limitwidth").then(|| number(&object["maxwidth"], 500.0)),
        max_rows: limit("limitrows").then_some(rows),
        ellipsis: limit("limituseellipsis"),
        background: limit("opaquebackground")
            .then(|| vec3(&object["backgroundcolor"], Vec3::ZERO) * number(&object["backgroundbrightness"], 1.0)),
        padding: number(&object["padding"], 0.0).max(0.0),
        blend_mode,
    };
}

fn color(color: Vec3) -> Data {
    return Data::Vector(color.extend(0.0), 3);
}

fn pair(pair: Vec2) -> Data {
    return Data::Vector(pair.extend(0.0).extend(0.0), 2);
}

impl EffectUse {
    pub fn constant(&mut self, pass: usize, name: &str, data: &Data) {
        if self.constants.len() <= pass {
            self.constants.resize(pass + 1, BTreeMap::new());
        }
        if self.constants[pass].get(name) != Some(data) {
            self.constants[pass].insert(name.to_string(), data.clone());
            self.changed = true;
        }
    }
}

impl AnimationLayer {
    fn set(&mut self, name: &str, data: &Data) {
        match name {
            "blend" => self.blend = data.number(),
            "visible" => self.visible = data.flag(),
            "additive" => self.additive = data.flag(),
            _ => self.clock.set(name, data),
        }
    }

    fn get(&self, name: &str) -> Option<Data> {
        return match name {
            "name" => Some(Data::Text(self.name.clone())),
            "blend" => Some(Data::Number(self.blend)),
            "visible" => Some(Data::Flag(self.visible)),
            "additive" => Some(Data::Flag(self.additive)),
            _ => self.clock.get(name),
        };
    }
}

impl TextObject {
    fn set(&mut self, field: &Field, data: &Data) {
        match field {
            Field::Text => self.text = data.text(),
            Field::PointSize => self.point_size = data.number().clamp(1.0, 1000.0),
            Field::Font => self.font = data.text(),
            Field::HorizontalAlign => self.horizontal = Horizontal::read(&data.text()),
            Field::VerticalAlign => self.vertical = Vertical::read(&data.text()),
            _ => {}
        }
    }

    fn get(&self, field: &Field) -> Option<Data> {
        return match field {
            Field::Text => Some(Data::Text(self.text.clone())),
            Field::PointSize => Some(Data::Number(self.point_size)),
            Field::Font => Some(Data::Text(self.font.clone())),
            Field::HorizontalAlign => Some(Data::Text(self.horizontal.word().to_string())),
            Field::VerticalAlign => Some(Data::Text(self.vertical.word().to_string())),
            _ => None,
        };
    }
}

impl Object {
    pub fn set(&mut self, field: &Field, data: &Data) {
        match field {
            Field::Name => self.name = data.text(),
            Field::Visible => self.visible = data.flag(),
            Field::Origin => self.origin = data.vec3(),
            Field::Scale => self.scale = data.vec3(),
            Field::Angles => self.angles = data.vec3(),
            Field::Alpha => self.alpha = data.number(),
            Field::Color => self.color = data.vec3(),
            Field::Brightness => self.brightness = data.number(),
            Field::Parallax => self.parallax = data.vec2(),
            Field::Alignment => self.alignment = data.text(),
            Field::EffectVisible(effect) => {
                if let Some(effect) = self.effects.get_mut(*effect) {
                    effect.visible = data.flag();
                }
            }
            Field::Constant { effect, pass, name } => {
                if let Some(effect) = self.effects.get_mut(*effect) {
                    effect.constant(*pass, name, data);
                }
            }
            _ => {}
        }
        match (&mut self.content, field) {
            (Content::Text(text), field) => text.set(field, data),
            (Content::Sound(sound), Field::Volume) => sound.volume = data.number().clamp(0.0, 1.0),
            (Content::Sound(sound), Field::Playing) => sound.playing = data.flag(),
            (Content::Particles(particles), Field::Playing) => particles.playing = data.flag(),
            (Content::Particles(particles), Field::Particle(name)) => particles.tuning.set(name, data),
            (Content::Light(light), Field::Intensity) => light.intensity = data.number(),
            (Content::Light(light), Field::Radius) => light.radius = data.number(),
            (Content::Light(light), Field::Color) => light.color = data.vec3(),
            (Content::Image(image), Field::Film(name)) => image.film.set(name, data),
            (Content::Image(image), Field::Motion(index, name)) => {
                if let Some(layer) = image.layers.get_mut(*index) {
                    layer.set(name, data);
                }
            }
            _ => {}
        }
    }

    pub fn get(&self, field: &Field) -> Option<Data> {
        let inner = match (&self.content, field) {
            (Content::Text(text), field) => text.get(field),
            (Content::Sound(sound), Field::Volume) => Some(Data::Number(sound.volume)),
            (Content::Sound(sound), Field::Playing) => Some(Data::Flag(sound.playing)),
            (Content::Particles(particles), Field::Playing) => Some(Data::Flag(particles.playing)),
            (Content::Particles(particles), Field::Particle(name)) => particles.tuning.get(name),
            (Content::Light(light), Field::Intensity) => Some(Data::Number(light.intensity)),
            (Content::Light(light), Field::Radius) => Some(Data::Number(light.radius)),
            (Content::Light(light), Field::Color) => Some(color(light.color)),
            (Content::Image(image), Field::Film(name)) => image.film.get(name),
            (Content::Image(image), Field::Motion(index, name)) => image.layers.get(*index)?.get(name),
            _ => None,
        };
        return inner.or_else(|| {
            return Some(match field {
                Field::Name => Data::Text(self.name.clone()),
                Field::Visible => Data::Flag(self.visible),
                Field::Origin => color(self.origin),
                Field::Scale => color(self.scale),
                Field::Angles => color(self.angles),
                Field::Alpha => Data::Number(self.alpha),
                Field::Color => color(self.color),
                Field::Brightness => Data::Number(self.brightness),
                Field::Parallax => pair(self.parallax),
                Field::Alignment => Data::Text(self.alignment.clone()),
                Field::Size => pair(self.size),
                Field::EffectVisible(effect) => Data::Flag(self.effects.get(*effect)?.visible),
                Field::Constant { effect, pass, name } => {
                    self.effects.get(*effect)?.constants.get(*pass)?.get(name)?.clone()
                }
                _ => return None,
            });
        });
    }
}

impl Object {
    pub fn add_motion(&mut self, name: &str, config: &str) -> Option<usize> {
        let Content::Image(image) = &mut self.content else { return None };
        let config: Value = serde_json::from_str(config).unwrap_or(Value::Null);
        image.layers.push(AnimationLayer {
            name: name.to_string(),
            animation: 0,
            clock: Clock { rate: number(&config["rate"], 1.0), ..Clock::default() },
            reel: (30.0, 0.0),
            blend: number(&config["blend"], 1.0),
            additive: flag(&config["additive"], false),
            visible: flag(&config["visible"], true),
        });
        return Some(image.layers.len() - 1);
    }
}

impl Document {
    pub fn parse(root: &Value) -> Self {
        let mut reader = Reader { drivers: Vec::new() };
        let general = reader.general(root);
        let mut objects = Vec::new();
        for object in root["objects"].as_array().into_iter().flatten().take(MAX_OBJECTS) {
            let index = objects.len();
            let object = reader.object(index, object);
            objects.push(object);
        }
        let next = objects.len();
        let order = (0..next).collect();
        let last_id = objects.iter().map(|object| object.id).max().unwrap_or(0).max(0);
        let objects = Objects { live: objects.into_iter().enumerate().collect(), next, last_id, revision: 0 };
        return Self { general, objects, order, drivers: reader.drivers };
    }

    pub fn position(&self, id: i64) -> Option<usize> {
        return self.objects.entries().find(|(_, object)| object.id == id).map(|(index, _)| index);
    }

    pub fn create(&mut self, note: &Value) -> Option<usize> {
        let object = Reader { drivers: Vec::new() }.object(self.objects.next, note);
        return self.add(object);
    }

    pub fn add(&mut self, mut object: Object) -> Option<usize> {
        if self.objects.len() >= MAX_OBJECTS || i32::try_from(self.objects.next).is_err() {
            return None;
        }
        let index = self.objects.next;
        object.id = self.objects.last_id.checked_add(1)?;
        self.objects.last_id = object.id;
        self.objects.next += 1;
        self.objects.revision += 1;
        self.objects.live.insert(index, object);
        self.order.push(index);
        return Some(index);
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if self.objects.live.remove(&index).is_none() {
            return false;
        }
        // Driver indices are script handles. Drop their payloads without shifting other handles.
        for driver in self.drivers.iter_mut().filter(|driver| driver.object == Some(index)) {
            driver.source = Source::Retired;
            driver.field = Field::Visible;
            driver.start = Data::Flag(false);
        }
        self.objects.revision += 1;
        self.order.retain(|known| *known != index);
        return true;
    }

    pub fn sort(&mut self, index: usize, place: usize) -> bool {
        let Some(old) = self.order.iter().position(|known| *known == index) else { return false };
        self.order.remove(old);
        self.order.insert(place.min(self.order.len()), index);
        return true;
    }

    pub fn get(&self, object: Option<usize>, field: &Field) -> Option<Data> {
        return match (object, field) {
            (Some(index), field) => self.objects.get(index)?.get(field),
            (None, Field::General(name)) => self.general.get(name),
            (None, _) => None,
        };
    }

    pub fn set(&mut self, object: Option<usize>, field: &Field, data: &Data) {
        if !data.is_finite() {
            return;
        }
        match (object, field) {
            (Some(index), field) => {
                if let Some(object) = self.objects.get_mut(index) {
                    object.set(field, data);
                }
            }
            (None, Field::General(name)) => self.general.set(name, data),
            (None, _) => {}
        }
    }

    pub fn use_property(&mut self, name: &str, data: &Data) {
        let bound: Vec<(Option<usize>, Field, Data)> = self
            .drivers
            .iter()
            .filter_map(|driver| match &driver.source {
                Source::User(binding) if binding.name == name => {
                    Some((driver.object, driver.field.clone(), binding.apply(data)))
                }
                _ => None,
            })
            .collect();
        for (object, field, data) in bound {
            self.set(object, &field, &data);
        }
    }

    pub fn advance(&mut self, seconds: f32) {
        let mut moved = Vec::new();
        for driver in &mut self.drivers {
            if let Source::Animation(track) = &mut driver.source {
                track.clock.advance(seconds);
                let data = track.animation.at(track.clock.seconds, &driver.start);
                moved.push((driver.object, driver.field.clone(), data));
            }
        }
        for (object, field, data) in moved {
            self.set(object, &field, &data);
        }
        for object in self.objects.live.values_mut() {
            if let Content::Image(image) = &mut object.content {
                image.film.advance(seconds);
                image.layers.iter_mut().for_each(|layer| layer.clock.advance(seconds));
            }
        }
    }
}

impl UserBinding {
    fn apply(&self, data: &Data) -> Data {
        let Some(wanted) = &self.condition else { return data.clone() };
        let same = match data {
            Data::Flag(on) => *on == Data::Text(wanted.clone()).flag(),
            Data::Number(number) => wanted.trim().parse() == Ok(*number),
            other => other.text() == *wanted,
        };
        return Data::Flag(same);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn document() -> Document {
        return Document::parse(&json!({
            "general": {
                "orthogonalprojection": { "width": 1280, "height": 720 },
                "clearcolor": { "user": "back", "value": "0.1 0.2 0.3" },
                "bloom": true,
            },
            "objects": [
                {
                    "id": 5, "name": "sky", "image": "models/sky.json", "origin": "640 360 0", "size": "100 50",
                    "visible": { "user": { "name": "mode", "condition": "2" }, "value": false },
                    "effects": [{
                        "file": "effects/shake/effect.json", "visible": { "user": "shake", "value": true },
                        "passes": [{ "constantshadervalues": { "speed": { "script": "export function update(v) { return v; }", "value": 0.5 } } }],
                    }],
                    "animationlayers": [{ "animation": 7, "rate": 0.5 }],
                },
                { "id": "6", "text": { "value": "12:00", "script": "x" }, "pointsize": 20, "parent": 5, "limitwidth": true, "maxwidth": 300 },
                { "id": 7, "sound": ["a.mp3"], "volume": 0.4, "playbackmode": "single" },
                { "id": 8, "particle": "p.json", "instanceoverride": { "rate": { "user": "rate", "value": 2 } } },
                { "id": 9, "light": "lpoint", "radius": 10 },
                { "id": 10, "shape": "quad" },
            ],
        }));
    }

    #[test]
    fn every_kind_of_object_is_recognized() {
        let document = document();
        assert_eq!(document.general.size, Vec2::new(1280.0, 720.0));
        assert_eq!(document.general.clear, Some(Vec3::new(0.1, 0.2, 0.3)));
        let Content::Image(image) = &document.objects[0].content else { panic!("image") };
        assert_eq!((image.size, image.layers[0].animation), (Some(Vec2::new(100.0, 50.0)), 7));
        let Content::Text(text) = &document.objects[1].content else { panic!("text") };
        assert_eq!((text.text.as_str(), text.max_width, text.max_rows), ("12:00", Some(300.0), None));
        assert_eq!((document.objects[1].id, document.objects[1].parent), (6, Some(5)));
        assert!(matches!(&document.objects[2].content, Content::Sound(sound) if sound.playlist == Playlist::Single));
        assert!(matches!(&document.objects[3].content, Content::Particles(_)));
        assert!(matches!(&document.objects[4].content, Content::Light(_)));
        assert_eq!(document.objects[5].content, Content::Group);
        assert_eq!(document.position(8), Some(3));
    }

    #[test]
    fn bound_values_become_drivers() {
        let document = document();
        let fields: Vec<(Option<usize>, &Field)> =
            document.drivers.iter().map(|driver| (driver.object, &driver.field)).collect();
        let speed = Field::Constant { effect: 0, pass: 0, name: "speed".into() };
        assert_eq!(
            fields,
            [
                (None, &Field::General("clearcolor".into())),
                (Some(0), &Field::Visible),
                (Some(0), &Field::EffectVisible(0)),
                (Some(0), &speed),
                (Some(1), &Field::Text),
                (Some(3), &Field::Particle("rate".into())),
            ]
        );
        let Source::User(user) = &document.drivers[1].source else { panic!("user") };
        assert_eq!((user.name.as_str(), user.condition.as_deref()), ("mode", Some("2")));
        assert_eq!(document.drivers[4].start, Data::Text("12:00".into()));
    }

    #[test]
    fn user_values_reach_the_bound_fields() {
        let mut document = document();
        document.use_property("mode", &Data::Text("2".into()));
        assert!(document.objects[0].visible);
        document.use_property("mode", &Data::Number(1.0));
        assert!(!document.objects[0].visible);
        document.use_property("shake", &Data::Flag(false));
        document.use_property("rate", &Data::Number(5.0));
        document.use_property("back", &Data::Text("1".into()));
        assert!(!document.objects[0].effects[0].visible);
        let rate = Field::Particle("rate".into());
        assert_eq!(document.get(Some(3), &rate), Some(Data::Number(5.0)));
        assert_eq!(document.general.clear, Some(Vec3::ONE));
    }

    #[test]
    fn fields_can_be_read_back() {
        let mut document = document();
        for (index, name, data) in [
            (0, "origin", color(Vec3::new(1.0, 2.0, 3.0))),
            (0, "visible", Data::Flag(true)),
            (0, "parallaxDepth", pair(Vec2::splat(0.5))),
            (0, "alignment", Data::Text("left".into())),
            (1, "text", Data::Text("007".into())),
            (1, "horizontalalign", Data::Text("right".into())),
            (2, "volume", Data::Number(0.25)),
            (2, "playing", Data::Flag(false)),
            (4, "intensity", Data::Number(3.0)),
        ] {
            let field = Field::named(name).expect("field");
            assert_eq!(field.name(), name);
            document.set(Some(index), &field, &data);
            assert_eq!(document.get(Some(index), &field), Some(data), "{name}");
        }
        let speed = Field::Constant { effect: 0, pass: 0, name: "speed".into() };
        assert_eq!(document.get(Some(0), &speed), Some(Data::Number(0.5)));
        assert!(!document.objects[0].effects[0].changed);
        document.set(Some(0), &speed, &Data::Number(2.0));
        assert!(document.objects[0].effects[0].changed);
        document.set(Some(0), &Field::Motion(0, "blend".into()), &Data::Number(0.5));
        assert_eq!(document.get(Some(0), &Field::Motion(0, "rate".into())), Some(Data::Number(0.5)));
        assert_eq!(document.get(Some(0), &Field::Motion(7, "rate".into())), None);
        document.set(Some(99), &speed, &Data::Number(2.0));
    }

    #[test]
    fn layers_can_be_added_moved_and_removed() {
        let mut document = document();
        let added = document.create(&json!({ "image": "models/bar.json", "name": "bar" })).expect("layer");
        assert_eq!((added, document.objects[added].id, document.order.last()), (6, 11, Some(&6)));
        assert!(document.sort(added, 1));
        assert_eq!(document.order, [0, 6, 1, 2, 3, 4, 5]);
        assert!(document.remove(added) && !document.remove(added));
        assert_eq!(document.order.len(), 6);
        assert!(document.objects.get(added).is_none());
        let next = document.create(&json!({"name":"replacement"})).unwrap();
        assert_ne!(added, next);
        assert!(document.get(Some(added), &Field::Name).is_none());
        assert_eq!(document.objects.len(), 7);
    }

    #[test]
    fn animations_move_their_fields() {
        let mut document = Document::parse(&json!({ "objects": [{ "alpha": { "value": 1, "animation": {
            "c0": [{ "frame": 0, "value": 0 }, { "frame": 10, "value": 1 }],
            "options": { "fps": 10, "length": 10, "startpaused": true },
        } } }] }));
        document.advance(0.5);
        assert_eq!(document.objects[0].alpha.to_bits(), 0.0_f32.to_bits());
        let Source::Animation(track) = &mut document.drivers[0].source else { panic!("track") };
        track.clock.playing = true;
        document.advance(0.5);
        assert!((document.objects[0].alpha - 0.5).abs() < 1e-3);
    }

    #[test]
    fn an_empty_scene_still_has_a_size() {
        let document = Document::parse(&json!({}));
        assert_eq!(document.general.size, DEFAULT_SIZE);
        assert!(document.objects.is_empty() && document.drivers.is_empty());
    }

    #[test]
    fn general_settings_change_by_name() {
        let mut general = document().general;
        general.set("clearcolor", &Data::Number(1.0));
        general.set("bloomstrength", &Data::Number(3.0));
        general.set("unknown", &Data::Number(3.0));
        assert_eq!(general.clear, Some(Vec3::ONE));
        assert_eq!(general.get("bloomstrength"), Some(Data::Number(3.0)));
        assert_eq!(general.get("unknown"), None);
    }
}
