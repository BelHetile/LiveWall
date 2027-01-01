use std::f32::consts::PI;

use super::config::{Config, Renderer, RendererKind};
use super::math::{Basis, M4, V3, saturate, v3};
use super::system::{Particle, System};

const TRAIL_CURVE: f32 = 0.15;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    pub start: [f32; 3],
    pub end: [f32; 3],
    pub start_right: [f32; 3],
    pub end_right: [f32; 3],
    pub start_color: [f32; 4],
    pub end_color: [f32; 4],
    pub uv: [f32; 4],
    pub next_uv: [f32; 4],
    pub next_amount: f32,
    pub up_sign: f32,
}

impl Quad {
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<Self>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x3,
            2 => Float32x3,
            3 => Float32x3,
            4 => Float32x4,
            5 => Float32x4,
            6 => Float32x4,
            7 => Float32x4,
            8 => Float32x2,
        ],
    };
}

#[derive(Debug, Clone, Copy)]
pub struct View {
    pub projection: M4,
    pub eye: V3,
    pub right: V3,
    pub up: V3,
    pub forward: V3,
}

#[derive(Debug, Clone)]
pub struct Sheet {
    pub whole: [f32; 4],
    pub frames: Vec<[f32; 4]>,
    pub aspect: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct Tint {
    pub color: V3,
    pub alpha: f32,
    pub user_colors: Option<(V3, V3)>,
}

impl Tint {
    pub fn apply(&self, p: &Particle) -> [f32; 4] {
        let (color, alpha) = match self.user_colors {
            Some((from, to)) => (from.lerp(to, saturate(p.color[0])), p.alpha * 0.5),
            None => (p.color, p.alpha),
        };
        let color = color * self.color;
        return [color[0], color[1], color[2], alpha * self.alpha];
    }
}

pub fn pushed_projection(view_projection: &M4, fov: f32) -> M4 {
    let m = &view_projection.0;
    if m[3] != 0.0 || m[7] != 0.0 || m[11] != 0.0 {
        return *view_projection;
    }
    let (half_width, half_height) = (1.0 / m[0], 1.0 / m[5]);
    let scale = 1.0 / (fov.to_radians() * 0.5).tan();
    let distance = half_height * scale;
    let (near, far) = (5.0, (distance + 1000.0).max(15000.0));
    let depth = 1.0 / (near - far);
    let projection = M4([
        scale * half_height / half_width,
        0.0,
        0.0,
        0.0,
        0.0,
        scale,
        0.0,
        0.0,
        0.0,
        0.0,
        far * depth,
        -1.0,
        0.0,
        0.0,
        near * far * depth,
        0.0,
    ]);
    return projection.mul(&M4::translation(v3(
        m[12] * half_width,
        m[13] * half_height,
        -distance,
    )));
}

pub fn orientation(renderer: &Renderer, model: &M4, view: &View) -> Basis {
    let turn = model.basis();
    let place = |axis: V3| {
        return if renderer.world_axes {
            axis
        } else {
            turn.apply(axis)
        };
    };
    let (forward, up) = match renderer.orientation {
        1 => {
            let up = place(renderer.axis);
            (view.forward.cross(up).cross(up), up)
        }
        2 => (place(renderer.axis), place(renderer.fixed_up)),
        _ => {
            let forward = -view.forward;
            let up = if renderer.world_axes {
                view.up
            } else {
                turn.apply(v3(0.0, 1.0, 0.0))
            };
            (forward, up - forward * forward.dot(up))
        }
    };
    let forward = turn.apply_transposed(forward);
    let up = turn.apply_transposed(up);
    return Basis([
        up.cross(forward).normalized(),
        up.normalized(),
        forward.normalized(),
    ]);
}

fn rotated(rotation: V3, screen: &Basis) -> (V3, V3) {
    let (sx, cx) = rotation[0].sin_cos();
    let (sy, cy) = rotation[1].sin_cos();
    let (sz, cz) = rotation[2].sin_cos();
    let right = v3(cz * cy - sz * sx * sy, -sz * cx, cz * sy + sz * sx * cy);
    let up = v3(sz * cy + cz * sx * sy, cz * cx, sz * sy - cz * sx * cy);
    return (screen.apply(right), screen.apply(up));
}

pub fn phase(p: &Particle, config: &Config) -> f32 {
    return if config.random_frame {
        p.frame
    } else {
        p.age / p.lifetime * config.sequence_multiplier
    };
}

pub fn blends_frames(config: &Config) -> bool {
    return config.flags & 2 == 0 && !config.random_frame;
}

impl Sheet {
    fn pick(&self, phase: f32, blend: bool) -> ([f32; 4], [f32; 4], f32) {
        let Some(last) = self.frames.len().checked_sub(1) else {
            return (self.whole, self.whole, 0.0);
        };
        let at = phase.rem_euclid(1.0) * self.frames.len() as f32;
        let index = (at as usize).min(last);
        let current = self.frames[index];
        return if blend {
            (current, self.frames[(index + 1).min(last)], at.fract())
        } else {
            (current, current, 0.0)
        };
    }
}

fn is_seen(p: &Particle) -> bool {
    return p.alpha > 0.0 && p.size > 0.0 && p.position.is_finite();
}

pub fn push(
    out: &mut Vec<Quad>,
    system: &System,
    renderer: &Renderer,
    model: &M4,
    view: &View,
    sheet: &Sheet,
    tint: &Tint,
) {
    match renderer.kind {
        RendererKind::Sprite | RendererKind::SpriteTrail => {
            push_sprites(out, system, renderer, model, view, sheet, tint);
        }
        RendererKind::Rope => push_rope(out, system, renderer, model, view, sheet, tint),
        RendererKind::RopeTrail => push_trails(out, system, renderer, model, view, sheet, tint),
    }
}

fn push_sprites(
    out: &mut Vec<Quad>,
    system: &System,
    renderer: &Renderer,
    model: &M4,
    view: &View,
    sheet: &Sheet,
    tint: &Tint,
) {
    let config = system.config();
    let screen = orientation(renderer, model, view);
    let eye = model.inverse().point(view.eye);
    let blend = blends_frames(config);
    out.reserve(system.live_count());
    for (_, p) in system.live_particles().filter(|(_, p)| is_seen(p)) {
        let (right, up) = if renderer.kind == RendererKind::SpriteTrail {
            let speed = p.velocity.length();
            if speed <= 0.0 {
                continue;
            }
            let stretch = (speed * renderer.length)
                .min(renderer.max_length)
                .max(renderer.min_length);
            (
                (p.position - eye).cross(p.velocity).normalized(),
                p.velocity / speed * stretch,
            )
        } else {
            rotated(p.rotation, &screen)
        };
        let center = model.point(p.position);
        let right = model.vector(right * (p.size * 0.5)).0;
        let up = model.vector(up * (p.size * 0.5 * sheet.aspect));
        let (uv, next_uv, next_amount) = sheet.pick(phase(p, config), blend);
        let color = tint.apply(p);
        out.push(Quad {
            start: (center + up).0,
            end: (center - up).0,
            start_right: right,
            end_right: right,
            start_color: color,
            end_color: color,
            uv,
            next_uv,
            next_amount,
            up_sign: 1.0,
        });
    }
}

struct Segment {
    before: V3,
    start: V3,
    end: V3,
    after: V3,
    sizes: (f32, f32),
    colors: ([f32; 4], [f32; 4]),
    span: (f32, f32),
}

struct Ribbon<'a> {
    model: &'a M4,
    eye: V3,
    fixed_forward: Option<V3>,
    pieces: usize,
    uv: [f32; 4],
}

