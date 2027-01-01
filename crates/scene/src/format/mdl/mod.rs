mod skeleton;
#[cfg(test)]
mod tests;
mod vertices;

use crate::format::error::{PkgError, Result};
use crate::format::reader::BinReader;

use self::skeleton::{parse_mdat_section, parse_mdla_section, parse_mdls_section};
use self::vertices::{unpack_vertices, vertex_stride_for_flags};

const MAX_MAGIC_LEN: usize = 16;
const MAX_PATH_LEN: usize = 4096;
const MAX_SUBMESHES: u32 = 256;
const MAX_VERTEX_BYTES: usize = 64 * 1024 * 1024;
const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;

pub const MDL_VFLAG_POSITION: u32 = 0x0000_0001;
pub const MDL_VFLAG_POSITION4: u32 = 0x0001_0000;
pub const MDL_VFLAG_NORMAL: u32 = 0x0000_0002;
pub const MDL_VFLAG_TANGENT4: u32 = 0x0000_0004;
pub const MDL_VFLAG_TEXCOORD: u32 = 0x0000_0008;
pub const MDL_VFLAG_TEXCOORD_VEC4: u32 = 0x0000_0020;
pub const MDL_VFLAG_BLEND_INDICES: u32 = 0x0080_0000;
pub const MDL_VFLAG_BLEND_WEIGHTS: u32 = 0x0100_0000;

const KNOWN_VERTEX_FLAGS: u32 = MDL_VFLAG_POSITION
    | MDL_VFLAG_POSITION4
    | MDL_VFLAG_NORMAL
    | MDL_VFLAG_TANGENT4
    | MDL_VFLAG_TEXCOORD
    | MDL_VFLAG_TEXCOORD_VEC4
    | MDL_VFLAG_BLEND_INDICES
    | MDL_VFLAG_BLEND_WEIGHTS;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MdlVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub tex_coord: [f32; 2],
    pub tex_coord_extra: [f32; 2],
    pub blend_indices: [u32; 4],
    pub blend_weights: [f32; 4],
}

#[derive(Debug, Clone)]
pub struct MdlSubmesh {
    pub material_path: String,
    pub submesh_kind: u32,
    pub vertex_flags: u32,
    pub vertices: Vec<MdlVertex>,
    pub indices: Vec<u32>,
    pub wide_indices: bool,
}

impl MdlSubmesh {
    pub const fn is_empty(&self) -> bool {
        return self.vertices.is_empty() || self.indices.is_empty();
    }

    pub const fn is_skinned(&self) -> bool {
        return (self.vertex_flags & MDL_VFLAG_BLEND_INDICES) != 0
            && (self.vertex_flags & MDL_VFLAG_BLEND_WEIGHTS) != 0;
    }
}

#[derive(Debug, Clone)]
pub struct MdlBone {
    pub name: String,
    pub parent: i32,
    pub bind_local_matrix: [f32; 16],
}

#[derive(Debug, Clone)]
pub struct MdlSkeleton {
    pub bones: Vec<MdlBone>,
    pub default_local_poses: Option<Vec<[f32; 16]>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdlAnimationMode {
    Loop,
    Mirror,
    Single,
}

impl MdlAnimationMode {
    fn from_str_lossy(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "mirror" => return Self::Mirror,
            "single" => return Self::Single,
            _ => return Self::Loop,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MdlBoneKeyframe {
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Debug, Clone)]
pub struct MdlAnimation {
    pub id: u32,
    pub mode: MdlAnimationMode,
    pub fps: f32,
    pub frame_count: u32,
    pub bone_tracks: Vec<Vec<MdlBoneKeyframe>>,
    pub extra_tracks: Vec<Vec<f32>>,
    pub bone_alpha_tracks: Vec<Vec<f32>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MdlAttachment {
    pub bone_index: u16,
    pub name: String,
    pub local_matrix: [f32; 16],
}

#[derive(Debug, Clone)]
pub struct MdlFile {
    pub submeshes: Vec<MdlSubmesh>,
    pub skeleton: Option<MdlSkeleton>,
    pub attachments: Vec<MdlAttachment>,
    pub animations: Vec<MdlAnimation>,
}

impl MdlFile {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = BinReader::new(bytes);

