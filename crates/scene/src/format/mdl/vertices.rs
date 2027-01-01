use crate::format::error::Result;
use crate::format::reader::BinReader;

use super::{
    MDL_VFLAG_BLEND_INDICES, MDL_VFLAG_BLEND_WEIGHTS, MDL_VFLAG_NORMAL, MDL_VFLAG_POSITION,
    MDL_VFLAG_POSITION4, MDL_VFLAG_TANGENT4, MDL_VFLAG_TEXCOORD, MDL_VFLAG_TEXCOORD_VEC4,
    MdlVertex,
};

pub(super) const fn vertex_stride_for_flags(flags: u32) -> usize {
    let mut stride = 0usize;
    if (flags & MDL_VFLAG_POSITION) != 0 {
        stride += 12;
    }
    if (flags & MDL_VFLAG_POSITION4) != 0 {
        stride += 16;
    }
    if (flags & MDL_VFLAG_NORMAL) != 0 {
        stride += 12;
    }
    if (flags & MDL_VFLAG_TANGENT4) != 0 {
        stride += 16;
    }
    if (flags & MDL_VFLAG_BLEND_INDICES) != 0 {
        stride += 16;
    }
    if (flags & MDL_VFLAG_BLEND_WEIGHTS) != 0 {
        stride += 16;
    }
    if (flags & MDL_VFLAG_TEXCOORD) != 0 {
        stride += 8;
    }
    if (flags & MDL_VFLAG_TEXCOORD_VEC4) != 0 {
        stride += 16;
    }
    return stride;
}

pub(super) fn unpack_vertices(vbytes: &[u8], flags: u32, stride: usize) -> Result<Vec<MdlVertex>> {
    let count = vbytes.len() / stride;
    let mut out = Vec::with_capacity(count);
    let mut vr = BinReader::new(vbytes);

    for _ in 0..count {
        let position = if (flags & MDL_VFLAG_POSITION) != 0 {
            [
                vr.read_f32("vertex pos.x")?,
                vr.read_f32("vertex pos.y")?,
                vr.read_f32("vertex pos.z")?,
            ]
        } else if (flags & MDL_VFLAG_POSITION4) != 0 {
            let x = vr.read_f32("vertex pos4.x")?;
            let y = vr.read_f32("vertex pos4.y")?;
            let z = vr.read_f32("vertex pos4.z")?;
            let _w = vr.read_f32("vertex pos4.w")?;
            [x, y, z]
        } else {
            [0.0; 3]
        };
        let normal = if (flags & MDL_VFLAG_NORMAL) != 0 {
            [
                vr.read_f32("vertex normal.x")?,
                vr.read_f32("vertex normal.y")?,
                vr.read_f32("vertex normal.z")?,
            ]
        } else {
            [0.0, 0.0, 1.0]
        };
        let tangent = if (flags & MDL_VFLAG_TANGENT4) != 0 {
            [
                vr.read_f32("vertex tangent.x")?,
                vr.read_f32("vertex tangent.y")?,
                vr.read_f32("vertex tangent.z")?,
                vr.read_f32("vertex tangent.w")?,
            ]
        } else {
            [1.0, 0.0, 0.0, 1.0]
        };
        let blend_indices = if (flags & MDL_VFLAG_BLEND_INDICES) != 0 {
            [
                vr.read_u32("vertex blend_idx.0")?,
                vr.read_u32("vertex blend_idx.1")?,
                vr.read_u32("vertex blend_idx.2")?,
                vr.read_u32("vertex blend_idx.3")?,
            ]
        } else {
            [0; 4]
        };
        let blend_weights = if (flags & MDL_VFLAG_BLEND_WEIGHTS) != 0 {
            [
                vr.read_f32("vertex blend_w.0")?,
                vr.read_f32("vertex blend_w.1")?,
                vr.read_f32("vertex blend_w.2")?,
                vr.read_f32("vertex blend_w.3")?,
            ]
        } else {
            [1.0, 0.0, 0.0, 0.0]
        };
        let mut tex_coord = [0.0; 2];
        let mut tex_coord_extra = [0.0; 2];
        if (flags & MDL_VFLAG_TEXCOORD) != 0 {
            tex_coord = [vr.read_f32("vertex uv.x")?, vr.read_f32("vertex uv.y")?];
        }
        if (flags & MDL_VFLAG_TEXCOORD_VEC4) != 0 {
            tex_coord = [vr.read_f32("vertex uv4.x")?, vr.read_f32("vertex uv4.y")?];
            tex_coord_extra = [vr.read_f32("vertex uv4.z")?, vr.read_f32("vertex uv4.w")?];
        }

        out.push(MdlVertex {
            position,
            normal,
            tangent,
            tex_coord,
            tex_coord_extra,
            blend_indices,
            blend_weights,
        });
    }
    return Ok(out);
}