impl<'a> Ribbon<'a> {
    fn new(renderer: &Renderer, model: &'a M4, view: &View, sheet: &Sheet) -> Self {
        return Self {
            model,
            eye: model.inverse().point(view.eye),
            fixed_forward: (renderer.orientation != 0)
                .then(|| orientation(renderer, model, view).0[2]),
            pieces: renderer.subdivision + 1,
            uv: sheet.whole,
        };
    }

    fn push(&self, out: &mut Vec<Quad>, segment: &Segment) {
        let Segment { start, end, .. } = *segment;
        let toward = self
            .fixed_forward
            .unwrap_or_else(|| ((start + end) * 0.5 - self.eye).normalized());
        let (leaving, arriving) = (end - segment.before, segment.after - start);
        let start_right = toward.cross(leaving).normalized() * segment.sizes.0;
        let end_right = toward.cross(arriving).normalized() * segment.sizes.1;
        let controls = (start + leaving * TRAIL_CURVE, end - arriving * TRAIL_CURVE);
        let edge = |step: usize| {
            let t = step as f32 / self.pieces as f32;
            let t = t * t * (3.0 - 2.0 * t);
            let back = 1.0 - t;
            let position = start * (back * back * back)
                + controls.0 * (3.0 * t * back * back)
                + controls.1 * (3.0 * t * t * back)
                + end * (t * t * t);
            let along = segment.span.0 + (segment.span.1 - segment.span.0) * t;
            return (
                self.model.point(position).0,
                self.model.vector(start_right.lerp(end_right, t)).0,
                std::array::from_fn(|i| {
                    let (from, to) = (segment.colors.0[i], segment.colors.1[i]);
                    return from + (to - from) * t;
                }),
                self.uv[1] + (self.uv[3] - self.uv[1]) * along,
            );
        };
        let mut from = edge(0);
        for step in 1..=self.pieces {
            let to = edge(step);
            let uv = [self.uv[0], from.3, self.uv[2], to.3];
            out.push(Quad {
                start: from.0,
                end: to.0,
                start_right: from.1,
                end_right: to.1,
                start_color: from.2,
                end_color: to.2,
                uv,
                next_uv: uv,
                next_amount: 0.0,
                up_sign: -1.0,
            });
            from = to;
        }
    }
}