        let mdlv_magic = r.read_nul_string(MAX_MAGIC_LEN, "MDLV magic")?;
        let mdlv_version = parse_mdl_magic_version(&mdlv_magic, "MDLV")?;
        let model_flags = r.read_u32("MDLV model_flags")?;
        let material_count = r.read_u32("MDLV material_count")?.max(1);
        if material_count > MAX_SUBMESHES {
            return Err(PkgError::OutOfBounds {
                context: format!(
                    "MDLV material_count {material_count} exceeds cap {MAX_SUBMESHES}"
                ),
            });
        }
        let submesh_count = r.read_u32("MDLV submesh_count")?;
        if submesh_count > MAX_SUBMESHES {
            return Err(PkgError::OutOfBounds {
                context: format!("MDLV submesh_count {submesh_count} exceeds cap {MAX_SUBMESHES}"),
            });
        }

        let mut submeshes = Vec::with_capacity(submesh_count as usize);
        for _ in 0..submesh_count {
            let material_path = r.read_nul_string(MAX_PATH_LEN, "MDLV submesh material_path")?;
            for _ in 1..material_count {
                let _alt_material =
                    r.read_nul_string(MAX_PATH_LEN, "MDLV submesh alt_material_path")?;
            }
            let submesh_kind = r.read_u32("MDLV submesh_kind")?;
            if submesh_kind == 2 {
                let _blend_channel_count = r.read_u32("MDLV submesh blend_channel_count")?;
            }
            let (_aabb_min, _aabb_max, vertex_flags) = if mdlv_version >= 17 {
                let aabb_min = [
                    r.read_f32("MDLV aabb_min.x")?,
                    r.read_f32("MDLV aabb_min.y")?,
                    r.read_f32("MDLV aabb_min.z")?,
                ];
                let aabb_max = [
                    r.read_f32("MDLV aabb_max.x")?,
                    r.read_f32("MDLV aabb_max.y")?,
                    r.read_f32("MDLV aabb_max.z")?,
                ];
                let vertex_flags = r.read_u32("MDLV vertex_flags")?;
                (aabb_min, aabb_max, vertex_flags)
            } else {
                ([0.0; 3], [0.0; 3], model_flags)
            };
            let unknown_bits = vertex_flags & !KNOWN_VERTEX_FLAGS;
            if unknown_bits != 0 {
                return Err(PkgError::UnsupportedMdlVertexFlags {
                    flags: vertex_flags,
                    unknown_bits,
                });
            }

            let stride = vertex_stride_for_flags(vertex_flags);
            if stride == 0 {
                return Err(PkgError::OutOfBounds {
                    context: format!(
                        "MDLV submesh `{material_path}` has zero-byte vertex stride (flags={vertex_flags:#010x})"
                    ),
                });
            }

            let vertex_bytes_len = r.read_u32("MDLV vertex_bytes_len")? as usize;
            if vertex_bytes_len > MAX_VERTEX_BYTES {
                return Err(PkgError::OutOfBounds {
                    context: format!(
                        "MDLV vertex_bytes_len {vertex_bytes_len} exceeds cap {MAX_VERTEX_BYTES}"
                    ),
                });
            }
            if !vertex_bytes_len.is_multiple_of(stride) {
                return Err(PkgError::OutOfBounds {
                    context: format!(
                        "MDLV vertex_bytes_len {vertex_bytes_len} is not a multiple of stride {stride} (flags={vertex_flags:#010x})"
                    ),
                });
            }
            let vbytes = r.read_exact(vertex_bytes_len, "MDLV vertex_data")?;
            let vertices = unpack_vertices(vbytes, vertex_flags, stride)?;

            let wide_indices = submesh_kind == 1;
            let index_bytes_len = r.read_u32("MDLV index_bytes_len")? as usize;
            let index_stride = if wide_indices { 4 } else { 2 };
            if index_bytes_len > MAX_INDEX_BYTES || !index_bytes_len.is_multiple_of(index_stride) {
                return Err(PkgError::OutOfBounds {
                    context: format!("MDLV index_bytes_len {index_bytes_len} invalid"),
                });
            }
            let ibytes = r.read_exact(index_bytes_len, "MDLV index_data")?;
            let mut indices = Vec::with_capacity(index_bytes_len / index_stride);
            if wide_indices {
                for chunk in ibytes.as_chunks::<4>().0 {
                    indices.push(u32::from_le_bytes(*chunk));
                }
            } else {
                for chunk in ibytes.as_chunks::<2>().0 {
                    indices.push(u32::from(u16::from_le_bytes(*chunk)));
                }
            }

            if mdlv_version >= 23 && r.remaining() >= 6 {
                let _trailer = r.read_exact(6, "MDLV0023 submesh trailer")?;
            }

            submeshes.push(MdlSubmesh {
                material_path,
                submesh_kind,
                vertex_flags,
                vertices,
                indices,
                wide_indices,
            });
        }

