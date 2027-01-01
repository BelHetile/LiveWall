use std::collections::BTreeMap;

use crate::format::MdlSubmesh;
use crate::render::context::GpuContext;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct SceneVertex {
    pub(super) pos: [f32; 3],
    pub(super) uv: [f32; 2],
    pub(super) normal: [f32; 3],
    pub(super) color: [f32; 4],
    pub(super) blend_indices: [u32; 4],
    pub(super) blend_weights: [f32; 4],
    pub(super) tangent: [f32; 4],
    uv4: [f32; 4],
}

impl SceneVertex {
    pub(super) fn build_attributes(
        attr_locations: &BTreeMap<String, u32>,
    ) -> Vec<wgpu::VertexAttribute> {
        let mut attrs = Vec::with_capacity(attr_locations.len().max(2));
        for (name, &loc) in attr_locations {
            let (format, offset) = match name.as_str() {
                "a_Position" => (wgpu::VertexFormat::Float32x3, 0),
                "a_TexCoord" => (wgpu::VertexFormat::Float32x2, 12),
                "a_Normal" => (wgpu::VertexFormat::Float32x3, 20),
                "a_BlendIndices" => (wgpu::VertexFormat::Uint32x4, 48),
                "a_BlendWeights" => (wgpu::VertexFormat::Float32x4, 64),
                "a_Tangent4" => (wgpu::VertexFormat::Float32x4, 80),
                "a_TexCoordVec4" => (wgpu::VertexFormat::Float32x4, 96),
                _ => (wgpu::VertexFormat::Float32x4, 32),
            };
            attrs.push(wgpu::VertexAttribute {
                format,
                offset,
                shader_location: loc,
            });
        }
        if attrs.is_empty() {
            attrs.push(wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x3,
                offset: 0,
                shader_location: 0,
            });
            attrs.push(wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 12,
                shader_location: 1,
            });
        }
        return attrs;
    }

    pub(super) fn slice_as_bytes(verts: &[Self]) -> &[u8] {
        unsafe {
            return std::slice::from_raw_parts(
                verts.as_ptr().cast::<u8>(),
                std::mem::size_of_val(verts),
            );
        }
    }
}

pub(super) fn mesh_vertices(raw: &[f32], format: &str, uv_scale: [f32; 2]) -> Vec<SceneVertex> {
    let fields: Vec<(&str, usize)> = format
        .split(',')
        .map(|field| match field {
            "tangentSigned" | "uvVec4" | "color" => return (field, 4),
            "uv" => return (field, 2),
            _ => return (field, 3),
        })
        .collect();
    let stride = fields.iter().map(|(_, size)| size).sum();
    return raw
        .chunks_exact(stride)
        .map(|vertex| {
            let mut out = SceneVertex {
                pos: [0.0; 3],
                uv: [0.0; 2],
                normal: [0.0, 0.0, 1.0],
                color: [1.0; 4],
                blend_indices: [0; 4],
                blend_weights: [0.0; 4],
                tangent: [1.0, 0.0, 0.0, 1.0],
                uv4: [0.0; 4],
            };
            let mut rest = vertex;
            for (field, size) in &fields {
                let (values, tail) = rest.split_at(*size);
                rest = tail;
                match *field {
                    "position" => out.pos.copy_from_slice(values),
                    "normal" => out.normal.copy_from_slice(values),
                    "tangentSigned" => out.tangent.copy_from_slice(values),
                    "color" => out.color.copy_from_slice(values),
                    "uv" | "uvVec4" => {
                        out.uv = [values[0] * uv_scale[0], values[1] * uv_scale[1]];
                        out.uv4[..2].copy_from_slice(&out.uv);
                        out.uv4[2..*size].copy_from_slice(&values[2..]);
                    }
                    _ => {}
                }
            }
            return out;
        })
        .collect();
}

pub(super) struct MeshBuffers {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_format: wgpu::IndexFormat,
    index_count: u32,
}