fn push_rope(
    out: &mut Vec<Quad>,
    system: &System,
    renderer: &Renderer,
    model: &M4,
    view: &View,
    sheet: &Sheet,
    tint: &Tint,
) {
    let points: Vec<&Particle> = system.by_age().collect();
    let Some(last) = points.len().checked_sub(1).filter(|last| *last > 0) else {
        return;
    };
    let ribbon = Ribbon::new(renderer, model, view, sheet);
    for index in 0..last {
        let (from, to) = (points[index], points[index + 1]);
        if !is_seen(from) && !is_seen(to) {
            continue;
        }
        ribbon.push(
            out,
            &Segment {
                before: points[index.saturating_sub(1)].position,
                start: from.position,
                end: to.position,
                after: points[(index + 2).min(last)].position,
                sizes: (from.size, to.size),
                colors: (tint.apply(from), tint.apply(to)),
                span: (
                    1.0 - index as f32 / last as f32,
                    1.0 - (index + 1) as f32 / last as f32,
                ),
            },
        );
    }
}

fn push_trails(
    out: &mut Vec<Quad>,
    system: &System,
    renderer: &Renderer,
    model: &M4,
    view: &View,
    sheet: &Sheet,
    tint: &Tint,
) {
    let ribbon = Ribbon::new(renderer, model, view, sheet);
    let progress = system.trail_progress();
    let mut points = Vec::new();
    for (slot, p) in system.live_particles().filter(|(_, p)| is_seen(p)) {
        points.clear();
        points.extend(system.trail(slot));
        let last = points.len() - 1;
        let color = tint.apply(p);
        for index in 0..last {
            let mut colors = (color, color);
            let mut sizes = (p.size, p.size);
            if renderer.uv_scrolling {
                let fade = |at: usize| {
                    let along = at as f32 - (1.0 - progress);
                    let whole = renderer.segments.saturating_sub(1).max(1) as f32;
                    return (saturate(along / whole) * PI).sin();
                };
                let (near, far) = (fade(index), fade(index + 1));
                if renderer.fade_alpha {
                    colors.0[3] *= near;
                    colors.1[3] *= far;
                }
                if renderer.fade_size {
                    sizes = (p.size * near, p.size * far);
                }
            }
            ribbon.push(
                out,
                &Segment {
                    before: points[index.saturating_sub(1)],
                    start: points[index],
                    end: points[index + 1],
                    after: points[(index + 2).min(last)],
                    sizes,
                    colors,
                    span: trail_span(renderer, index, last, progress),
                },
            );
        }
    }
}

