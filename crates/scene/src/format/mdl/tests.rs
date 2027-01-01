use super::*;

fn translation_mat4(tx: f32, ty: f32, tz: f32) -> [f32; 16] {
    return [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, tx, ty, tz, 1.0,
    ];
}

#[test]
fn round_trips_synthetic_skinned_puppet_with_skeleton_and_animation() {
    let verts = vec![
        MdlVertex {
            position: [-10.0, 10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            tex_coord: [0.0, 0.0],
            tex_coord_extra: [0.0, 0.0],
            blend_indices: [0, 1, 0, 0],
            blend_weights: [0.75, 0.25, 0.0, 0.0],
        },
        MdlVertex {
            position: [10.0, 10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            tex_coord: [1.0, 0.0],
            tex_coord_extra: [0.0, 0.0],
            blend_indices: [1, 0, 0, 0],
            blend_weights: [1.0, 0.0, 0.0, 0.0],
        },
        MdlVertex {
            position: [0.0, -10.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            tex_coord: [0.5, 1.0],
            tex_coord_extra: [0.0, 0.0],
            blend_indices: [0, 0, 0, 0],
            blend_weights: [1.0, 0.0, 0.0, 0.0],
        },
    ];
    let bones = vec![
        (
            -1,
            translation_mat4(-50.0, 0.0, 0.0),
            translation_mat4(10.0, 0.0, 0.0),
        ),
        (
            0,
            translation_mat4(-20.0, 5.0, 0.0),
            translation_mat4(15.0, 5.0, 0.0),
        ),
    ];
    let kf0 = MdlBoneKeyframe {
        position: [10.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0],
        scale: [1.0, 1.0, 1.0],
    };
    let kf1 = MdlBoneKeyframe {
        position: [15.0, 5.0, 0.0],
        rotation: [0.0, 0.0, 0.1],
        scale: [1.0, 1.0, 1.0],
    };
    let bytes = build_synthetic_puppet_mdl(
        "materials/puppet.json",
        &verts,
        &[0, 1, 2],
        &bones,
        &[SyntheticMdlAnimation {
            id: 42,
            name: "Idle",
            mode: "mirror",
            fps: 30.0,
            frame_count: 1,
            bone_tracks: vec![vec![kf0, kf0], vec![kf1, kf1]],
        }],
    );

    let parsed = MdlFile::from_bytes(&bytes).expect("parse synthetic puppet MDL");
    assert_eq!(parsed.submeshes.len(), 1);
    let sub = parsed.primary_submesh().unwrap();
    assert!(sub.is_skinned());
    assert_eq!(sub.material_path, "materials/puppet.json");
    assert_eq!(sub.vertices.len(), 3);
    assert_eq!(sub.indices, vec![0, 1, 2]);
    assert_eq!(sub.vertices[0].blend_indices, [0, 1, 0, 0]);
    assert!((sub.vertices[0].blend_weights[0] - 0.75).abs() < 1e-6);

    let skel = parsed.skeleton.expect("skeleton present");
    assert_eq!(skel.bones.len(), 2);
    assert_eq!(skel.bones[0].parent, -1);
    assert_eq!(skel.bones[1].parent, 0);
    assert!((skel.bones[0].bind_local_matrix[12] - (-50.0)).abs() < 1e-6);
    let poses = skel.default_local_poses.expect("default poses present");
    assert!((poses[0][12] - 10.0).abs() < 1e-6);
    assert!((poses[1][12] - 15.0).abs() < 1e-6);

    assert_eq!(parsed.animations.len(), 1);
    let anim = &parsed.animations[0];
    assert_eq!(anim.id, 42);
    assert_eq!(anim.mode, MdlAnimationMode::Mirror);
    assert_eq!(anim.bone_tracks.len(), 2);
    assert_eq!(anim.bone_tracks[1].len(), 2);
    assert!((anim.bone_tracks[1][0].rotation[2] - 0.1).abs() < 1e-6);
}

#[test]
fn rejects_unknown_vertex_flags_and_bad_magic() {
    assert!(matches!(
        MdlFile::from_bytes(b"BADMAGIC\0"),
        Err(PkgError::UnsupportedMdlMagic { .. })
    ));

    let mut bad_flags = Vec::new();
    bad_flags.extend_from_slice(b"MDLV0019\0");
    bad_flags.extend_from_slice(&1u32.to_le_bytes());
    bad_flags.extend_from_slice(&1u32.to_le_bytes());
    bad_flags.extend_from_slice(&1u32.to_le_bytes());
    bad_flags.extend_from_slice(b"mat.json\0");
    bad_flags.extend_from_slice(&0u32.to_le_bytes());
    bad_flags.extend_from_slice(&[0u8; 24]);
    bad_flags.extend_from_slice(&0x0000_1001u32.to_le_bytes());
    assert!(matches!(
        MdlFile::from_bytes(&bad_flags),
        Err(PkgError::UnsupportedMdlVertexFlags {
            unknown_bits: 0x0000_1000,
            ..
        })
    ));
}

#[test]
fn parses_legacy_mdlv0014_and_multi_submesh_mdlv0023_3d_models() {
    let mut v14 = Vec::new();
    let flags_3d = MDL_VFLAG_POSITION | MDL_VFLAG_NORMAL | MDL_VFLAG_TANGENT4 | MDL_VFLAG_TEXCOORD;
    v14.extend_from_slice(b"MDLV0014\0");
    v14.extend_from_slice(&flags_3d.to_le_bytes());
    v14.extend_from_slice(&2u32.to_le_bytes());
    v14.extend_from_slice(&1u32.to_le_bytes());
    v14.extend_from_slice(b"materials/primary.json\0");
    v14.extend_from_slice(b"materials/alt_skin.json\0");
    v14.extend_from_slice(&0u32.to_le_bytes());
    v14.extend_from_slice(&(3u32 * 48).to_le_bytes());
    for i in 0..3 {
        let x = i as f32;
        for f in [x, 1.0, -2.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.5, 0.25] {
            v14.extend_from_slice(&f.to_le_bytes());
        }
    }
    v14.extend_from_slice(&6u32.to_le_bytes());
    for idx in [0u16, 1, 2] {
        v14.extend_from_slice(&idx.to_le_bytes());
    }
    v14.push(0);

    let parsed14 = MdlFile::from_bytes(&v14).expect("parse MDLV0014");
    assert_eq!(parsed14.submeshes.len(), 1);
    assert_eq!(
        parsed14.submeshes[0].material_path,
        "materials/primary.json"
    );
    assert_eq!(parsed14.submeshes[0].vertices.len(), 3);
    assert_eq!(parsed14.submeshes[0].vertices[2].position, [2.0, 1.0, -2.0]);
    assert_eq!(parsed14.submeshes[0].vertices[2].normal, [0.0, 1.0, 0.0]);
    assert_eq!(parsed14.submeshes[0].indices, vec![0, 1, 2]);

    let mut v23 = Vec::new();
    v23.extend_from_slice(b"MDLV0023\0");
    v23.extend_from_slice(&flags_3d.to_le_bytes());
    v23.extend_from_slice(&1u32.to_le_bytes());
    v23.extend_from_slice(&2u32.to_le_bytes());
    for mat in ["materials/head.json", "materials/headphones.json"] {
        v23.extend_from_slice(mat.as_bytes());
        v23.push(0);
        v23.extend_from_slice(&0u32.to_le_bytes());
        for f in [-1.0f32, -1.0, -1.0, 1.0, 1.0, 1.0] {
            v23.extend_from_slice(&f.to_le_bytes());
        }
        v23.extend_from_slice(&flags_3d.to_le_bytes());
        v23.extend_from_slice(&(3u32 * 48).to_le_bytes());
        for _ in 0..3 {
            for f in [
                0.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0,
            ] {
                v23.extend_from_slice(&f.to_le_bytes());
            }
        }
        v23.extend_from_slice(&6u32.to_le_bytes());
        for idx in [0u16, 1, 2] {
            v23.extend_from_slice(&idx.to_le_bytes());
        }
        v23.extend_from_slice(&[0u8; 6]);
    }
    v23.push(0);

    let parsed23 = MdlFile::from_bytes(&v23).expect("parse multi-submesh MDLV0023");
    assert_eq!(parsed23.submeshes.len(), 2);
    assert_eq!(parsed23.submeshes[0].material_path, "materials/head.json");
    assert_eq!(
        parsed23.submeshes[1].material_path,
        "materials/headphones.json"
    );
}

#[test]
fn parses_mdlv0023_position4_morph_puppet_with_skeleton() {
    let vflags = MDL_VFLAG_POSITION4
        | MDL_VFLAG_NORMAL
        | MDL_VFLAG_TANGENT4
        | MDL_VFLAG_BLEND_INDICES
        | MDL_VFLAG_BLEND_WEIGHTS
        | MDL_VFLAG_TEXCOORD;
    assert_eq!(vflags, 0x0181_000E);

    let mut out = Vec::new();
    out.extend_from_slice(b"MDLV0023\0");
    out.extend_from_slice(&vflags.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(b"materials/sl_puppet.json\0");
    out.extend_from_slice(&0u32.to_le_bytes());
    for _ in 0..6 {
        out.extend_from_slice(&0.0f32.to_le_bytes());
    }
    out.extend_from_slice(&vflags.to_le_bytes());
    out.extend_from_slice(&(3u32 * 84).to_le_bytes());
    for i in 0..3 {
        let x = i as f32 * 10.0;
        for f in [x, 5.0, -1.0, 1.0] {
            out.extend_from_slice(&f.to_le_bytes());
        }
        for f in [0.0f32, 0.0, 1.0] {
            out.extend_from_slice(&f.to_le_bytes());
        }
        for f in [1.0f32, 0.0, 0.0, 1.0] {
            out.extend_from_slice(&f.to_le_bytes());
        }
        for u in [0u32, 0, 0, 0] {
            out.extend_from_slice(&u.to_le_bytes());
        }
        for f in [1.0f32, 0.0, 0.0, 0.0] {
            out.extend_from_slice(&f.to_le_bytes());
        }
        for f in [0.25f32, 0.75] {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }
    out.extend_from_slice(&6u32.to_le_bytes());
    for idx in [0u16, 1, 2] {
        out.extend_from_slice(&idx.to_le_bytes());
    }

    out.extend_from_slice(&[0xABu8; 37]);

    out.extend_from_slice(b"MDLS0002\0");
    let mdls_end_patch = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(b"root\0");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(-1i32).to_le_bytes());
    out.extend_from_slice(&64u32.to_le_bytes());
    for f in translation_mat4(12.0, -4.0, 0.0) {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out.extend_from_slice(b"{}\0");
    out.extend_from_slice(&[0u8, 0u8, 0u8]);
    let mdls_end = out.len() as u32;
    out[mdls_end_patch..mdls_end_patch + 4].copy_from_slice(&mdls_end.to_le_bytes());
    out.push(0);

    let parsed = MdlFile::from_bytes(&out).expect("parse MDLV0023 POSITION4 morph puppet");
    let sub = parsed.primary_submesh().expect("primary submesh");
    assert!(sub.is_skinned());
    assert_eq!(sub.vertices.len(), 3);
    assert_eq!(sub.vertices[2].position, [20.0, 5.0, -1.0]);
    assert_eq!(sub.vertices[2].tex_coord, [0.25, 0.75]);
    let skel = parsed
        .skeleton
        .expect("skeleton found past MDLV0023 morph bytes");
    assert_eq!(skel.bones.len(), 1);
    assert!((skel.bones[0].bind_local_matrix[12] - 12.0).abs() < 1e-6);
}

#[test]
fn parses_mdla0006_with_bone_alpha_morph_and_extra_tracks() {
    let mut out = build_synthetic_puppet_mdl(
        "materials/test.json",
        &[MdlVertex {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            tex_coord: [0.0, 0.0],
            tex_coord_extra: [0.0, 0.0],
            blend_indices: [0; 4],
            blend_weights: [1.0, 0.0, 0.0, 0.0],
        }],
        &[0, 0, 0],
        &[(
            -1,
            translation_mat4(0.0, 0.0, 0.0),
            translation_mat4(0.0, 0.0, 0.0),
        )],
        &[],
    );
    out.pop();
    out.extend_from_slice(b"MDLA0006\0");
    let end_patch = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());

    for (clip_id, name, has_morph, has_extra, alpha_v1) in [
        (1678u32, "h", 1u8, 1u8, 0.7f32),
        (2078u32, "act", 0u8, 0u8, 0.25f32),
    ] {
        out.extend_from_slice(&clip_id.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(b"loop\0");
        out.extend_from_slice(&30.0f32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&72u32.to_le_bytes());
        for kf in [
            [0.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            [5.0, 0.0, 0.0, 0.0, 0.0, 0.2, 1.0, 1.0, 1.0],
        ] {
            for f in kf {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.push(1);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&1.0f32.to_le_bytes());
        out.extend_from_slice(&alpha_v1.to_le_bytes());
        out.push(has_morph);
        if has_morph != 0 {
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&0x1234_5678u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&8u32.to_le_bytes());
            out.extend_from_slice(&[0u8; 8]);
        }
        out.extend_from_slice(&[0u8; 24]);
        out.push(has_extra);
        if has_extra != 0 {
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&8u32.to_le_bytes());
            out.extend_from_slice(&[0u8; 8]);
        }
        out.extend_from_slice(&0u32.to_le_bytes());
    }

    let sec_end = out.len() as u32;
    out[end_patch..end_patch + 4].copy_from_slice(&sec_end.to_le_bytes());
    out.push(0);

    let parsed = MdlFile::from_bytes(&out).expect("parse MDLA0006 clips");
    assert_eq!(parsed.animations.len(), 2);
    assert_eq!(parsed.animations[0].id, 1678);
    assert_eq!(parsed.animations[0].bone_alpha_tracks.len(), 1);
    assert!((parsed.animations[0].bone_alpha_tracks[0][1] - 0.7).abs() < 1e-6);
    assert_eq!(parsed.animations[1].id, 2078);
    assert!((parsed.animations[1].bone_alpha_tracks[0][1] - 0.25).abs() < 1e-6);
}

#[test]
fn parses_mdat0001_attachments_before_mdla() {
    let mut out = build_synthetic_puppet_mdl(
        "materials/test.json",
        &[MdlVertex {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            tex_coord: [0.0, 0.0],
            tex_coord_extra: [0.0, 0.0],
            blend_indices: [0; 4],
            blend_weights: [1.0, 0.0, 0.0, 0.0],
        }],
        &[0, 0, 0],
        &[
            (
                -1,
                translation_mat4(0.0, 0.0, 0.0),
                translation_mat4(0.0, 0.0, 0.0),
            ),
            (
                0,
                translation_mat4(10.0, 200.0, 0.0),
                translation_mat4(10.0, 200.0, 0.0),
            ),
        ],
        &[],
    );
    out.pop();
    out.extend_from_slice(b"MDAT0001\0");
    let end_patch = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());

    for (bone_idx, name, tx, ty) in [
        (0u16, "Attachment", -0.15f32, -0.10f32),
        (1, "head", -32.5, 116.4),
    ] {
        out.extend_from_slice(&bone_idx.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        for f in translation_mat4(tx, ty, 0.0) {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }
    let sec_end = out.len() as u32;
    out[end_patch..end_patch + 4].copy_from_slice(&sec_end.to_le_bytes());
    out.push(0);

    let parsed = MdlFile::from_bytes(&out).expect("parse MDAT0001");
    assert_eq!(parsed.attachments.len(), 2);
    assert_eq!(parsed.attachments[0].bone_index, 0);
    assert_eq!(parsed.attachments[0].name, "Attachment");
    assert!((parsed.attachments[0].local_matrix[12] - (-0.15)).abs() < 1e-5);
    assert_eq!(parsed.attachments[1].bone_index, 1);
    assert_eq!(parsed.attachments[1].name, "head");
    assert!((parsed.attachments[1].local_matrix[12] - (-32.5)).abs() < 1e-5);
    assert!((parsed.attachments[1].local_matrix[13] - 116.4).abs() < 1e-5);
}

#[test]
fn parses_wide_u32_indices_for_kind_one_submeshes() {
    let flags_3d = MDL_VFLAG_POSITION;
    let mut out = Vec::new();
    out.extend_from_slice(b"MDLV0023\0");
    out.extend_from_slice(&flags_3d.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(b"materials/wide.json\0");
    out.extend_from_slice(&1u32.to_le_bytes());
    for f in [-1.0f32, -1.0, -1.0, 1.0, 1.0, 1.0] {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out.extend_from_slice(&flags_3d.to_le_bytes());
    out.extend_from_slice(&(3u32 * 12).to_le_bytes());
    for i in 0..3 {
        for f in [i as f32, 0.0, 0.0] {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }
    let wide = [0u32, 70000, 2];
    out.extend_from_slice(&((wide.len() * 4) as u32).to_le_bytes());
    for idx in wide {
        out.extend_from_slice(&idx.to_le_bytes());
    }
    out.extend_from_slice(&[0u8; 6]);
    out.push(0);

    let parsed = MdlFile::from_bytes(&out).expect("parse wide-index MDLV0023");
    assert_eq!(parsed.submeshes.len(), 1);
    let sub = &parsed.submeshes[0];
    assert_eq!(sub.submesh_kind, 1);
    assert!(sub.wide_indices);
    assert_eq!(sub.indices, vec![0, 70000, 2]);
    assert_eq!(sub.vertices.len(), 3);
}
