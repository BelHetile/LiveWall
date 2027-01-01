use super::shadow::SHADOW_TILE_DIM;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SceneAlignment {
    #[default]
    Cover,
    Contain,
    Stretch,
    Center,
}

impl SceneAlignment {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "contain" | "fit" => return Self::Contain,
            "stretch" => return Self::Stretch,
            "center" | "unscaled" => return Self::Center,
            _ => return Self::Cover,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorAdjustments {
    pub saturation: f32,
    pub hue_deg: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub gamma: f32,
}

impl Default for ColorAdjustments {
    fn default() -> Self {
        return Self {
            saturation: 1.0,
            hue_deg: 0.0,
            brightness: 1.0,
            contrast: 1.0,
            gamma: 1.0,
        };
    }
}

impl ColorAdjustments {
    pub fn is_identity(&self) -> bool {
        return (self.saturation - 1.0).abs() <= 1e-3
            && self.hue_deg.abs() <= 0.1
            && (self.brightness - 1.0).abs() <= 1e-3
            && (self.contrast - 1.0).abs() <= 1e-3
            && (self.gamma - 1.0).abs() <= 1e-3;
    }

    pub(super) fn to_uniform_f32s(self) -> [f32; 8] {
        return [
            self.brightness.clamp(0.0, 2.0),
            self.contrast.clamp(0.0, 2.0),
            self.saturation.clamp(0.0, 2.0),
            self.hue_deg.clamp(-180.0, 180.0).to_radians(),
            self.gamma.clamp(0.25, 2.5),
            if self.is_identity() { 0.0 } else { 1.0 },
            0.0,
            0.0,
        ];
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneQualityConfig {
    pub render_scale_percent: u8,
    pub particle_density_percent: u8,
    pub bloom_enabled: bool,
    pub shadow_tile_dim: u32,
    pub reflections_enabled: bool,
    pub ssao_enabled: bool,
    pub alignment: SceneAlignment,
    pub skip_text: bool,
    pub color: ColorAdjustments,
}

impl Default for SceneQualityConfig {
    fn default() -> Self {
        return Self {
            render_scale_percent: 100,
            particle_density_percent: 100,
            bloom_enabled: true,
            shadow_tile_dim: SHADOW_TILE_DIM,
            reflections_enabled: true,
            ssao_enabled: true,
            alignment: SceneAlignment::Cover,
            skip_text: false,
            color: ColorAdjustments::default(),
        };
    }
}
