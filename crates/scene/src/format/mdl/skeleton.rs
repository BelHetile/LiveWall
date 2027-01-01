use crate::format::error::{PkgError, Result};
use crate::format::reader::BinReader;

use super::{
    MAX_MAGIC_LEN, MAX_PATH_LEN, MdlAnimation, MdlAnimationMode, MdlAttachment, MdlBone,
    MdlBoneKeyframe, MdlSkeleton, parse_mdl_magic_version,
};

const MAX_JSON_LEN: usize = 64 * 1024;
const MAX_BONES: u32 = 1024;
const MAX_ATTACHMENTS: u16 = 512;
const MAX_ANIMATIONS: u32 = 1024;
const MAX_TRACK_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn parse_mdls_section(r: &mut BinReader<'_>) -> Result<MdlSkeleton> {
    let magic = r.read_nul_string(MAX_MAGIC_LEN, "MDLS magic")?;
    let _mdls_version = parse_mdl_magic_version(&magic, "MDLS")?;
    let section_end = r.read_u32("MDLS section_end_offset")? as usize;
    let bone_count = r.read_u32("MDLS bone_count")?;
    if bone_count > MAX_BONES {
        return Err(PkgError::OutOfBounds {
            context: format!("MDLS bone_count {bone_count} exceeds cap {MAX_BONES}"),
        });
    }

    let mut bones = Vec::with_capacity(bone_count as usize);
    for _ in 0..bone_count {
        let name = r.read_nul_string(MAX_PATH_LEN, "MDLS bone name")?;
        let _flags = r.read_u32("MDLS bone flags")?;
        let parent = r.read_i32("MDLS bone parent")?;
        let matrix_bytes = r.read_u32("MDLS bone matrix_byte_size")?;
        if matrix_bytes != 64 {
            return Err(PkgError::OutOfBounds {
                context: format!("MDLS bone `{name}` matrix_byte_size {matrix_bytes} != 64"),
            });
        }
        let mut bind_local_matrix = [0.0f32; 16];
        for slot in &mut bind_local_matrix {
            *slot = r.read_f32("MDLS bone bind_local_matrix")?;
        }
        let _constraints_json = r.read_nul_string(MAX_JSON_LEN, "MDLS bone constraints_json")?;
        bones.push(MdlBone {
            name,
            parent,
            bind_local_matrix,
        });
    }

    let mut default_local_poses = None;
    if section_end >= r.position() + 3 {
        let _flag0 = r.read_u8("MDLS tail flag0")?;
        let _flag1 = r.read_u8("MDLS tail flag1")?;
        let has_default_pose = r.read_u8("MDLS tail has_default_pose")?;
        let needed = (bone_count as usize).saturating_mul(64);
        if has_default_pose != 0 && section_end >= r.position() + needed {
            let mut poses = Vec::with_capacity(bone_count as usize);
            for _ in 0..bone_count {
                let mut m = [0.0f32; 16];
                for slot in &mut m {
                    *slot = r.read_f32("MDLS default_local_pose")?;
                }
                poses.push(m);
            }
            default_local_poses = Some(poses);
        }
    }

    if section_end >= r.position() {
        r.seek(section_end, "MDLS section_end_offset")?;
    }

    return Ok(MdlSkeleton {
        bones,
        default_local_poses,
    });
}

pub(super) fn parse_mdat_section(r: &mut BinReader<'_>) -> Result<Vec<MdlAttachment>> {
    let magic = r.read_nul_string(MAX_MAGIC_LEN, "MDAT magic")?;
    let _mdat_version = parse_mdl_magic_version(&magic, "MDAT")?;
    let section_end = r.read_u32("MDAT section_end_offset")? as usize;
    let attachment_count = r.read_u16("MDAT attachment_count")?;
    if attachment_count > MAX_ATTACHMENTS {
        return Err(PkgError::OutOfBounds {
            context: format!(
                "MDAT attachment_count {attachment_count} exceeds cap {MAX_ATTACHMENTS}"
            ),
        });
    }

    let mut attachments = Vec::with_capacity(attachment_count as usize);
    for _ in 0..attachment_count {
        let bone_index = r.read_u16("MDAT attachment bone_index")?;
        let name = r.read_nul_string(MAX_PATH_LEN, "MDAT attachment name")?;
        let mut local_matrix = [0.0f32; 16];
        for slot in &mut local_matrix {
            *slot = r.read_f32("MDAT attachment local_matrix")?;
        }
        attachments.push(MdlAttachment {
            bone_index,
            name,
            local_matrix,
        });
    }

    if section_end >= r.position() {
        r.seek(section_end, "MDAT section_end_offset")?;
    }

    return Ok(attachments);
}

