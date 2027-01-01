use std::mem::size_of;

use super::camera::CameraTransforms;

#[derive(Debug, Clone, Copy)]
pub(super) struct Mat4(pub(super) [f32; 16]);

impl Mat4 {
    pub(super) const fn identity() -> Self {
        return Self([
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ]);
    }

    pub(super) fn mul(a: Self, b: Self) -> Self {
        let mut out = [0.0f32; 16];
        for col in 0..4 {
            for row in 0..4 {
                let mut sum = 0.0f32;
                for k in 0..4 {
                    sum += a.0[k * 4 + row] * b.0[col * 4 + k];
                }
                out[col * 4 + row] = sum;
            }
        }
        return Self(out);
    }

    pub(super) fn translate(x: f32, y: f32, z: f32) -> Self {
        return Self([
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, x, y, z, 1.0,
        ]);
    }

    pub(super) fn scale(x: f32, y: f32, z: f32) -> Self {
        return Self([
            x, 0.0, 0.0, 0.0, 0.0, y, 0.0, 0.0, 0.0, 0.0, z, 0.0, 0.0, 0.0, 0.0, 1.0,
        ]);
    }

    pub(super) fn rotate_euler_xyz(rx: f32, ry: f32, rz: f32) -> Self {
        let (sx, cx) = rx.sin_cos();
        let (sy, cy) = ry.sin_cos();
        let (sz, cz) = rz.sin_cos();

        let rot_x = Self([
            1.0, 0.0, 0.0, 0.0, 0.0, cx, sx, 0.0, 0.0, -sx, cx, 0.0, 0.0, 0.0, 0.0, 1.0,
        ]);
        let rot_y = Self([
            cy, 0.0, -sy, 0.0, 0.0, 1.0, 0.0, 0.0, sy, 0.0, cy, 0.0, 0.0, 0.0, 0.0, 1.0,
        ]);
        let rot_z = Self([
            cz, sz, 0.0, 0.0, -sz, cz, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ]);
        return Self::mul(Self::mul(rot_z, rot_y), rot_x);
    }

    pub(super) fn invert(&self) -> Option<Self> {
        let m = &self.0;
        let mut inv = [0.0f32; 16];

        inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
            + m[9] * m[7] * m[14]
            + m[13] * m[6] * m[11]
            - m[13] * m[7] * m[10];
        inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
            - m[8] * m[7] * m[14]
            - m[12] * m[6] * m[11]
            + m[12] * m[7] * m[10];
        inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
            + m[8] * m[7] * m[13]
            + m[12] * m[5] * m[11]
            - m[12] * m[7] * m[9];
        inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
            - m[8] * m[6] * m[13]
            - m[12] * m[5] * m[10]
            + m[12] * m[6] * m[9];

        inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
            - m[9] * m[3] * m[14]
            - m[13] * m[2] * m[11]
            + m[13] * m[3] * m[10];
        inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
            + m[8] * m[3] * m[14]
            + m[12] * m[2] * m[11]
            - m[12] * m[3] * m[10];
        inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
            - m[8] * m[3] * m[13]
            - m[12] * m[1] * m[11]
            + m[12] * m[3] * m[9];
        inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
            + m[8] * m[2] * m[13]
            + m[12] * m[1] * m[10]
            - m[12] * m[2] * m[9];

        inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
            + m[5] * m[3] * m[14]
            + m[13] * m[2] * m[7]
            - m[13] * m[3] * m[6];
        inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
            - m[4] * m[3] * m[14]
            - m[12] * m[2] * m[7]
            + m[12] * m[3] * m[6];
        inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
            + m[4] * m[3] * m[13]
            + m[12] * m[1] * m[7]
            - m[12] * m[3] * m[5];
        inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
            - m[4] * m[2] * m[13]
            - m[12] * m[1] * m[6]
            + m[12] * m[2] * m[5];

        inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
            - m[5] * m[3] * m[10]
            - m[9] * m[2] * m[7]
            + m[9] * m[3] * m[6];
        inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
            + m[4] * m[3] * m[10]
            + m[8] * m[2] * m[7]
            - m[8] * m[3] * m[6];
        inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
            - m[4] * m[3] * m[9]
            - m[8] * m[1] * m[7]
            + m[8] * m[3] * m[5];
        inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
            + m[4] * m[2] * m[9]
            + m[8] * m[1] * m[6]
            - m[8] * m[2] * m[5];

        let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
        if det.abs() <= 1e-12 || !det.is_finite() {
            return None;
        }
        let inv_det = 1.0 / det;
        for v in &mut inv {
            *v *= inv_det;
        }
        return Some(Self(inv));
    }