impl MeshBuffers {
    pub(super) fn upload(
        gpu: &GpuContext,
        label: &str,
        submesh: &MdlSubmesh,
        uv_scale: [f32; 2],
    ) -> Self {
        let vertices: Vec<SceneVertex> = submesh
            .vertices
            .iter()
            .map(|v| {
                let uv = [v.tex_coord[0] * uv_scale[0], v.tex_coord[1] * uv_scale[1]];
                return SceneVertex {
                    pos: v.position,
                    uv,
                    normal: v.normal,
                    color: [1.0; 4],
                    blend_indices: v.blend_indices,
                    blend_weights: v.blend_weights,
                    tangent: v.tangent,
                    uv4: [uv[0], uv[1], v.tex_coord_extra[0], v.tex_coord_extra[1]],
                };
            })
            .collect();
        let (mut bytes, index_format) = index_bytes(submesh);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        let indices = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("{label}-ib")),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue().write_buffer(&indices, 0, &bytes);
        return Self {
            vertices: upload_vertices(gpu, &format!("{label}-vb"), &vertices),
            indices,
            index_format,
            index_count: submesh.indices.len() as u32,
        };
    }

    pub(super) fn draw(&self, rpass: &mut wgpu::RenderPass<'_>) {
        rpass.set_vertex_buffer(0, self.vertices.slice(..));
        rpass.set_index_buffer(self.indices.slice(..), self.index_format);
        rpass.draw_indexed(0..self.index_count, 0, 0..1);
    }
}

pub(super) fn index_bytes(submesh: &MdlSubmesh) -> (Vec<u8>, wgpu::IndexFormat) {
    if submesh.wide_indices {
        let bytes = submesh.indices.iter().flat_map(|i| i.to_le_bytes());
        return (bytes.collect(), wgpu::IndexFormat::Uint32);
    }
    let bytes = submesh
        .indices
        .iter()
        .flat_map(|&i| (i as u16).to_le_bytes());
    return (bytes.collect(), wgpu::IndexFormat::Uint16);
}

pub(super) fn upload_vertices(
    gpu: &GpuContext,
    label: &str,
    vertices: &[SceneVertex],
) -> wgpu::Buffer {
    let bytes = SceneVertex::slice_as_bytes(vertices);
    let buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes.len() as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue().write_buffer(&buffer, 0, bytes);
    return buffer;
}

pub(super) fn upload_mesh_buffer(
    gpu: &GpuContext,
    buffer: &mut Option<wgpu::Buffer>,
    bytes: &[u8],
    usage: wgpu::BufferUsages,
) {
    if bytes.is_empty() {
        return;
    }
    let size = bytes.len() as u64;
    if buffer.as_ref().is_none_or(|buffer| buffer.size() < size) {
        *buffer = Some(gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene-script-mesh"),
            size,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
    }
    if let Some(buffer) = buffer {
        gpu.queue().write_buffer(buffer, 0, bytes);
    }
}

pub(super) fn aligned_bounds(w: f32, h: f32, alignment: Option<&str>) -> (f32, f32, f32, f32) {
    let align = alignment.unwrap_or("center").to_ascii_lowercase();
    let (x0, x1) = if align.contains("left") {
        (0.0, w)
    } else if align.contains("right") {
        (-w, 0.0)
    } else {
        (-w * 0.5, w * 0.5)
    };
    let (y0, y1) = if align.contains("bottom") {
        (0.0, h)
    } else if align.contains("top") {
        (-h, 0.0)
    } else {
        (-h * 0.5, h * 0.5)
    };
    return (x0, x1, y0, y1);
}

pub(super) fn build_quad_from_bounds(
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    uv_scale: [f32; 2],
) -> [SceneVertex; 6] {
    let u1 = uv_scale[0];
    let v1 = uv_scale[1];
    let normal = [0.0, 0.0, 1.0];
    let color = [1.0, 1.0, 1.0, 1.0];
    let blend_indices = [0u32; 4];
    let blend_weights = [1.0, 0.0, 0.0, 0.0];
    let tangent = [1.0, 0.0, 0.0, 1.0];
    let tl = SceneVertex {
        pos: [x0, y1, 0.0],
        uv: [0.0, 0.0],
        normal,
        color,
        blend_indices,
        blend_weights,
        tangent,
        uv4: [0.0, 0.0, 0.0, 0.0],
    };
    let tr = SceneVertex {
        pos: [x1, y1, 0.0],
        uv: [u1, 0.0],
        normal,
        color,
        blend_indices,
        blend_weights,
        tangent,
        uv4: [u1, 0.0, u1, 0.0],
    };
    let br = SceneVertex {
        pos: [x1, y0, 0.0],
        uv: [u1, v1],
        normal,
        color,
        blend_indices,
        blend_weights,
        tangent,
        uv4: [u1, v1, u1, v1],
    };
    let bl = SceneVertex {
        pos: [x0, y0, 0.0],
        uv: [0.0, v1],
        normal,
        color,
        blend_indices,
        blend_weights,
        tangent,
        uv4: [0.0, v1, 0.0, v1],
    };
    return [tl, bl, br, tl, br, tr];
}

pub(super) fn build_ndc_quad() -> [SceneVertex; 6] {
    return build_quad_from_bounds(-1.0, 1.0, -1.0, 1.0, [1.0, 1.0]);
}
