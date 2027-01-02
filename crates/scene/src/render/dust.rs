use std::cell::RefCell;
use std::rc::Rc;

use glam::{Mat4, Vec2, Vec3, Vec4};

use crate::Error;
use crate::document::ParticleObject;
use crate::material;
use crate::particles::{Frames, Look, Outside, Particle, Swarm, System, Tuning};
use crate::render::gpu::Picture;
use crate::render::layer::{Input, Painter, finder};
use crate::render::library::{Library, Stage};
use crate::render::shade::{Draw, Mesh};

const CORNERS: [(f32, f32); 4] = [(0.0, 0.0), (0.0, 1.0), (1.0, 0.0), (1.0, 1.0)];
const TRIANGLES: u32 = 6;
const SMOOTHNESS: usize = 4;
const FLOATS: usize = 17;

struct Stroke {
    look: Look,
    painter: Painter,
    buffer: Option<wgpu::Buffer>,
}

struct Brush {
    system: Rc<System>,
    strokes: Vec<Stroke>,
    grid: Vec4,
}

pub struct Dust {
    swarm: Swarm,
    brushes: Vec<Brush>,
    vertices: Vec<f32>,
}

impl Brush {
    fn new(library: &Library, system: &Rc<System>) -> Result<Self, Error> {
        let pass = material::passes(library.files(), &system.material)?.swap_remove(0);
        let sheet = library.sheet(pass.texture(0).unwrap_or("util/white"));
        let picture = &sheet.pictures[0];
        let grid = sheet.frames.first().filter(|_| sheet.frames.len() > 1).map(|frame| {
            let (width, height) = (frame.x_axis[0].hypot(frame.x_axis[1]), frame.y_axis[0].hypot(frame.y_axis[1]));
            #[allow(clippy::cast_precision_loss)]
            let count = sheet.frames.len() as f32;
            let ratio = height / width.max(1e-3);
            return Vec4::new(width / picture.size[0], height / picture.size[1], count, ratio);
        });
        let padded = picture.content[0] < picture.size[0];
        let mut strokes = Vec::new();
        for look in &system.looks {
            let trail = matches!(look, Look::Trail { .. });
            let ribbon = matches!(look, Look::Rope | Look::RopeTrail { .. });
            let cells = grid.is_some() && !ribbon;
            let defines = [
                ("THICKFORMAT", i64::from(trail || cells)),
                ("TRAILRENDERER", i64::from(trail)),
                ("SPRITESHEET", i64::from(cells)),
                ("SPRITESHEETBLEND", i64::from(cells && system.frames == Frames::Sequence)),
                ("SPRITESHEETBLENDNPOT", i64::from(cells && padded)),
            ];
            let painter = Painter::new(library, &pass, &[], &defines)?;
            strokes.push(Stroke { look: *look, painter, buffer: None });
        }
        return Ok(Self { system: Rc::clone(system), strokes, grid: grid.unwrap_or(Vec4::new(1.0, 1.0, 1.0, 1.0)) });
    }
}

fn gather(system: &Rc<System>, found: &mut Vec<Rc<System>>) {
    if found.iter().any(|known| Rc::ptr_eq(known, system)) {
        return;
    }
    found.push(Rc::clone(system));
    for child in system.families() {
        gather(&child, found);
    }
}

impl Dust {
    pub fn new(library: &Library, object: &ParticleObject, seed: u64) -> Result<Self, Error> {
        let system = Rc::new(System::load(library.files(), &object.file)?);
        let mut systems = Vec::new();
        gather(&system, &mut systems);
        let mut brushes = Vec::new();
        for system in &systems {
            match Brush::new(library, system) {
                Ok(brush) => brushes.push(brush),
                Err(error) => library.report(&format!("particles with “{}” are left out: {error}", system.material)),
            }
        }
        return Ok(Self { swarm: Swarm::new(system, seed), brushes, vertices: Vec::new() });
    }

    pub fn advance(&mut self, seconds: f32, object: &ParticleObject, outside: &Outside) {
        if object.playing {
            self.swarm.advance(seconds, &object.tuning, outside);
        }
    }

    pub fn sample_films(&self, library: &Library, seconds: f64) {
        for stroke in self.brushes.iter().flat_map(|brush| &brush.strokes) {
            stroke.painter.sample_films(library, seconds);
        }
    }

    pub fn listens(&self) -> bool {
        return self.brushes.iter().any(|brush| brush.system.listens());
    }