    pub(super) fn ortho_wgpu(
        left: f32,
        right: f32,
        bottom: f32,
        top: f32,
        near: f32,
        far: f32,
    ) -> Self {
        let rl = (right - left).max(1e-5);
        let tb = (top - bottom).max(1e-5);
        let fn_d = (far - near).max(1e-5);
        return Self([
            2.0 / rl,
            0.0,
            0.0,
            0.0,
            0.0,
            2.0 / tb,
            0.0,
            0.0,
            0.0,
            0.0,
            -1.0 / fn_d,
            0.0,
            -(right + left) / rl,
            -(top + bottom) / tb,
            -near / fn_d,
            1.0,
        ]);
    }

    pub(super) fn look_at_rh(eye: [f32; 3], center: [f32; 3], up: [f32; 3]) -> Self {
        let (s, u, f) = camera_axes((eye, center, up));
        let tx = -(s[0] * eye[0] + s[1] * eye[1] + s[2] * eye[2]);
        let ty = -(u[0] * eye[0] + u[1] * eye[1] + u[2] * eye[2]);
        let tz = f[0] * eye[0] + f[1] * eye[1] + f[2] * eye[2];
        return Self([
            s[0], u[0], -f[0], 0.0, s[1], u[1], -f[1], 0.0, s[2], u[2], -f[2], 0.0, tx, ty, tz, 1.0,
        ]);
    }

    pub(super) fn perspective_wgpu_rh(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> Self {
        let half_fov = (fov_y_rad * 0.5).clamp(0.02, std::f32::consts::FRAC_PI_2 - 0.02);
        let f = 1.0 / half_fov.tan();
        let asp = aspect.max(1e-4);
        let n = near.max(1e-4);
        let fa = far.max(n + 1.0);
        let nf = 1.0 / (n - fa);
        return Self([
            f / asp,
            0.0,
            0.0,
            0.0,
            0.0,
            f,
            0.0,
            0.0,
            0.0,
            0.0,
            fa * nf,
            -1.0,
            0.0,
            0.0,
            (n * fa) * nf,
            0.0,
        ]);
    }

    pub(super) fn normal_mat3_std140(&self) -> [f32; 12] {
        let m00 = self.0[0];
        let m10 = self.0[1];
        let m20 = self.0[2];
        let m01 = self.0[4];
        let m11 = self.0[5];
        let m21 = self.0[6];
        let m02 = self.0[8];
        let m12 = self.0[9];
        let m22 = self.0[10];

        let c00 = m11 * m22 - m12 * m21;
        let c10 = -(m01 * m22 - m02 * m21);
        let c20 = m01 * m12 - m02 * m11;
        let det = m00 * c00 + m10 * c10 + m20 * c20;
        if det.abs() < 1e-8 {
            return [m00, m10, m20, 0.0, m01, m11, m21, 0.0, m02, m12, m22, 0.0];
        }
        let inv_det = 1.0 / det;
        let c01 = -(m10 * m22 - m12 * m20);
        let c11 = m00 * m22 - m02 * m20;
        let c21 = -(m00 * m12 - m02 * m10);
        let c02 = m10 * m21 - m11 * m20;
        let c12 = -(m00 * m21 - m01 * m20);
        let c22 = m00 * m11 - m01 * m10;
        return [
            c00 * inv_det,
            c10 * inv_det,
            c20 * inv_det,
            0.0,
            c01 * inv_det,
            c11 * inv_det,
            c21 * inv_det,
            0.0,
            c02 * inv_det,
            c12 * inv_det,
            c22 * inv_det,
            0.0,
        ];
    }

    pub(super) fn as_bytes(&self) -> &[u8] {
        unsafe {
            return std::slice::from_raw_parts(self.0.as_ptr().cast::<u8>(), size_of::<Self>());
        }
    }
}

fn normalize_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-6 {
        return v.map(|side| side / len);
    }
    return fallback;
}

pub(super) fn normalize_vec3(v: [f32; 3]) -> [f32; 3] {
    return normalize_or(v, [0.0, 1.0, 0.0]);
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    return [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
}

pub(super) fn camera_axes((eye, center, up): CameraTransforms) -> CameraTransforms {
    let forward = [0, 1, 2].map(|axis| center[axis] - eye[axis]);
    let forward = normalize_or(forward, [0.0, 0.0, -1.0]);
    let right = normalize_or(cross(forward, up), [1.0, 0.0, 0.0]);
    return (right, cross(right, forward), forward);
}

pub(super) fn local_matrix(origin: [f32; 3], scale: [f32; 3], angles: [f32; 3]) -> Mat4 {
    return Mat4::mul(
        Mat4::translate(origin[0], origin[1], origin[2]),
        Mat4::mul(
            Mat4::rotate_euler_xyz(angles[0], angles[1], angles[2]),
            Mat4::scale(scale[0], scale[1], scale[2]),
        ),
    );
}

pub(super) fn inverse_or_identity(m: &Mat4) -> Mat4 {
    return m.invert().unwrap_or(Mat4::identity());
}
