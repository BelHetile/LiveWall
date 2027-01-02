mod host;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::loader::{BuiltinLoader, BuiltinResolver};
use rquickjs::{Context, Ctx, Function, Module, Object, Persistent, Runtime, Value};

use crate::Error;
use crate::board::Board;
use crate::document::{Driver, Field, Source};
use crate::value::Data;

const MODULES: &str = include_str!("modules.js");
const WORLD: &str = concat!(
    "(host => {\n\"use strict\";\n",
    include_str!("math.js"),
    include_str!("dates.js"),
    include_str!("world.js"),
    "\nreturn world(host);\n})"
);
const MEMORY_LIMIT: usize = 192 << 20;
const STACK_LIMIT: usize = 512 << 10;
const START_LIMIT: Duration = Duration::from_secs(5);
const FRAME_LIMIT: Duration = Duration::from_millis(400);
const MAX_STRIKES: u32 = 3;
const FORGIVEN_AFTER: u32 = 300;
const PARTICLE_EFFECT: i32 = -2;

type Shared = Rc<RefCell<Board>>;
type Call = Persistent<Function<'static>>;

pub struct Scripts {
    frame: Call,
    renew: Call,
    context: Context,
    board: Shared,
    deadline: Rc<Cell<Instant>>,
    patience: Patience,
}

// Scripts that fail again and again are left out. A stumble now and then, as when the computer wakes up, is forgiven.
#[derive(Default)]
struct Patience {
    strikes: u32,
    calm: u32,
}

impl Patience {
    fn is_over(&self) -> bool {
        return self.strikes >= MAX_STRIKES;
    }

    fn judge(&mut self, failed: bool) {
        self.calm = if failed { 0 } else { self.calm + 1 };
        self.strikes += u32::from(failed);
        if self.calm >= FORGIVEN_AFTER {
            *self = Self::default();
        }
    }
}

struct Site {
    driver: usize,
    label: String,
    layer: i32,
    effect: i32,
    pass: i32,
    field: String,
    given: String,
    code: String,
}

fn number(index: Option<usize>) -> i32 {
    return index.and_then(|index| i32::try_from(index).ok()).unwrap_or(-1);
}

fn sites(board: &Board) -> Vec<Site> {
    let site = |(index, driver): (usize, &Driver)| {
        let Source::Script(script) = &driver.source else { return None };
        let (effect, pass) = match &driver.field {
            Field::EffectVisible(effect) => (number(Some(*effect)), -1),
            Field::Constant { effect, pass, .. } => (number(Some(*effect)), number(Some(*pass))),
            Field::Particle(_) => (PARTICLE_EFFECT, -1),
            _ => (-1, -1),
        };
        let name = match driver.object {
            Some(object) => board.document.objects.get(object)?.name.as_str(),
            None => "scene",
        };
        return Some(Site {
            driver: index,
            label: format!("{name}: {}", driver.field.name()),
            layer: number(driver.object),
            effect,
            pass,
            field: driver.field.name().to_string(),
            given: script.properties.to_string(),
            code: script.code.trim_start_matches('\u{feff}').to_string(),
        });
    };
    return board.document.drivers.iter().enumerate().filter_map(site).collect();
}

fn reason(ctx: &Ctx<'_>, error: &rquickjs::Error) -> String {
    if !error.is_exception() {
        return error.to_string();
    }
    let thrown = ctx.catch();
    let told = thrown.as_exception().map(|thrown| {
        let place = thrown.stack().unwrap_or_default().lines().next().unwrap_or_default().trim().to_string();
        return format!("{} {place}", thrown.message().unwrap_or_default()).trim().to_string();
    });
    return told.or_else(|| thrown.get().ok()).unwrap_or_else(|| "unknown failure".to_string());
}

fn load<'js>(ctx: &Ctx<'js>, site: &Site) -> rquickjs::Result<Object<'js>> {
    let name = format!("script{}", site.driver);
    let (module, done) = Module::declare(ctx.clone(), name, site.code.as_bytes())?.eval()?;
    done.finish::<Value<'js>>()?;
    return module.namespace();
}

fn users<'js>(ctx: &Ctx<'js>, list: &BTreeMap<String, Data>) -> rquickjs::Result<Object<'js>> {
    let object = Object::new(ctx.clone())?;
    for (name, data) in list {
        object.set(name.as_str(), data.clone())?;
    }
    return Ok(object);
}

