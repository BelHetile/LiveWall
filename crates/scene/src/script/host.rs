use std::rc::Rc;

use glam::Mat4;
use rquickjs::{Ctx, FromJs, Function, IntoJs, Object, Value};

use crate::board::Board;
use crate::document::{BoneNote, BoneOrder, Clock, Content, Document, Field, ImageObject, Object as Layer, Source};
use crate::script::Shared;
use crate::value::Data;

const AXES: [&str; 4] = ["x", "y", "z", "w"];
const LARGEST_TEXT: usize = 100_000;

impl<'js> IntoJs<'js> for Data {
    fn into_js(self, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
        return match self {
            Self::Flag(on) => on.into_js(ctx),
            Self::Number(number) => tidy(number).into_js(ctx),
            Self::Vector(vector, size) => {
                let list: Vec<f64> = vector.to_array()[..size].iter().map(|number| tidy(*number)).collect();
                list.into_js(ctx)
            }
            Self::Text(text) => text.into_js(ctx),
        };
    }
}

impl<'js> FromJs<'js> for Data {
    #[allow(clippy::cast_possible_truncation)]
    fn from_js(_: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Self> {
        if let Some(on) = value.as_bool() {
            return Ok(Self::Flag(on));
        }
        if let Some(number) = value.as_number() {
            return Ok(Self::Number(number as f32));
        }
        if let Some(text) = value.as_string() {
            return Ok(Self::Text(text.to_string()?.chars().take(LARGEST_TEXT).collect()));
        }
        if let Some(array) = value.as_array() {
            let list: Vec<f32> =
                array.iter::<f64>().take(4).filter_map(Result::ok).map(|number| number as f32).collect();
            return Ok(Self::from_numbers(&list));
        }
        if let Some(object) = value.as_object() {
            let list: Vec<f32> =
                AXES.iter().map_while(|axis| object.get::<_, f64>(*axis).ok()).map(|number| number as f32).collect();
            return Ok(Self::from_numbers(&list));
        }
        return Ok(Self::Number(0.0));
    }
}

#[allow(clippy::cast_possible_truncation)]
fn tidy(number: f32) -> f64 {
    let short = f64::from(number);
    return number.to_string().parse().unwrap_or(short);
}

fn at(index: i32) -> Option<usize> {
    return usize::try_from(index).ok();
}

fn number(index: Option<usize>) -> i32 {
    return super::number(index);
}

fn count(length: usize) -> i32 {
    return i32::try_from(length).unwrap_or(i32::MAX);
}

fn layer(document: &Document, index: i32) -> Option<&Layer> {
    return document.objects.get(at(index)?);
}

fn named<'a>(names: impl Iterator<Item = &'a str>, wanted: &Data) -> i32 {
    let names: Vec<&str> = names.collect();
    let place = match wanted {
        Data::Text(name) => names.iter().position(|known| known == name).or_else(|| name.parse().ok()),
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        other => Some(other.number()).filter(|number| *number >= 0.0).map(|number| number as usize),
    };
    return number(place.filter(|place| *place < names.len()));
}

fn clock(document: &mut Document, index: i32) -> Option<&mut Clock> {
    return match &mut document.drivers.get_mut(at(index)?)?.source {
        Source::Animation(track) => Some(&mut track.clock),
        _ => None,
    };
}

fn motion(index: i32, name: &str) -> Field {
    return at(index).map_or_else(|| Field::Film(name.to_string()), |index| Field::Motion(index, name.to_string()));
}

fn find_track(document: &Document, object: i32, effect: i32, name: &str) -> i32 {
    return number(document.drivers.iter().position(|driver| {
        let place = match &driver.field {
            Field::EffectVisible(effect) | Field::Constant { effect, .. } => number(Some(*effect)),
            _ => -1,
        };
        let same = object < 0 || number(driver.object) == object;
        let Source::Animation(track) = &driver.source else { return false };
        return same
            && (effect < 0 || place == effect)
            && (driver.field.name() == name || track.animation.name == name);
    }));
}