    pub fn reads_frame(&self) -> bool {
        return self.brushes.iter().flat_map(|brush| &brush.strokes).any(|stroke| stroke.painter.reads_frame());
    }

    pub fn release(&mut self) {
        self.brushes.iter_mut().flat_map(|brush| &mut brush.strokes).for_each(|stroke| stroke.painter.release());
    }

    pub fn paint(&mut self, stage: &Stage<'_>, world: Mat4, tuning: &Tuning) {
        for brush in &mut self.brushes {
            let shade = Shade { tuning, grid: brush.grid, frames: brush.system.frames, repeat: brush.system.repeat };
            for stroke in &mut brush.strokes {
                let vertices = RefCell::new(std::mem::take(&mut self.vertices));
                vertices.borrow_mut().clear();
                self.swarm.visit(&mut |swarm| {
                    if Rc::ptr_eq(&swarm.system, &brush.system) {
                        shade.build(&stroke.look, &swarm.particles, &mut vertices.borrow_mut());
                    }
                });
                self.vertices = vertices.into_inner();
                if self.vertices.is_empty() {
                    continue;
                }
                let buffer = stage.library.fill(stroke.buffer.take(), &self.vertices);
                let camera =
                    if brush.system.perspective { stage.frame.perspective } else { stage.frame.view_projection };
                let mut draw = Draw { model: world, projection: camera * world, ..Draw::default() };
                if let Look::Trail { length, longest, shortest } = stroke.look {
                    draw.render_vars[0] = Vec4::new(length, longest, shortest, 0.0);
                }
                draw.render_vars[1] = brush.grid;
                let count = u32::try_from(self.vertices.len() / FLOATS / CORNERS.len()).unwrap_or(0);
                let squares = stage.library.squares(count);
                let find = finder(|input: &Input| -> Option<&Picture> {
                    return if matches!(input, Input::FrameBuffer) { Some(stage.backdrop) } else { None };
                });
                let mesh = (Mesh::Sprite, buffer.clone(), 0..count * TRIANGLES, Some(squares));
                stage.show(stroke.painter.draw(stage, &draw, mesh, &find, (None, false, false)));
                stage.moves.set(true);
                stroke.buffer = Some(buffer);
            }
        }
    }
}

struct Shade<'a> {
    tuning: &'a Tuning,
    grid: Vec4,
    frames: Frames,
    repeat: f32,
}