fn begin<'js>(ctx: &Ctx<'js>, board: &Shared, properties: &BTreeMap<String, Data>) -> rquickjs::Result<(Call, Call)> {
    let make: Function<'js> = ctx.eval(WORLD)?;
    let world: Object<'js> = make.call((host::object(ctx, board)?,))?;
    let work = |name: &str| world.get::<_, Function<'js>>(name);
    let (begin, finish) = (work("begin")?, work("finish")?);
    let list = sites(&board.borrow());
    for site in &list {
        let place = [site.layer, site.effect, site.pass].to_vec();
        begin.call::<_, ()>((site.driver, &site.label, place, &site.field, &site.given))?;
        match load(ctx, site) {
            Ok(exports) => finish.call::<_, ()>((exports,))?,
            Err(error) => {
                let reason = reason(ctx, &error);
                board.borrow_mut().note(format!("the script of “{}” is left out: {reason}", site.label));
                finish.call::<_, ()>(())?;
            }
        }
    }
    work("start")?.call::<_, ()>((users(ctx, properties)?,))?;
    return Ok((Persistent::save(ctx, work("frame")?), Persistent::save(ctx, work("renew")?)));
}

impl Scripts {
    pub fn start(board: &Shared) -> Result<Option<Self>, Error> {
        let scripted = |driver: &Driver| matches!(driver.source, Source::Script(_));
        if !board.borrow().document.drivers.iter().any(scripted) {
            return Ok(None);
        }
        return Self::new(board).map(Some);
    }