fn trail_span(renderer: &Renderer, index: usize, count: usize, progress: f32) -> (f32, f32) {
    let at = index as f32;
    if renderer.uv_scrolling {
        let whole = renderer.segments.saturating_sub(1).max(1) as f32 * renderer.uv_scale;
        let step = -1.0 / whole;
        let start = 1.0 + at * step;
        return if index == 0 {
            (start + step * (1.0 - progress), start + step)
        } else {
            (start, start + step)
        };
    }
    let mut length = (count - 1) as f32;
    if count < renderer.segments {
        length += progress;
    }
    let length = length.max(1e-4);
    return if index == 0 {
        (0.0, progress / length)
    } else {
        let start = (at - (1.0 - progress)) / length;
        (start, start + 1.0 / length)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrotated_sprites_face_the_screen() {
        let (right, up) = rotated(V3::ZERO, &Basis::IDENTITY);
        assert_eq!(right, v3(1.0, 0.0, 0.0));
        assert_eq!(up, v3(0.0, 1.0, 0.0));
        let (right, up) = rotated(v3(0.0, 0.0, PI / 2.0), &Basis::IDENTITY);
        assert!((right - v3(0.0, -1.0, 0.0)).length() < 1e-6);
        assert!((up - v3(1.0, 0.0, 0.0)).length() < 1e-6);
    }

    #[test]
    fn turned_sprites_keep_square_corners() {
        for angles in [v3(0.4, -1.1, 2.0), v3(1.2, 0.3, -0.7)] {
            let (right, up) = rotated(angles, &Basis::IDENTITY);
            assert!((right.length() - 1.0).abs() < 1e-5);
            assert!((up.length() - 1.0).abs() < 1e-5);
            assert!(right.dot(up).abs() < 1e-5);
        }
    }

    #[test]
    fn pushed_projection_leaves_the_canvas_plane_in_place() {
        let flat = M4([
            2.0 / 1920.0,
            0.0,
            0.0,
            0.0,
            0.0,
            2.0 / 1080.0,
            0.0,
            0.0,
            0.0,
            0.0,
            -1.0 / 20000.0,
            0.0,
            -1.0,
            -1.0,
            0.5,
            1.0,
        ]);
        let deep = pushed_projection(&flat, 50.0);
        for at in [
            v3(0.0, 0.0, 0.0),
            v3(960.0, 540.0, 0.0),
            v3(1800.0, 100.0, 0.0),
        ] {
            let (a, b) = (flat.project(at), deep.project(at));
            assert!((a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4);
        }
        let near = deep.project(v3(1800.0, 540.0, 300.0));
        assert!(near[0] > flat.project(v3(1800.0, 540.0, 300.0))[0]);
    }

    #[test]
    fn sheets_blend_into_the_next_frame() {
        let sheet = Sheet {
            whole: [0.0, 0.0, 1.0, 1.0],
            frames: (0..4).map(|i| [i as f32, 0.0, 1.0, 1.0]).collect(),
            aspect: 1.0,
        };
        let (current, next, amount) = sheet.pick(0.375, true);
        assert_eq!((current[0], next[0]), (1.0, 2.0));
        assert!((amount - 0.5).abs() < 1e-6);
        assert_eq!(sheet.pick(0.99, true).1[0], 3.0);
        assert_eq!(sheet.pick(0.375, false).2, 0.0);
    }
}