pub(super) fn parse_mdla_section(r: &mut BinReader<'_>) -> Result<Vec<MdlAnimation>> {
    let magic = r.read_nul_string(MAX_MAGIC_LEN, "MDLA magic")?;
    let mdla_version = parse_mdl_magic_version(&magic, "MDLA")?;
    let section_end = r.read_u32("MDLA section_end_offset")? as usize;
    let anim_count = r.read_u32("MDLA animation_count")?;
    if anim_count > MAX_ANIMATIONS {
        return Err(PkgError::OutOfBounds {
            context: format!("MDLA animation_count {anim_count} exceeds cap {MAX_ANIMATIONS}"),
        });
    }

    let mut animations = Vec::with_capacity(anim_count as usize);
    for _ in 0..anim_count {
        let id = r.read_u32("MDLA anim id")?;
        let _unk0 = r.read_u32("MDLA anim unk0")?;
        let name = r.read_nul_string(MAX_PATH_LEN, "MDLA anim name")?;
        let mode_str = r.read_nul_string(MAX_MAGIC_LEN, "MDLA anim mode")?;
        let mode = MdlAnimationMode::from_str_lossy(&mode_str);
        let fps = r.read_f32("MDLA anim fps")?;
        let frame_count = r.read_u32("MDLA anim frame_count")?;
        let _unk1 = r.read_u32("MDLA anim unk1")?;
        let bone_track_count = r.read_u32("MDLA anim bone_track_count")?;
        if bone_track_count > MAX_BONES {
            return Err(PkgError::OutOfBounds {
                context: format!(
                    "MDLA anim `{name}` bone_track_count {bone_track_count} exceeds cap {MAX_BONES}"
                ),
            });
        }

        let mut bone_tracks = Vec::with_capacity(bone_track_count as usize);
        for _ in 0..bone_track_count {
            let _track_unk = r.read_u32("MDLA bone_track unk")?;
            let byte_len = r.read_u32("MDLA bone_track byte_len")? as usize;
            if byte_len > MAX_TRACK_BYTES || !byte_len.is_multiple_of(36) {
                return Err(PkgError::OutOfBounds {
                    context: format!(
                        "MDLA anim `{name}` bone_track byte_len {byte_len} invalid (not multiple of 36)"
                    ),
                });
            }
            let raw = r.read_exact(byte_len, "MDLA bone_track frames")?;
            let mut tr = BinReader::new(raw);
            let kf_count = byte_len / 36;
            let mut frames = Vec::with_capacity(kf_count);
            for _ in 0..kf_count {
                frames.push(MdlBoneKeyframe {
                    position: [
                        tr.read_f32("kf pos.x")?,
                        tr.read_f32("kf pos.y")?,
                        tr.read_f32("kf pos.z")?,
                    ],
                    rotation: [
                        tr.read_f32("kf rot.x")?,
                        tr.read_f32("kf rot.y")?,
                        tr.read_f32("kf rot.z")?,
                    ],
                    scale: [
                        tr.read_f32("kf scale.x")?,
                        tr.read_f32("kf scale.y")?,
                        tr.read_f32("kf scale.z")?,
                    ],
                });
            }
            bone_tracks.push(frames);
        }

        let extra_track_count = r.read_u32("MDLA anim extra_track_count")?;
        if extra_track_count > MAX_BONES {
            return Err(PkgError::OutOfBounds {
                context: format!(
                    "MDLA anim `{name}` extra_track_count {extra_track_count} exceeds cap"
                ),
            });
        }
        let mut extra_tracks = Vec::with_capacity(extra_track_count as usize);
        for _ in 0..extra_track_count {
            let _eunk = r.read_u32("MDLA extra_track unk")?;
            let byte_len = r.read_u32("MDLA extra_track byte_len")? as usize;
            if byte_len > MAX_TRACK_BYTES || !byte_len.is_multiple_of(4) {
                return Err(PkgError::OutOfBounds {
                    context: format!("MDLA anim `{name}` extra_track byte_len {byte_len} invalid"),
                });
            }
            let raw = r.read_exact(byte_len, "MDLA extra_track values")?;
            let mut vals = Vec::with_capacity(byte_len / 4);
            for chunk in raw.as_chunks::<4>().0 {
                vals.push(f32::from_le_bytes(*chunk));
            }
            extra_tracks.push(vals);
        }

        let mut bone_alpha_tracks = Vec::new();
        if mdla_version >= 6 {
            if section_end > r.position() {
                let has_alpha = r.read_u8("MDLA0006 has_alpha")?;
                if has_alpha != 0 {
                    bone_alpha_tracks.reserve(bone_track_count as usize);
                    for _ in 0..bone_track_count {
                        let _aunk = r.read_u32("MDLA0006 bone_alpha unk")?;
                        let byte_len = r.read_u32("MDLA0006 bone_alpha byte_len")? as usize;
                        if byte_len > MAX_TRACK_BYTES || !byte_len.is_multiple_of(4) {
                            return Err(PkgError::OutOfBounds {
                                context: format!(
                                    "MDLA0006 anim `{name}` bone_alpha byte_len {byte_len} invalid"
                                ),
                            });
                        }
                        let raw = r.read_exact(byte_len, "MDLA0006 bone_alpha values")?;
                        let mut vals = Vec::with_capacity(byte_len / 4);
                        for chunk in raw.as_chunks::<4>().0 {
                            vals.push(f32::from_le_bytes(*chunk));
                        }
                        bone_alpha_tracks.push(vals);
                    }
                }
            }
            if section_end > r.position() {
                let has_morph = r.read_u8("MDLA0006 has_morph")?;
                if has_morph != 0 {
                    let morph_count = r.read_u32("MDLA0006 morph_count")?;
                    if morph_count > MAX_BONES {
                        return Err(PkgError::OutOfBounds {
                            context: format!(
                                "MDLA0006 anim `{name}` morph_count {morph_count} exceeds cap"
                            ),
                        });
                    }
                    for _ in 0..morph_count {
                        let _hash = r.read_u32("MDLA0006 morph hash")?;
                        let _munk = r.read_u32("MDLA0006 morph unk")?;
                        let byte_len = r.read_u32("MDLA0006 morph byte_len")? as usize;
                        if byte_len > MAX_TRACK_BYTES {
                            return Err(PkgError::OutOfBounds {
                                context: format!(
                                    "MDLA0006 anim `{name}` morph byte_len {byte_len} exceeds cap"
                                ),
                            });
                        }
                        let _raw = r.read_exact(byte_len, "MDLA0006 morph values")?;
                    }
                }
            }
            if section_end >= r.position() + 25 {
                let _reserved = r.read_exact(24, "MDLA0006 clip reserved")?;
                let has_extra_bone_block = r.read_u8("MDLA0006 has_extra_bone_block")?;
                if has_extra_bone_block != 0 {
                    for _ in 0..bone_track_count {
                        let _xunk = r.read_u32("MDLA0006 extra_bone unk")?;
                        let byte_len = r.read_u32("MDLA0006 extra_bone byte_len")? as usize;
                        if byte_len > MAX_TRACK_BYTES {
                            return Err(PkgError::OutOfBounds {
                                context: format!(
                                    "MDLA0006 anim `{name}` extra_bone byte_len {byte_len} exceeds cap"
                                ),
                            });
                        }
                        let _raw = r.read_exact(byte_len, "MDLA0006 extra_bone values")?;
                    }
                }
            }
            if section_end >= r.position() + 4 {
                let _tail = r.read_u32("MDLA0006 clip tail")?;
            }
        } else if mdla_version == 5 && section_end >= r.position() + 30 {
            let _clip_trailer = r.read_exact(30, "MDLA0005 clip trailer")?;
        }

        animations.push(MdlAnimation {
            id,
            mode,
            fps,
            frame_count,
            bone_tracks,
            extra_tracks,
            bone_alpha_tracks,
        });
    }

    if section_end >= r.position() {
        r.seek(section_end, "MDLA section_end_offset")?;
    }

    return Ok(animations);
}