    fn new(board: &Shared) -> Result<Self, Error> {
        let plain = |error: rquickjs::Error| Error::Script(error.to_string());
        let runtime = Runtime::new().map_err(plain)?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        runtime.set_max_stack_size(STACK_LIMIT);
        let deadline = Rc::new(Cell::new(Instant::now() + START_LIMIT));
        let limit = Rc::clone(&deadline);
        runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > limit.get())));
        let (mut resolver, mut loader) = (BuiltinResolver::default(), BuiltinLoader::default());
        for module in MODULES.split("//# ").skip(1) {
            let (name, code) = module.split_once('\n').unwrap_or((module, ""));
            resolver.add_module(name.trim());
            loader.add_module(name.trim(), code);
        }
        runtime.set_loader(resolver, loader);
        let context = Context::full(&runtime).map_err(plain)?;
        let properties = board.borrow().properties.clone();
        board.borrow_mut().changed.clear();
        let (frame, renew) = context.with(|ctx| {
            return begin(&ctx, board, &properties).map_err(|error| Error::Script(reason(&ctx, &error)));
        })?;
        return Ok(Self { frame, renew, context, board: Rc::clone(board), deadline, patience: Patience::default() });
    }

    pub fn frame(&mut self, daytime: f32) {
        if self.patience.is_over() {
            return;
        }
        let (values, hits, changed) = {
            let mut board = self.board.borrow_mut();
            let place = board.pointer_place().as_dvec2();
            let screen = board.screen.as_dvec2();
            let spot = board.pointer.as_dvec2() * screen;
            let pressed = f64::from(u8::from(board.pressed));
            let (step, clock) = (f64::from(board.step), board.clock);
            let size = [screen.x, screen.y];
            let values =
                vec![step, clock, f64::from(daytime), place.x, place.y, size[0], size[1], spot.x, spot.y, pressed];
            #[allow(clippy::cast_precision_loss)]
            let hit = |hit: &crate::board::Hit| [hit.object as f64, f64::from(hit.place.x), f64::from(hit.place.y)];
            let hits: Vec<f64> = board.hits.iter().flat_map(hit).collect();
            let changed: BTreeMap<String, Data> = std::mem::take(&mut board.changed)
                .into_iter()
                .filter_map(|name| Some((name.clone(), board.properties.get(&name)?.clone())))
                .collect();
            (values, hits, changed)
        };
        self.deadline.set(Instant::now() + FRAME_LIMIT);
        let failure = self.context.with(|ctx| {
            let work = || {
                if !changed.is_empty() {
                    self.renew.clone().restore(&ctx)?.call::<_, ()>((users(&ctx, &changed)?,))?;
                }
                return self.frame.clone().restore(&ctx)?.call::<_, ()>((values, hits));
            };
            let failure = work().err().map(|error| reason(&ctx, &error));
            return failure.or_else(|| ctx.drain_jobs().is_err().then(|| "a promise was rejected".to_string()));
        });
        self.patience.judge(failure.is_some());
        if let Some(reason) = failure {
            self.board.borrow_mut().note(format!("the scripts failed: {reason}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::document::{BoneNote, BoneOrder, Content, Document};

    fn board(root: &serde_json::Value) -> Shared {
        return Rc::new(RefCell::new(Board::new(Document::parse(root))));
    }

    #[allow(clippy::needless_pass_by_value)]
    fn scripted(code: &str, value: serde_json::Value) -> serde_json::Value {
        return json!({ "script": code, "value": value });
    }

    fn run(root: &serde_json::Value, frames: usize) -> Shared {
        let board = board(root);
        let mut scripts = Scripts::start(&board).expect("start").expect("scripts");
        for _ in 0..frames {
            board.borrow_mut().clock += 0.5;
            board.borrow_mut().step = 0.5;
            scripts.frame(0.25);
        }
        drop(scripts);
        return board;
    }

    fn text(board: &Shared, object: usize) -> String {
        return board.borrow().document.get(Some(object), &Field::Text).expect("text").text();
    }

    fn told(code: &str) -> String {
        let board = run(&json!({ "objects": [{ "text": scripted(code, json!("start")), "name": "note" }] }), 1);
        let notes = board.borrow().notes.join("; ");
        assert!(notes.is_empty(), "{notes}");
        return text(&board, 0);
    }

    #[test]
    fn rare_failures_are_forgiven_and_constant_ones_are_not() {
        let mut patience = Patience::default();
        for _ in 0..10 {
            patience.judge(true);
            patience.judge(true);
            assert!(!patience.is_over());
            (0..FORGIVEN_AFTER).for_each(|_| patience.judge(false));
        }
        for _ in 0..MAX_STRIKES {
            patience.judge(true);
            (0..FORGIVEN_AFTER / 2).for_each(|_| patience.judge(false));
        }
        assert!(patience.is_over());
    }

    #[test]
    fn seeded_text_layers_match_a_live_set_through_churn_and_each_interrupted_prefix() {
        use std::collections::VecDeque;
        let seed = std::env::var("LIVEWALL_QA_SEED").map_or(421_987_u32, |s| s.parse().expect("u32 seed"));
        eprintln!("LIVEWALL_QA_SEED={seed}");
        let js = "let seed=SEED, n=0, layers=[]; export function update(){
            seed=(Math.imul(seed,1664525)+1013904223)>>>0; n++;
            if (!layers.length || ((seed>>>31) && layers.length<12)) {
                layers.push(thisScene.createLayer({name:'t'+n,text:'note'}));
            } else { thisScene.destroyLayer(layers.shift()); }
            return String(layers.length);
        }"
        .replace("SEED", &seed.to_string());
        for stop in (0..=32).chain([3600]) {
            let b = board(&json!({"objects":[{"id":1,"name":"root","text":scripted(&js,json!("0"))}]}));
            let weak = Rc::downgrade(&b);
            let mut scripts = Scripts::start(&b).unwrap().unwrap();
            let mut expected = VecDeque::new();
            let mut state = seed;
            for step in 1..=stop {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if expected.is_empty() || (state >> 31 != 0 && expected.len() < 12) {
                    expected.push_back(format!("t{step}"));
                } else {
                    expected.pop_front();
                }
                b.borrow_mut().clock = f64::from(step);
                b.borrow_mut().step = 1.0;
                scripts.frame(0.25);
                let read = b.borrow();
                let actual = read.document.objects.iter().skip(1).map(|o| o.name.as_str());
                assert!(actual.eq(expected.iter().map(String::as_str)), "seed={seed}, step={step}, {:?}", read.notes);
                assert_eq!(text(&b, 0), expected.len().to_string());
                assert!(read.notes.is_empty());
            }
            drop(scripts);
            drop(b);
            assert!(weak.upgrade().is_none(), "board retained after interruption {stop}");
        }
    }

    #[test]
    fn scenes_without_scripts_need_no_engine() {
        assert!(Scripts::start(&board(&json!({ "objects": [{ "alpha": 1 }] }))).expect("start").is_none());
    }

    #[test]
    fn a_script_drives_the_property_it_is_bound_to() {
        let board = run(
            &json!({ "objects": [
                { "alpha": scripted("export function init(v) { return v / 2; } export function update(v) { return v + engine.frametime; }", json!(1)) },
                { "angles": scripted("export function update(v) { v.z += 90; return v; }", json!("0 0 0")) },
                { "origin": scripted("export function update() { return new Vec3(engine.runtime, 2); }", json!("0 0 0")) },
            ] }),
            2,
        );
        let board = board.borrow();
        let objects = &board.document.objects;
        assert!((objects[0].alpha - 1.5).abs() < 1e-5);
        assert!((objects[1].angles.z - std::f32::consts::PI).abs() < 1e-5, "degrees outside, radians inside");
        assert_eq!(objects[2].origin, glam::Vec3::new(1.0, 2.0, 0.0));
        assert!(board.notes.is_empty(), "{:?}", board.notes);
    }

    #[test]
    fn layers_and_effects_are_reachable() {
        let code = "export function init() {
            const other = thisScene.getLayer('other');
            other.visible = false;
            other.origin = other.origin.add(new Vec3(1, 2, 3)).multiply(2);
            other.text = 7;
            other.getEffect(0).visible = false;
            other.getEffect('glow').getMaterial(0).speed = 0.5;
            const bar = thisScene.createLayer({ image: 'models/bar.json', name: 'bar', angles: new Vec3(0, 0, 180) });
            thisScene.sortLayer(bar, 0);
            return [thisLayer.name, other.name, thisScene.getLayerIndex(other), bar.name, bar.angles.z,
                thisScene.getLayerCount(), thisScene.getLayer('none')].join(' ');
        }";
        let board = run(
            &json!({ "objects": [
                { "name": "own", "text": scripted(code, json!("")) },
                { "name": "other", "text": "a", "origin": "1 1 1", "effects": [
                    { "file": "e.json", "name": "glow", "passes": [{ "constantshadervalues": { "speed": 1 } }] },
                ] },
            ] }),
            1,
        );
        assert_eq!(text(&board, 0), "own other 2 bar 180 3 ");
        assert_eq!(text(&board, 1), "7");
        let board = board.borrow();
        let other = &board.document.objects[1];
        assert_eq!((other.visible, other.origin), (false, glam::Vec3::new(4.0, 6.0, 8.0)));
        assert!(!other.effects[0].visible);
        assert_eq!(other.effects[0].constants[0]["speed"], Data::Number(0.5));
        assert_eq!(board.document.order, [2, 0, 1]);
    }

    #[test]
    fn vectors_and_matrices_follow_the_usual_rules() {
        for (code, wanted) in [
            ("new Vec3(2).add(new Vec2(1, 1))", "3 3 2"),
            ("new Vec2('3 4').length()", "5"),
            ("new Vec3(1, 2, 3).cross(new Vec3(0, 0, 1))", "2 -1 0"),
            ("new Vec2(1, 0).rotate(90).round()", "0 1"),
            ("new Vec3(-1, 5, 2).mod(3)", "2 2 2"),
            ("new Vec3(0, 10, 20).mix(new Vec3(10), 0.5)", "5 10 15"),
            ("new Vec4(1, 2, 3).w", "0"),
            (
                "Mat4.compose(new Vec3(1, 2, 3), new Vec3(0, 0, 90), 2).transformPoint(new Vec3(1, 0, 0)).round()",
                "1 4 3",
            ),
            ("Mat4.fromEuler(10, 20, 30).extractEuler().round()", "10 20 30"),
            (
                "Mat4.compose(new Vec3(5, 6, 7), new Vec3(3), 2).multiply(Mat4.compose(new Vec3(5, 6, 7), new Vec3(3), 2).inverse()).equals(Mat4.identity())",
                "true",
            ),
            ("Mat3.compose(new Vec2(3, 4), 90, 2).decompose().rotation", "90"),
            ("Mat3.fromScale(3).determinant()", "9"),
        ] {
            assert_eq!(told(&format!("export function update() {{ return String({code}); }}")), wanted, "{code}");
        }
    }

    #[test]
    fn modules_and_dates_are_available() {
        let code =
            "import * as WEMath from 'WEMath'; import { hsv2rgb } from 'WEColor'; import * as WEVector from 'WEVector';
            export function update() {
                const day = new Date(2026, 0, 5, 15, 4, 9);
                return [WEMath.mix(1, 3, 0.5), hsv2rgb(new Vec3(0, 1, 1)), WEVector.angleVector2(180).round().x,
                    day.toLocaleDateString('en-US', { weekday: 'long', month: 'short', day: 'numeric' }),
                    day.toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', hour12: false })].join('|');
            }";
        assert_eq!(told(code), "2|1 0 0|-1|Monday, Jan 5|15:04");
    }

    #[test]
    fn script_properties_follow_the_user() {
        let root = json!({ "objects": [{ "text": {
            "value": "", "scriptproperties": { "size": 5, "speed": { "user": "speed", "value": 1 } },
            "script": "export var scriptProperties = createScriptProperties()
                .addSlider({ name: 'size', value: 1 }).addSlider({ name: 'speed', value: 2 }).addCheckbox({ name: 'on', value: true })
                .addCombo({ name: 'mode', options: [{ label: 'a', value: 'first' }] }).finish();
                let seen = [];
                export function applyUserProperties(changed) { seen.push(...Object.keys(changed)); }
                export function update() { const { size, speed, on, mode } = scriptProperties; return [size, speed, on, mode, seen].join(' '); }",
        } }] });
        let board = board(&root);
        board.borrow_mut().set_property("speed", &Data::Number(3.0));
        let mut scripts = Scripts::start(&board).expect("start").expect("scripts");
        scripts.frame(0.0);
        assert_eq!(text(&board, 0), "5 3 true first speed");
        board.borrow_mut().set_property("speed", &Data::Number(4.0));
        scripts.frame(0.0);
        assert_eq!(text(&board, 0), "5 4 true first speed,speed");
    }

    #[test]
    fn timers_animations_and_storage_work() {
        let code = "let steps = [];
            export function init() {
                engine.setTimeout(() => steps.push('once'), 600);
                const stop = engine.setInterval(() => { steps.push('tick'); if (steps.length > 3) stop(); }, 400);
                engine.animate(thisLayer, 'alpha', 0, 1, { seconds: 1, onComplete: () => steps.push('done') });
                localStorage.set('place', { x: 5 });
                steps.push(localStorage.get('place').x, localStorage.get('gone') === undefined);
            }
            export function update() { return steps.join(' '); }";
        let board = run(&json!({ "objects": [{ "text": scripted(code, json!("")), "alpha": 1 }] }), 4);
        assert_eq!(text(&board, 0), "5 true tick once tick done");
        assert!((board.borrow().document.objects[0].alpha - 1.0).abs() < 1e-6);
    }

    #[test]
    fn bones_are_read_turned_and_pushed() {
        let code = "export function update() {
            thisLayer.setLocalBoneAngles('hand', new Vec3(0, 0, Math.PI / 2));
            thisLayer.applyBonePhysicsImpulse('hand', new Vec3(1, 2, 0), new Vec3(0, 0, 45));
            thisLayer.resetBonePhysicsSimulation(0);
            thisLayer.text = 0;
            return [thisLayer.getBoneCount(), thisLayer.getBoneIndex('hand'), thisLayer.getBoneParentIndex(1), thisLayer.getBoneIndex('none'),
                thisLayer.getLocalBoneOrigin('hand'), thisLayer.getLocalBoneAngles('hand').z.toFixed(3), thisLayer.getBoneTransform(1).translation()].join('|');
        }";
        let board = board(&json!({ "objects": [
            { "name": "note", "text": scripted(&code.replace("thisLayer", "thisScene.getLayer('doll')").replace("thisScene.getLayer('doll').text = 0;", ""), json!("")) },
            { "name": "doll", "image": "models/doll.json" },
        ] }));
        let place = glam::Mat4::from_translation(glam::Vec3::new(3.0, 4.0, 0.0));
        let bone = |name: &str, parent| BoneNote { name: name.into(), parent, local: place, placed: place };
        if let Content::Image(image) = &mut board.borrow_mut().document.objects[1].content {
            image.bones = vec![bone("arm", None), bone("hand", Some(0))];
        }
        let mut scripts = Scripts::start(&board).expect("start").expect("scripts");
        scripts.frame(0.0);
        assert_eq!(text(&board, 0), "2|1|0|-1|3 4 0|1.571|3 4 0", "{:?}", board.borrow().notes);
        let board = board.borrow();
        let Content::Image(image) = &board.document.objects[1].content else { panic!("an image") };
        assert!(matches!(image.orders[0], (1, BoneOrder::Local(_))));
        assert_eq!(image.orders[1], (1, BoneOrder::Push { along: glam::Vec3::new(1.0, 2.0, 0.0), spin: 45.0 }));
        assert_eq!(image.orders[2], (0, BoneOrder::Reset));
    }

    #[test]
    fn scripts_hear_the_sound() {
        let code = "const heard = engine.registerAudioBuffers(16);
            export function update() { return [heard.left[1], heard.right[1], heard.average[1], heard.left.length].join(' '); }";
        let board = board(&json!({ "objects": [{ "text": scripted(code, json!("")) }] }));
        let mut scripts = Scripts::start(&board).expect("start").expect("scripts");
        assert!(board.borrow().listens);
        board.borrow_mut().levels.0[6] = 0.5;
        scripts.frame(0.0);
        assert_eq!(text(&board, 0), "0.5 0 0.25 16");
    }

    #[test]
    fn media_events_report_silence() {
        let code = "let heard = [];
            export function mediaPlaybackChanged(event) { heard.push(event.state === MediaPlaybackEvent.PLAYBACK_STOPPED); }
            export function mediaThumbnailChanged(event) { thisObject.visible = event.hasThumbnail; }
            export function update() { return heard.join(' '); }";
        let board = run(&json!({ "objects": [{ "text": scripted(code, json!("Song")) }] }), 1);
        assert_eq!(text(&board, 0), "true");
        assert!(!board.borrow().document.objects[0].visible);
    }

    #[test]
    fn paused_animations_start_on_request() {
        let root = json!({ "objects": [{
            "text": scripted("export function init() { thisLayer.getAnimation('alpha').play(); }", json!("")),
            "alpha": { "value": 1, "animation": {
                "c0": [{ "frame": 0, "value": 0 }, { "frame": 30, "value": 1 }], "options": { "fps": 30, "length": 30, "startpaused": true },
            } },
        }] });
        let board = run(&root, 1);
        board.borrow_mut().document.advance(0.5);
        assert!((board.borrow().document.objects[0].alpha - 0.5).abs() < 0.05);
    }

    #[test]
    fn the_cursor_is_announced_to_watched_layers() {
        let code = "let seen = [];
            export function cursorEnter() { seen.push('enter'); }
            export function cursorDown(event) { seen.push('down' + event.localPosition.x); }
            export function cursorClick() { seen.push('click'); }
            export function cursorLeave() { seen.push('leave'); }
            export function update() { return seen.join(' '); }";
        let board = board(&json!({ "objects": [{ "text": scripted(code, json!("")) }] }));
        let mut scripts = Scripts::start(&board).expect("start").expect("scripts");
        assert!(board.borrow().watched.contains(&0));
        let hit = crate::board::Hit { object: 0, place: glam::Vec3::new(3.0, 0.0, 0.0) };
        for (hits, pressed) in
            [(vec![], false), (vec![hit], false), (vec![hit], true), (vec![hit], false), (vec![], false)]
        {
            board.borrow_mut().hits = hits;
            board.borrow_mut().pressed = pressed;
            scripts.frame(0.0);
        }
        assert_eq!(text(&board, 0), "enter down3 click leave");
    }

    #[test]
    fn broken_scripts_are_reported_and_the_rest_goes_on() {
        let board = run(
            &json!({ "objects": [
                { "name": "bad", "text": scripted("export function update( {", json!("kept")) },
                { "name": "worse", "text": scripted("export function update() { return missing.value; }", json!("kept")) },
                { "name": "good", "text": scripted("export function update() { return 'fine'; }", json!("")) },
            ] }),
            3,
        );
        assert_eq!([text(&board, 0), text(&board, 1), text(&board, 2)], ["kept", "kept", "fine"]);
        let notes = board.borrow().notes.clone();
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("bad: text") && notes[1].contains("missing"), "{notes:?}");
    }

    #[test]
    fn endless_scripts_are_stopped() {
        let started = Instant::now();
        let board = run(
            &json!({ "objects": [{ "text": scripted("export function update() { for (;;) {} }", json!("")) }] }),
            10,
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!board.borrow().notes.is_empty());
    }
}