fn create(board: &mut Board, note: &str, workshop: &str) -> i32 {
    let mut note = match serde_json::from_str(note) {
        Ok(serde_json::Value::String(file)) => {
            let kind = if file.contains("particles/") { "particle" } else { "image" };
            let name = file.rsplit('/').next().unwrap_or_default().trim_end_matches(".json").to_string();
            serde_json::json!({ kind: file, "name": name })
        }
        Ok(note) => note,
        Err(_) => return -1,
    };
    for key in ["image", "particle", "font"] {
        if let Some(name) = note.get(key).and_then(serde_json::Value::as_str) {
            note[key] = board.locate(name, workshop).into();
        }
    }
    return number(board.document.create(&note));
}

fn duplicate(document: &mut Document, index: i32) -> i32 {
    let Some(copy) = layer(document, index).cloned() else { return -1 };
    return number(document.add(copy));
}

fn set_parent(document: &mut Document, index: i32, parent: i32, attachment: &str) {
    let above = layer(document, parent).map(|object| object.id);
    if let Some(object) = at(index).and_then(|index| document.objects.get_mut(index)) {
        object.parent = above;
        object.attachment = Some(attachment.to_string()).filter(|name| !name.is_empty());
    }
}

fn bones(document: &Document, index: i32) -> &[BoneNote] {
    return match layer(document, index).map(|layer| &layer.content) {
        Some(Content::Image(image)) => &image.bones,
        _ => &[],
    };
}

fn picture(document: &mut Document, index: i32) -> Option<&mut ImageObject> {
    return match &mut document.objects.get_mut(at(index)?)?.content {
        Content::Image(image) => Some(image),
        _ => None,
    };
}

fn order(document: &mut Document, index: i32, bone: i32, order: BoneOrder) {
    if let (Some(image), Some(bone)) = (picture(document, index), at(bone)) {
        image.orders.push((bone, order));
    }
}

macro_rules! bind {
    ($object:ident, $ctx:ident, $shared:ident, $($name:ident($board:ident $(, $argument:ident: $kind:ty)*) $body:expr;)*) => {
        $({
            let shared = Rc::clone($shared);
            let work = move |$($argument: $kind),*| {
                #[allow(unused_mut)]
                let mut $board = shared.borrow_mut();
                return $body;
            };
            $object.set(stringify!($name), Function::new($ctx.clone(), work)?)?;
        })*
    };
}

