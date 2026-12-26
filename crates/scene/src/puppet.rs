use glam::{EulerRot, Mat4, Quat, Vec2, Vec3, Vec4};

use crate::Error;
use crate::document::{AnimationLayer, BoneNote, BoneOrder};
use crate::reader::Reader;
use crate::sway::{Air, Rules, Sway};

const POSITION: u32 = 1;
const NORMAL: u32 = 1 << 1;
const TANGENT: u32 = 1 << 2;
const UV: u32 = 1 << 3;
const SKIN: u32 = 3 << 23;

const MAX_BONES: usize = 1024;
const MAX_CLIPS: usize = 4096;
const MAX_ANCHORS: usize = 4096;
const MAX_RATE: f32 = 100_000.0;
const MESH_SEARCH: usize = 16;
const FRAME_SIZE: usize = 36;
const MATRIX_SIZE: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vertex {
    pub place: Vec3,
    pub uv: Vec2,
    pub bones: [u32; 4],
    pub weights: Vec4,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pose {
    place: Vec3,
    turn: Quat,
    scale: Vec3,
}

#[derive(Debug, Clone, PartialEq)]
struct Bone {
    name: String,
    parent: Option<usize>,
    rest: Pose,
    unbind: Mat4,
    drawn: Vec3,
    rules: Option<Rules>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Repeat {
    Loop,
    Mirror,
    Single,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub id: i64,
    pub name: String,
    pub rate: f32,
    pub length: f32,
    repeat: Repeat,
    tracks: Vec<Vec<Pose>>,
}

#[derive(Debug, Clone, PartialEq)]
struct Anchor {
    name: String,
    bone: usize,
    matrix: Mat4,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Puppet {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub clips: Vec<Clip>,
    bones: Vec<Bone>,
    anchors: Vec<Anchor>,
}

impl Pose {
    fn new(matrix: &Mat4) -> Self {
        let (scale, turn, place) = matrix.to_scale_rotation_translation();
        return Self { place, turn: if turn.is_finite() { turn } else { Quat::IDENTITY }, scale };
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, Error> {
        let place = Vec3::from_array(reader.floats()?);
        let [x, y, z] = reader.floats()?;
        let scale = Vec3::from_array(reader.floats()?);
        return Ok(Self { place, turn: Quat::from_euler(EulerRot::ZYX, z, y, x), scale });
    }

    fn matrix(&self) -> Mat4 {
        return Mat4::from_scale_rotation_translation(self.scale, self.turn, self.place);
    }

    fn toward(&self, other: &Self, part: f32) -> Self {
        return Self {
            place: self.place.lerp(other.place, part),
            turn: self.turn.slerp(other.turn, part),
            scale: self.scale.lerp(other.scale, part),
        };
    }

    fn plus(&self, rest: &Self, other: &Self, part: f32) -> Self {
        let turned = Quat::IDENTITY.slerp(rest.turn.inverse() * other.turn, part);
        return Self {
            place: self.place + (other.place - rest.place) * part,
            turn: self.turn * turned,
            scale: self.scale + (other.scale - rest.scale) * part,
        };
    }
}

fn stride(format: u32) -> Option<usize> {
    let whole = POSITION | UV;
    if format & whole != whole || format & !(whole | NORMAL | TANGENT | SKIN) != 0 {
        return None;
    }
    let parts = [(POSITION, 12), (NORMAL, 12), (TANGENT, 16), (UV, 8), (SKIN, 32)];
    return Some(parts.iter().filter(|(part, _)| format & part != 0).map(|(_, size)| size).sum());
}

impl Vertex {
    fn read(reader: &mut Reader<'_>, format: u32) -> Result<Self, Error> {
        let mut vertex = Self { place: Vec3::from_array(reader.floats()?), ..Self::default() };
        reader.take(if format & NORMAL == 0 { 0 } else { 12 } + if format & TANGENT == 0 { 0 } else { 16 })?;
        if format & SKIN != 0 {
            for bone in &mut vertex.bones {
                *bone = reader.u32()?;
            }
            vertex.weights = Vec4::from_array(reader.floats()?);
        }
        vertex.uv = Vec2::from_array(reader.floats()?);
        return Ok(vertex);
    }
}

fn mesh(reader: &mut Reader<'_>, format: u32) -> Result<(Vec<Vertex>, Vec<u32>), Error> {
    let size = reader.size()?;
    let stride = stride(format).filter(|stride| size > 0 && size % stride == 0);
    let stride = stride.ok_or(Error::Format("unknown puppet vertices"))?;
    let mut inner = Reader::new(reader.take(size)?);
    let size = reader.size()?;
    if size % 6 != 0 {
        return Err(Error::Format("unknown puppet triangles"));
    }
    let list = reader.take(size)?;
    let vertices: Vec<Vertex> =
        (0..inner.rest() / stride).map(|_| Vertex::read(&mut inner, format)).collect::<Result<_, _>>()?;
    let indices: Vec<u32> =
        list.chunks_exact(2).map(|pair| u32::from(u16::from_le_bytes([pair[0], pair[1]]))).collect();
    if indices.iter().any(|index| *index as usize >= vertices.len()) {
        return Err(Error::Format("the puppet names a missing vertex"));
    }
    return Ok((vertices, indices));
}

fn find_mesh(reader: &mut Reader<'_>, format: u32) -> Result<(Vec<Vertex>, Vec<u32>), Error> {
    let start = reader.position();
    if let Ok(found) = mesh(reader, format) {
        return Ok(found);
    }
    for step in 0..MESH_SEARCH {
        reader.seek(start + step * 4);
        let format = reader.u32()?;
        if stride(format).is_some()
            && let Ok(found) = mesh(reader, format)
        {
            return Ok(found);
        }
    }
    return Err(Error::Format("the puppet has no mesh"));
}

fn matrix(reader: &mut Reader<'_>) -> Result<Mat4, Error> {
    return Ok(Mat4::from_cols_array(&reader.floats()?));
}

fn skeleton(reader: &mut Reader<'_>) -> Result<Vec<Bone>, Error> {
    reader.tag()?;
    let end = reader.size()?;
    let count = reader.count(MAX_BONES)?;
    let mut bones: Vec<Bone> = Vec::with_capacity(count);
    let mut placed: Vec<Mat4> = Vec::with_capacity(count);
    for index in 0..count {
        let name = reader.word()?.to_string();
        reader.u32()?;
        let parent = usize::try_from(reader.i32()?).ok();
        if parent.is_some_and(|parent| parent >= index) || reader.size()? != MATRIX_SIZE {
            return Err(Error::Format("unknown puppet bones"));
        }
        let rest = matrix(reader)?;
        let rules = Rules::read(reader.word()?);
        placed.push(parent.map_or(Mat4::IDENTITY, |parent| placed[parent]) * rest);
        let unbind = placed[index].inverse();
        let unbind = if unbind.is_finite() { unbind } else { Mat4::IDENTITY };
        let drawn = placed[index].w_axis.truncate();
        bones.push(Bone { name, parent, rest: Pose::new(&rest), unbind, drawn, rules });
    }
    if end > reader.position() {
        reader.seek(end);
    }
    return Ok(bones);
}

fn anchors(reader: &mut Reader<'_>, bones: usize) -> Result<Vec<Anchor>, Error> {
    reader.tag()?;
    reader.u32()?;
    let count = usize::from(reader.u16()?).min(MAX_ANCHORS);
    let mut anchors = Vec::with_capacity(count);
    for _ in 0..count {
        let bone = usize::from(reader.u16()?);
        let name = reader.word()?.to_string();
        let matrix = matrix(reader)?;
        if bone < bones {
            anchors.push(Anchor { name, bone, matrix });
        }
    }
    return Ok(anchors);
}

fn clip(reader: &mut Reader<'_>, bones: usize, shifted: bool) -> Result<Clip, Error> {
    const UNKNOWN: Error = Error::Format("unknown puppet animation");
    let id = i64::from(reader.i32()?);
    if id <= 0 || reader.u32()? != 0 {
        return Err(UNKNOWN);
    }
    let mut name = reader.word()?;
    let mut mode = reader.word()?;
    if shifted && name.is_empty() {
        (name, mode) = (mode, reader.word()?);
    }
    let repeat = match mode {
        "loop" => Repeat::Loop,
        "mirror" => Repeat::Mirror,
        "single" => Repeat::Single,
        _ => return Err(UNKNOWN),
    };
    let (rate, length) = (reader.f32()?, reader.size()?);
    reader.u32()?;
    if !(0.0..=MAX_RATE).contains(&rate) || reader.size()? != bones {
        return Err(UNKNOWN);
    }
    let mut tracks = Vec::with_capacity(bones);
    for _ in 0..bones {
        reader.u32()?;
        let size = reader.size()?;
        if size % FRAME_SIZE != 0 || size > reader.rest() {
            return Err(UNKNOWN);
        }
        tracks.push((0..size / FRAME_SIZE).map(|_| Pose::read(reader)).collect::<Result<Vec<Pose>, Error>>()?);
    }
    #[allow(clippy::cast_precision_loss)]
    let length = length.max(1) as f32;
    return Ok(Clip { id, name: name.to_string(), rate, length, repeat, tracks });
}

fn clips(reader: &mut Reader<'_>, bones: usize) -> Result<Vec<Clip>, Error> {
    reader.tag()?;
    let end = reader.size()?;
    let count = reader.count(MAX_CLIPS)?;
    let mut clips = Vec::new();
    let mut place = reader.position();
    let end = end.min(place + reader.rest());
    while clips.len() < count {
        let tries = [false, true].into_iter().flat_map(|shifted| (place..end).map(move |place| (place, shifted)));
        let found = tries.into_iter().find_map(|(place, shifted)| {
            reader.seek(place);
            return clip(reader, bones, shifted).ok();
        });
        let Some(clip) = found else { break };
        clips.push(clip);
        place = reader.position();
    }
    return Ok(clips);
}
impl Clip {
    fn frame(&self, seconds: f64) -> f32 {
        let length = f64::from(self.length);
        let frame = seconds * f64::from(self.rate);
        let frame = match self.repeat {
            Repeat::Loop => frame.rem_euclid(length),
            Repeat::Single => frame.clamp(0.0, length),
            Repeat::Mirror => {
                let turn = frame.rem_euclid(length * 2.0);
                if turn > length { length * 2.0 - turn } else { turn }
            }
        };
        #[allow(clippy::cast_possible_truncation)]
        return frame as f32;
    }

    fn pose(&self, bone: usize, frame: f32) -> Option<Pose> {
        let track = self.tracks.get(bone)?;
        let floor = frame.floor();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let index = (floor as usize).min(track.len().checked_sub(1)?);
        let next = track.get(index + 1).unwrap_or(&track[index]);
        return Some(track[index].toward(next, (frame - floor).clamp(0.0, 1.0)));
    }
}

impl Puppet {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader::new(bytes);
        if !reader.tag()?.starts_with("MDLV") {
            return Err(Error::Format("not a Wallpaper Engine puppet"));
        }
        let format = reader.u32()?;
        reader.take(8)?;
        reader.word()?;
        reader.u32()?;
        let (vertices, indices) = find_mesh(&mut reader, format)?;
        let bones = if reader.find("MDLS") { skeleton(&mut reader)? } else { Vec::new() };
        let after = reader.position();
        let anchors = if reader.find("MDAT") { anchors(&mut reader, bones.len())? } else { Vec::new() };
        reader.seek(after);
        let clips = if reader.find("MDLA") { clips(&mut reader, bones.len())? } else { Vec::new() };
        let mut puppet = Self { vertices, indices, clips, bones, anchors };
        let count = u32::try_from(puppet.bones.len()).unwrap_or(0);
        for vertex in &mut puppet.vertices {
            vertex.bones = vertex.bones.map(|bone| if bone < count { bone } else { 0 });
        }
        return Ok(puppet);
    }

    pub fn bone_count(&self) -> usize {
        return self.bones.len();
    }

    pub fn clip(&self, layer: &AnimationLayer) -> Option<&Clip> {
        let named = |clip: &&Clip| layer.animation == 0 && clip.name == layer.name;
        return self.clips.iter().find(|clip| clip.id == layer.animation || named(clip));
    }

    pub fn notes(&self) -> Vec<BoneNote> {
        let note = |bone: &Bone| {
            let (local, placed) = (bone.rest.matrix(), Mat4::from_translation(bone.drawn));
            return BoneNote { name: bone.name.clone(), parent: bone.parent, local, placed };
        };
        return self.bones.iter().map(note).collect();
    }

    pub fn placed(&self, layers: &[AnimationLayer]) -> Vec<Mat4> {
        return self.chained(&self.locals(layers));
    }

    fn chained(&self, locals: &[Mat4]) -> Vec<Mat4> {
        let mut placed: Vec<Mat4> = Vec::with_capacity(locals.len());
        for (bone, local) in self.bones.iter().zip(locals) {
            placed.push(bone.parent.map_or(Mat4::IDENTITY, |parent| placed[parent]) * *local);
        }
        return placed;
    }

    // The animated pose, changed by scripts and physics: every bone relative to its parent and to the puppet.
    pub fn settled(
        &self,
        layers: &[AnimationLayer],
        orders: &[(usize, BoneOrder)],
        sway: &mut Sway,
        air: &Air,
    ) -> (Vec<Mat4>, Vec<Mat4>) {
        let mut locals = self.locals(layers);
        for (bone, order) in orders.iter().filter(|(bone, _)| *bone < self.bones.len()) {
            match order {
                BoneOrder::Local(matrix) => locals[*bone] = *matrix,
                BoneOrder::Push { along, spin } => {
                    sway.push(*bone, air.to_local.transform_vector3(*along), spin.to_radians());
                }
                BoneOrder::Reset => sway.reset(*bone),
                BoneOrder::Placed(_) => {}
            }
        }
        self.reach(&mut locals, sway, air);
        let mut placed: Vec<Mat4> = Vec::with_capacity(locals.len());
        for (index, bone) in self.bones.iter().enumerate() {
            let above = bone.parent.map_or(Mat4::IDENTITY, |parent| placed[parent]);
            let forced = orders.iter().rev().find_map(|(place, order)| match order {
                BoneOrder::Placed(matrix) if *place == index => Some(air.to_local * *matrix),
                _ => None,
            });
            let matrix = forced.unwrap_or_else(|| {
                let matrix = above * locals[index];
                return bone.rules.as_ref().map_or(matrix, |rules| sway.swing(index, rules, matrix, air));
            });
            if forced.is_some() || bone.rules.is_some() {
                locals[index] = above.inverse() * matrix;
            }
            placed.push(matrix);
        }
        return (locals, placed);
    }

    fn reach(&self, locals: &mut [Mat4], sway: &mut Sway, air: &Air) {
        for (index, bone) in self.bones.iter().enumerate() {
            let Some((rules, depth)) = bone.rules.as_ref().and_then(|rules| Some((rules, rules.depth()?))) else {
                continue;
            };
            let mut chain = vec![index];
            while let Some(parent) = self.bones[chain[chain.len() - 1]].parent.filter(|_| chain.len() <= depth) {
                chain.push(parent);
            }
            chain.reverse();
            if chain.len() < 2 {
                continue;
            }
            let placed = self.chained(locals);
            let drawn = |bone: usize| self.bones[bone].drawn;
            let lengths: Vec<f32> = chain.windows(2).map(|pair| drawn(pair[0]).distance(drawn(pair[1]))).collect();
            let now: Vec<Mat4> = chain.iter().map(|bone| placed[*bone]).collect();
            let mut above = self.bones[chain[0]].parent.map_or(Mat4::IDENTITY, |parent| placed[parent]);
            for (bone, matrix) in chain.iter().zip(sway.reach(index, rules, &now, &lengths, air)) {
                locals[*bone] = above.inverse() * matrix;
                above = matrix;
            }
        }
    }

    fn locals(&self, layers: &[AnimationLayer]) -> Vec<Mat4> {
        let active: Vec<(&AnimationLayer, &Clip, f32)> = layers
            .iter()
            .filter(|layer| layer.visible)
            .filter_map(|layer| self.clip(layer).map(|clip| (layer, clip, clip.frame(layer.clock.seconds))))
            .collect();
        let mut locals: Vec<Mat4> = Vec::with_capacity(self.bones.len());
        for (index, bone) in self.bones.iter().enumerate() {
            let mut pose = bone.rest;
            for (layer, clip, frame) in &active {
                let Some(wanted) = clip.pose(index, *frame) else { continue };
                pose = if layer.additive {
                    pose.plus(&bone.rest, &wanted, layer.blend)
                } else {
                    pose.toward(&wanted, layer.blend.clamp(0.0, 1.0))
                };
            }
            locals.push(pose.matrix());
        }
        return locals;
    }

    pub fn skin(&self, placed: &[Mat4]) -> Vec<Mat4> {
        return placed.iter().zip(&self.bones).map(|(placed, bone)| *placed * bone.unbind).collect();
    }

    pub fn anchor(&self, name: &str, placed: &[Mat4]) -> Option<Mat4> {
        let anchor = self.anchors.iter().find(|anchor| anchor.name == name)?;
        return Some(*placed.get(anchor.bone)? * anchor.matrix);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Clock;

    #[derive(Default)]
    struct Builder(Vec<u8>);

    impl Builder {
        fn text(mut self, text: &str) -> Self {
            self.0.extend_from_slice(text.as_bytes());
            self.0.push(0);
            return self;
        }

        fn ints(mut self, values: &[i32]) -> Self {
            self.0.extend(values.iter().flat_map(|value| value.to_le_bytes()));
            return self;
        }

        fn shorts(mut self, values: &[u16]) -> Self {
            self.0.extend(values.iter().flat_map(|value| value.to_le_bytes()));
            return self;
        }

        fn floats(mut self, values: &[f32]) -> Self {
            self.0.extend(values.iter().flat_map(|value| value.to_le_bytes()));
            return self;
        }

        fn bone(self, parent: i32, place: Vec3) -> Self {
            let rest = Mat4::from_translation(place).to_cols_array();
            return self.text("").ints(&[0, parent, 64]).floats(&rest).text("");
        }

        fn clip(self, id: i32, mode: &str, gap: usize, tracks: &[&[(f32, f32)]]) -> Self {
            let length = i32::try_from(tracks[0].len()).expect("length") - 1;
            let mut out = self.ints(&[id, 0]).text(&format!("clip {id}")).text(mode).floats(&[10.0]);
            out = out.ints(&[length, 0, i32::try_from(tracks.len()).expect("tracks")]);
            for track in tracks {
                out = out.ints(&[0, i32::try_from(track.len() * FRAME_SIZE).expect("size")]);
                for (x, turn) in *track {
                    out = out.floats(&[*x, 0.0, 0.0, 0.0, 0.0, *turn, 1.0, 1.0, 1.0]);
                }
            }
            out.0.extend(vec![0; gap]);
            return out;
        }
    }

    fn head(version: &str, extra: &[i32]) -> Builder {
        let skin = i32::try_from(SKIN | POSITION | UV).expect("format");
        let mut out = Builder::default().text(version).ints(&[skin, 1, 1]).text("materials/a.json").ints(&[0]);
        out = out.ints(extra).ints(&[52 * 3]);
        for (x, bone) in [(0.0, 0), (10.0, 1), (20.0, 1)] {
            out = out.floats(&[x, 0.0, 0.0]).ints(&[bone, 0, 0, 0]).floats(&[1.0, 0.0, 0.0, 0.0, 0.25, 0.75]);
        }
        return out.ints(&[6]).shorts(&[0, 1, 2]);
    }

    fn sample() -> Vec<u8> {
        let mut out = head("MDLV0013", &[]).text("MDLS0001").ints(&[0, 2]);
        out = out.bone(-1, Vec3::new(1.0, 0.0, 0.0)).bone(0, Vec3::new(9.0, 0.0, 0.0));
        out = out.text("MDAT0001").ints(&[0]).shorts(&[1, 1]).text("hand");
        out = out.floats(&Mat4::from_translation(Vec3::Y).to_cols_array()).text("MDLA0001").ints(&[i32::MAX, 2]);
        let still: &[(f32, f32)] = &[(9.0, 0.0), (9.0, 0.0), (9.0, 0.0)];
        out = out.clip(7, "loop", 5, &[&[(1.0, 0.0), (3.0, 0.0), (1.0, 0.0)], still]);
        let turned = [(1.0, 0.0), (1.0, std::f32::consts::FRAC_PI_2)];
        return out.clip(9, "single", 0, &[&turned, &[(9.0, 0.0), (9.0, 0.0)]]).0;
    }

    fn layer(animation: i64, additive: bool) -> AnimationLayer {
        let (name, clock) = (String::new(), Clock::default());
        return AnimationLayer { name, animation, clock, reel: (30.0, 0.0), blend: 1.0, additive, visible: true };
    }

    fn at(puppet: &Puppet, layers: &[AnimationLayer], seconds: f64) -> Vec<Vec3> {
        let mut layers = layers.to_vec();
        for layer in &mut layers {
            layer.clock.seconds = seconds;
        }
        let skin = puppet.skin(&puppet.placed(&layers));
        return puppet
            .vertices
            .iter()
            .map(|vertex| skin[vertex.bones[0] as usize].transform_point3(vertex.place))
            .collect();
    }

    #[test]
    fn a_puppet_rests_where_it_was_drawn() {
        let puppet = Puppet::parse(&sample()).expect("puppet");
        assert_eq!((puppet.bone_count(), puppet.clips.len(), &puppet.indices[..]), (2, 2, &[0, 1, 2][..]));
        assert_eq!(puppet.vertices[1].uv, Vec2::new(0.25, 0.75));
        for (moved, vertex) in at(&puppet, &[], 0.0).iter().zip(&puppet.vertices) {
            assert!(moved.abs_diff_eq(vertex.place, 1e-5));
        }
        let anchor = puppet.anchor("hand", &puppet.placed(&[])).expect("anchor");
        assert_eq!(anchor.w_axis.truncate(), Vec3::new(10.0, 1.0, 0.0));
        assert!(puppet.anchor("foot", &puppet.placed(&[])).is_none());
    }

    #[test]
    fn children_follow_their_parents() {
        let puppet = Puppet::parse(&sample()).expect("puppet");
        let moved = at(&puppet, &[layer(7, false)], 0.05);
        assert!(
            moved[0].abs_diff_eq(Vec3::new(1.0, 0.0, 0.0), 1e-4)
                && moved[2].abs_diff_eq(Vec3::new(21.0, 0.0, 0.0), 1e-4)
        );
        assert!(at(&puppet, &[layer(7, false)], 0.2)[0].abs_diff_eq(Vec3::ZERO, 1e-4), "a loop starts over");
        let turned = at(&puppet, &[layer(9, false)], 100.0);
        assert!(turned[2].abs_diff_eq(Vec3::new(1.0, 19.0, 0.0), 1e-3), "{}", turned[2]);
    }

    #[test]
    fn layers_mix_by_weight_or_add_up() {
        let puppet = Puppet::parse(&sample()).expect("puppet");
        let half = AnimationLayer { blend: 0.5, ..layer(7, false) };
        assert!(at(&puppet, &[half], 0.1)[0].abs_diff_eq(Vec3::new(1.0, 0.0, 0.0), 1e-4));
        assert!(at(&puppet, &[layer(7, true), layer(7, true)], 0.1)[0].abs_diff_eq(Vec3::new(4.0, 0.0, 0.0), 1e-4));
        let hidden = AnimationLayer { visible: false, ..layer(7, false) };
        assert!(at(&puppet, &[hidden, layer(404, false)], 0.1)[0].abs_diff_eq(Vec3::ZERO, 1e-4));
    }

    #[test]
    fn newer_layouts_and_broken_files() {
        let format = i32::try_from(SKIN | POSITION | UV).expect("format");
        for extra in [vec![format], vec![0, 0, 0, 0, 0, 0, format]] {
            let puppet = Puppet::parse(&head("MDLV0023", &extra).0).expect("puppet");
            assert_eq!((puppet.vertices.len(), puppet.bone_count()), (3, 0));
        }
        let whole = sample();
        for length in (0..whole.len()).step_by(7) {
            let _ = Puppet::parse(&whole[..length]);
        }
        assert!(Puppet::parse(b"PKGV0001\0").is_err());
    }
}