        let mut skeleton = None;
        let mut attachments = Vec::new();
        let mut animations = Vec::new();

        while r.remaining() >= 9 {
            let Some(peek) = r.peek_slice(4) else {
                break;
            };
            if peek == b"MDLS" {
                skeleton = Some(parse_mdls_section(&mut r)?);
            } else if peek == b"MDAT" {
                attachments = parse_mdat_section(&mut r)?;
            } else if peek == b"MDLA" {
                animations = parse_mdla_section(&mut r).unwrap_or_default();
            } else if let Some(rel) = find_next_mdl_section(&bytes[r.position()..]) {
                let target = r.position() + rel;
                r.seek(target, "skip MDLV morph/trailer to next MDL section")?;
            } else {
                break;
            }
        }

        return Ok(Self {
            submeshes,
            skeleton,
            attachments,
            animations,
        });
    }

    pub fn primary_submesh(&self) -> Option<&MdlSubmesh> {
        return self
            .submeshes
            .iter()
            .find(|s| s.submesh_kind == 0)
            .or_else(|| self.submeshes.first());
    }
}

fn parse_mdl_magic_version(magic: &str, expected: &'static str) -> Result<u32> {
    let Some(rest) = magic.strip_prefix(expected) else {
        return Err(PkgError::UnsupportedMdlMagic {
            expected,
            found: magic.to_string(),
        });
    };
    if rest.len() != 4 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PkgError::UnsupportedMdlMagic {
            expected,
            found: magic.to_string(),
        });
    }
    return rest.parse::<u32>().map_err(|_| {
        return PkgError::UnsupportedMdlMagic {
            expected,
            found: magic.to_string(),
        };
    });
}

fn find_next_mdl_section(tail: &[u8]) -> Option<usize> {
    if tail.len() < 9 {
        return None;
    }
    for i in 0..=(tail.len() - 9) {
        let s = &tail[i..i + 9];
        if (s.starts_with(b"MDLS") || s.starts_with(b"MDAT") || s.starts_with(b"MDLA"))
            && s[4..8].iter().all(u8::is_ascii_digit)
            && s[8] == 0
        {
            return Some(i);
        }
    }
    return None;
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub struct SyntheticMdlAnimation<'a> {
    pub id: u32,
    pub name: &'a str,
    pub mode: &'a str,
    pub fps: f32,
    pub frame_count: u32,
    pub bone_tracks: Vec<Vec<MdlBoneKeyframe>>,
}