#[allow(clippy::too_many_lines, clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn object<'js>(ctx: &Ctx<'js>, shared: &Shared) -> rquickjs::Result<Object<'js>> {
    let object = Object::new(ctx.clone())?;
    bind! { object, ctx, shared,
        value(board, driver: i32) {
            let driver = at(driver).and_then(|driver| board.document.drivers.get(driver));
            driver.map(|driver| board.document.get(driver.object, &driver.field).unwrap_or_else(|| driver.start.clone()))
        };
        give(board, driver: i32, value: Data) {
            let place = at(driver).and_then(|driver| board.document.drivers.get(driver));
            if let Some((object, field)) = place.map(|driver| (driver.object, driver.field.clone())) {
                board.document.set(object, &field, &value);
            }
        };
        get(board, index: i32, name: String) {
            Field::named(&name).and_then(|field| board.document.get(Some(at(index)?), &field))
        };
        set(board, index: i32, name: String, value: Data) {
            if let (Some(index), Some(field)) = (at(index), Field::named(&name)) {
                board.document.set(Some(index), &field, &value);
            }
        };
        general(board, name: String) board.document.general.get(&name);
        setGeneral(board, name: String, value: Data) board.document.general.set(&name, &value);
        particle(board, index: i32, name: String) {
            at(index).and_then(|index| board.document.get(Some(index), &Field::Particle(name)))
        };
        setParticle(board, index: i32, name: String, value: Data) {
            board.document.set(at(index), &Field::Particle(name), &value);
        };
        constant(board, index: i32, effect: i32, pass: i32, name: String) {
            let field = at(effect).zip(at(pass)).map(|(effect, pass)| Field::Constant { effect, pass, name });
            at(index).zip(field).and_then(|(index, field)| board.document.get(Some(index), &field))
        };
        setConstant(board, index: i32, effect: i32, pass: i32, name: String, value: Data) {
            if let Some((effect, pass)) = at(effect).zip(at(pass)) {
                board.document.set(at(index), &Field::Constant { effect, pass, name }, &value);
            }
        };
        effect(board, index: i32, effect: i32) {
            let field = at(effect).map(Field::EffectVisible);
            field.and_then(|field| board.document.get(Some(at(index)?), &field)).is_some_and(|on| on.flag())
        };
        setEffect(board, index: i32, effect: i32, on: bool) {
            if let Some(effect) = at(effect) {
                board.document.set(at(index), &Field::EffectVisible(effect), &Data::Flag(on));
            }
        };
        effectName(board, index: i32, effect: i32) {
            layer(&board.document, index).and_then(|layer| Some(layer.effects.get(at(effect)?)?.name.clone()))
        };
        effectCount(board, index: i32) layer(&board.document, index).map_or(0, |layer| count(layer.effects.len()));
        findEffect(board, index: i32, name: Data) {
            let effects = layer(&board.document, index).map(|layer| &layer.effects[..]).unwrap_or_default();
            named(effects.iter().map(|effect| effect.name.as_str()), &name)
        };
        passes(board, index: i32, effect: i32) {
            let passes = layer(&board.document, index).and_then(|layer| Some(layer.effects.get(at(effect)?)?.passes.len()));
            passes.map_or(0, count)
        };
        motion(board, index: i32, place: i32, name: String) {
            at(index).and_then(|index| board.document.get(Some(index), &motion(place, &name)))
        };
        setMotion(board, index: i32, place: i32, name: String, value: Data) {
            board.document.set(at(index), &motion(place, &name), &value);
        };
        motionCount(board, index: i32) {
            let layers = layer(&board.document, index).map(|layer| match &layer.content {
                Content::Image(image) => image.layers.len(),
                _ => 0,
            });
            layers.map_or(0, count)
        };
        findMotion(board, index: i32, name: Data) {
            let Some(Content::Image(image)) = layer(&board.document, index).map(|layer| &layer.content) else { return -1 };
            named(image.layers.iter().map(|layer| layer.name.as_str()), &name)
        };
        addMotion(board, index: i32, name: String, config: String) {
            let object = at(index).and_then(|index| board.document.objects.get_mut(index));
            object.map_or(-1, |object| number(object.add_motion(&name, &config)))
        };
        bones(board, index: i32) count(bones(&board.document, index).len());
        findBone(board, index: i32, name: Data) {
            named(bones(&board.document, index).iter().map(|bone| bone.name.as_str()), &name)
        };
        boneParent(board, index: i32, bone: i32) {
            at(bone).and_then(|bone| bones(&board.document, index).get(bone)).map_or(-1, |bone| number(bone.parent))
        };
        bone(board, index: i32, bone: i32, local: bool) {
            let bone = at(bone).and_then(|bone| bones(&board.document, index).get(bone));
            let matrix = bone.map_or(Mat4::IDENTITY, |bone| if local { bone.local } else { bone.placed });
            matrix.to_cols_array().map(f64::from).to_vec()
        };
        setBone(board, index: i32, bone: i32, local: bool, cells: Vec<f64>) {
            let cells: Vec<f32> = cells.iter().map(|cell| *cell as f32).collect();
            let matrix = <[f32; 16]>::try_from(cells).map(|cells| Mat4::from_cols_array(&cells));
            if let Some(matrix) = matrix.ok().filter(Mat4::is_finite) {
                let wanted = if local { BoneOrder::Local(matrix) } else { BoneOrder::Placed(matrix) };
                order(&mut board.document, index, bone, wanted);
                if let Some(note) = picture(&mut board.document, index).zip(at(bone)).and_then(|(image, bone)| image.bones.get_mut(bone)) {
                    *(if local { &mut note.local } else { &mut note.placed }) = matrix;
                }
            }
        };
        pushBone(board, index: i32, bone: i32, along: Data, spin: Data) {
            let (along, spin) = (along.vector().truncate(), spin.vector().z);
            order(&mut board.document, index, bone, BoneOrder::Push { along, spin });
        };
        resetBone(board, index: i32, bone: i32) order(&mut board.document, index, bone, BoneOrder::Reset);
        reel(board, index: i32, place: i32) {
            let Some(Content::Image(image)) = layer(&board.document, index).map(|layer| &layer.content) else {
                return vec![30.0, 0.0];
            };
            let reel = match at(place) {
                Some(place) => image.layers.get(place).map(|layer| layer.reel),
                None => Some(image.reel),
            };
            let (rate, length) = reel.unwrap_or((30.0, 0.0));
            vec![f64::from(rate), f64::from(length)]
        };
        track(board, index: i32) {
            let driver = at(index).and_then(|index| board.document.drivers.get(index));
            let Some(Source::Animation(track)) = driver.map(|driver| &driver.source) else {
                return vec![Data::Number(30.0), Data::Number(0.0), Data::Text(String::new())];
            };
            let animation = &track.animation;
            vec![Data::Number(animation.rate), Data::Number(animation.length), Data::Text(animation.name.clone())]
        };
        findTrack(board, index: i32, effect: i32, name: String) find_track(&board.document, index, effect, &name);
        playback(board, index: i32, name: String) clock(&mut board.document, index).and_then(|clock| clock.get(&name));
        setPlayback(board, index: i32, name: String, value: Data) {
            if let Some(clock) = clock(&mut board.document, index) {
                clock.set(&name, &value);
            }
        };
        identity(board, index: i32) layer(&board.document, index).map_or(-1.0, |layer| layer.id as f64);
        parent(board, index: i32) {
            let parent = layer(&board.document, index).and_then(|layer| layer.parent);
            number(parent.and_then(|id| board.document.position(id)))
        };
        children(board, index: i32) {
            let id = layer(&board.document, index).map(|layer| layer.id);
            let own = |index: &usize| id.is_some() && board.document.objects[*index].parent == id;
            board.document.order.iter().filter(|index| own(index)).map(|index| number(Some(*index))).collect::<Vec<i32>>()
        };
        setParent(board, index: i32, parent: i32, attachment: String) {
            set_parent(&mut board.document, index, parent, &attachment);
        };
        nth(board, place: i32) number(at(place).and_then(|place| board.document.order.get(place).copied()));
        find(board, name: String) {
            let document = &board.document;
            number(document.order.iter().copied().find(|index| document.objects[*index].name == name))
        };
        known(board, id: f64) number(board.document.position(id as i64));
        place(board, index: i32) {
            number(at(index).and_then(|index| board.document.order.iter().position(|known| *known == index)))
        };
        count(board) count(board.document.order.len());
        sort(board, index: i32, place: f64) {
            #[allow(clippy::cast_sign_loss)]
            let place = place.clamp(0.0, 1e6) as usize;
            at(index).is_some_and(|index| board.document.sort(index, place))
        };
        destroy(board, index: i32) {
            at(index).is_some_and(|index| {
                board.watched.remove(&index);
                board.hits.retain(|hit| hit.object != index);
                board.document.remove(index)
            })
        };
        create(board, note: String, workshop: String) create(&mut board, &note, &workshop);
        duplicate(board, index: i32) duplicate(&mut board.document, index);
        canvas(board) {
            let size = board.document.general.size;
            vec![f64::from(size.x), f64::from(size.y)]
        };
        remember(board, key: String, text: String) board.remember(key, text);
        recall(board, key: String) board.memory.get(&key).cloned();
        forget(board, key: String) {
            let known = if key.is_empty() { !board.memory.is_empty() } else { board.memory.contains_key(&key) };
            board.memory.retain(|name, _| !key.is_empty() && *name != key);
            known
        };
        watch(board, index: i32) {
            if let Some(index) = at(index).filter(|index| board.document.objects.get(*index).is_some()) {
                board.watched.insert(index);
            }
        };
        listen(board, on: bool) board.listens = on;
        heard(board) board.levels.0.to_vec();
        note(board, text: String) board.note(text);
    }
    return Ok(object);
}