impl Shade<'_> {
    fn color(&self, particle: &Particle) -> Vec4 {
        let color = particle.color * self.tuning.color * self.tuning.brightness;
        return color.extend((particle.alpha * self.tuning.alpha).max(0.0));
    }

    fn cell(&self, particle: &Particle) -> f32 {
        let count = self.grid.z.max(1.0);
        return match self.frames {
            Frames::Random => ((particle.chance * count).floor() + 0.5) / count,
            Frames::Sequence => (particle.part() * self.repeat).fract(),
        };
    }

    fn build(&self, look: &Look, particles: &[Particle], out: &mut Vec<f32>) {
        match look {
            Look::Sprite | Look::Trail { .. } => {
                out.reserve(particles.len() * CORNERS.len() * FLOATS);
                for particle in particles.iter().filter(|particle| particle.alpha > 0.0 && particle.size > 0.0) {
                    self.sprite(particle, out);
                }
            }
            Look::Rope => {
                let knots: Vec<Knot> = particles
                    .iter()
                    .map(|particle| Knot { place: particle.place, width: particle.size, color: self.color(particle) })
                    .collect();
                ribbon(&smooth(&knots), out);
            }
            Look::RopeTrail { fade, .. } => {
                for particle in particles {
                    let color = self.color(particle);
                    #[allow(clippy::cast_precision_loss)]
                    let last = particle.trail.len().saturating_sub(1).max(1) as f32;
                    let knots: Vec<Knot> = particle
                        .trail
                        .iter()
                        .zip(0_u16..)
                        .map(|(place, step)| {
                            let left = if *fade { 1.0 - f32::from(step) / last } else { 1.0 };
                            return Knot {
                                place: *place,
                                width: particle.size,
                                color: color * Vec4::new(1.0, 1.0, 1.0, left),
                            };
                        })
                        .collect();
                    ribbon(&smooth(&knots), out);
                }
            }
        }
    }

    fn sprite(&self, particle: &Particle, out: &mut Vec<f32>) {
        let color = self.color(particle);
        let cell = self.cell(particle);
        let mut vertex = [0.0; FLOATS];
        vertex[..3].copy_from_slice(&particle.place.to_array());
        vertex[5..7].copy_from_slice(&[particle.rotation.z, particle.size]);
        vertex[7..11].copy_from_slice(&color.to_array());
        vertex[11..14].copy_from_slice(&particle.velocity.to_array());
        vertex[14..].copy_from_slice(&[cell, particle.rotation.x, particle.rotation.y]);
        for corner in CORNERS {
            (vertex[3], vertex[4]) = corner;
            out.extend_from_slice(&vertex);
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
struct Knot {
    place: Vec3,
    width: f32,
    color: Vec4,
}

fn smooth(knots: &[Knot]) -> Vec<Knot> {
    if knots.len() < 3 {
        return knots.to_vec();
    }
    let at = |index: usize| knots[index.min(knots.len() - 1)];
    let mut out = Vec::with_capacity(knots.len() * SMOOTHNESS);
    for index in 0..knots.len() - 1 {
        let (before, from, to, after) = (at(index.saturating_sub(1)), at(index), at(index + 1), at(index + 2));
        for step in 0..SMOOTHNESS {
            #[allow(clippy::cast_precision_loss)]
            let t = step as f32 / SMOOTHNESS as f32;
            let place = 0.5
                * (2.0 * from.place
                    + (to.place - before.place) * t
                    + (2.0 * before.place - 5.0 * from.place + 4.0 * to.place - after.place) * t * t
                    + (3.0 * from.place - before.place - 3.0 * to.place + after.place) * t * t * t);
            out.push(Knot {
                place,
                width: from.width + (to.width - from.width) * t,
                color: from.color.lerp(to.color, t),
            });
        }
    }
    out.push(at(knots.len() - 1));
    return out;
}

fn ribbon(knots: &[Knot], out: &mut Vec<f32>) {
    if knots.len() < 2 {
        return;
    }
    let last = knots.len() - 1;
    let side = |index: usize| {
        let ahead = knots[(index + 1).min(last)].place - knots[index.saturating_sub(1)].place;
        let across = Vec2::new(-ahead.y, ahead.x).normalize_or_zero();
        return across.extend(0.0) * knots[index].width / 2.0;
    };
    #[allow(clippy::cast_precision_loss)]
    let part = |index: usize| index as f32 / last as f32;
    for index in 0..last {
        for (u, v) in CORNERS {
            let end = if v > 0.5 { index + 1 } else { index };
            let knot = knots[end];
            let place = knot.place + side(end) * (1.0 - u * 2.0);
            out.extend(place.to_array());
            out.extend([u, part(end), 0.0, 0.0]);
            out.extend(knot.color.to_array());
            out.extend([0.0; 6]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn knot(x: f32, y: f32) -> Knot {
        return Knot { place: Vec3::new(x, y, 0.0), width: 2.0, color: Vec4::ONE };
    }

    #[test]
    fn a_ribbon_is_as_wide_as_its_knots() {
        let mut out = Vec::new();
        ribbon(&[knot(0.0, 0.0), knot(0.0, 10.0), knot(0.0, 20.0)], &mut out);
        assert_eq!(out.len(), 2 * 4 * FLOATS);
        let corners: Vec<(f32, f32, f32)> =
            out.chunks(FLOATS).map(|vertex| (vertex[0], vertex[1], vertex[4])).collect();
        assert_eq!(corners[0], (-1.0, 0.0, 0.0));
        assert_eq!(corners[2], (1.0, 0.0, 0.0));
        assert_eq!(corners[7], (1.0, 20.0, 1.0));
        ribbon(&[knot(0.0, 0.0)], &mut out);
        assert_eq!(out.len(), 2 * 4 * FLOATS, "a single knot draws nothing");
    }

    #[test]
    fn smoothing_keeps_every_knot() {
        let knots = [knot(0.0, 0.0), knot(10.0, 5.0), knot(20.0, 0.0), knot(30.0, 5.0)];
        let curve = smooth(&knots);
        assert_eq!(curve.len(), 3 * SMOOTHNESS + 1);
        for (index, knot) in knots.iter().enumerate() {
            assert!(curve[index * SMOOTHNESS].place.distance(knot.place) < 1e-4);
        }
    }
}