#[cfg(test)]
pub fn build_synthetic_puppet_mdl(
    material_path: &str,
    vertices: &[MdlVertex],
    indices: &[u16],
    bones: &[(i32, [f32; 16], [f32; 16])],
    animations: &[SyntheticMdlAnimation<'_>],
) -> Vec<u8> {
    let mut out = Vec::new();
    let vflags = MDL_VFLAG_POSITION
        | MDL_VFLAG_NORMAL
        | MDL_VFLAG_TANGENT4
        | MDL_VFLAG_BLEND_INDICES
        | MDL_VFLAG_BLEND_WEIGHTS
        | MDL_VFLAG_TEXCOORD;

    out.extend_from_slice(b"MDLV0019\0");
    out.extend_from_slice(&vflags.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(material_path.as_bytes());
    out.push(0);
    out.extend_from_slice(&0u32.to_le_bytes());
    for _ in 0..6 {
        out.extend_from_slice(&0.0f32.to_le_bytes());
    }
    out.extend_from_slice(&vflags.to_le_bytes());
    let vbytes_len = (vertices.len() * 80) as u32;
    out.extend_from_slice(&vbytes_len.to_le_bytes());
    for v in vertices {
        for f in v.position {
            out.extend_from_slice(&f.to_le_bytes());
        }
        for f in v.normal {
            out.extend_from_slice(&f.to_le_bytes());
        }
        for f in v.tangent {
            out.extend_from_slice(&f.to_le_bytes());
        }
        for u in v.blend_indices {
            out.extend_from_slice(&u.to_le_bytes());
        }
        for f in v.blend_weights {
            out.extend_from_slice(&f.to_le_bytes());
        }
        for f in v.tex_coord {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }
    let ibytes_len = (indices.len() * 2) as u32;
    out.extend_from_slice(&ibytes_len.to_le_bytes());
    for idx in indices {
        out.extend_from_slice(&idx.to_le_bytes());
    }

    out.extend_from_slice(b"MDLS0002\0");
    let mdls_end_patch = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(bones.len() as u32).to_le_bytes());
    for (parent, bind_mat, _default_pose) in bones {
        out.push(0);
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&parent.to_le_bytes());
        out.extend_from_slice(&64u32.to_le_bytes());
        for f in bind_mat {
            out.extend_from_slice(&f.to_le_bytes());
        }
        out.extend_from_slice(b"{}\0");
    }
    out.extend_from_slice(&[0u8, 0u8, 1u8]);
    for (_parent, _bind_mat, default_pose) in bones {
        for f in default_pose {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }
    let mdls_end = out.len() as u32;
    out[mdls_end_patch..mdls_end_patch + 4].copy_from_slice(&mdls_end.to_le_bytes());

    if !animations.is_empty() {
        out.extend_from_slice(b"MDLA0005\0");
        let mdla_end_patch = out.len();
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(animations.len() as u32).to_le_bytes());
        for anim in animations {
            out.extend_from_slice(&anim.id.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(anim.name.as_bytes());
            out.push(0);
            out.extend_from_slice(anim.mode.as_bytes());
            out.push(0);
            out.extend_from_slice(&anim.fps.to_le_bytes());
            out.extend_from_slice(&anim.frame_count.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(anim.bone_tracks.len() as u32).to_le_bytes());
            for track in &anim.bone_tracks {
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&((track.len() * 36) as u32).to_le_bytes());
                for kf in track {
                    for f in kf.position {
                        out.extend_from_slice(&f.to_le_bytes());
                    }
                    for f in kf.rotation {
                        out.extend_from_slice(&f.to_le_bytes());
                    }
                    for f in kf.scale {
                        out.extend_from_slice(&f.to_le_bytes());
                    }
                }
            }
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&[0u8; 30]);
        }
        let mdla_end = out.len() as u32;
        out[mdla_end_patch..mdla_end_patch + 4].copy_from_slice(&mdla_end.to_le_bytes());
    }

    out.push(0);
    return out;
}
