use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use crate::doc::SceneObject;
use fontdue::layout::{CoordinateSystem, GlyphPosition, Layout, LayoutSettings, TextStyle};
use fontdue::{Font, FontSettings};
use serde_json::Value;
use wgpu::util::DeviceExt;

use crate::render::assets::SceneAssetSource;
use crate::render::context::GpuContext;
use crate::render::texture::GpuTexture;

const TEXT_QUAD_WGSL: &str = r"
struct TextUniforms {
    mvp: mat4x4<f32>,
    tint_alpha: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u: TextUniforms;
@group(0) @binding(1)
var t_text: texture_2d<f32>;
@group(0) @binding(2)
var s_text: sampler;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.mvp * vec4<f32>(in.pos, 1.0);
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let sample_rgba = textureSample(t_text, s_text, in.uv);
    let out_rgb = sample_rgba.rgb * u.tint_alpha.rgb;
    let out_a = sample_rgba.a * u.tint_alpha.a;
    return vec4<f32>(out_rgb, out_a);
}
";

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct TextVertex {
    pos: [f32; 3],
    uv: [f32; 2],
}

impl TextVertex {
    fn as_bytes(verts: &[Self]) -> &[u8] {
        unsafe {
            return std::slice::from_raw_parts(
                verts.as_ptr().cast::<u8>(),
                std::mem::size_of_val(verts),
            );
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct TextUniforms {
    mvp: [f32; 16],
    tint_alpha: [f32; 4],
}

impl TextUniforms {
    fn as_bytes(&self) -> &[u8] {
        unsafe {
            return std::slice::from_raw_parts(
                std::ptr::from_ref::<Self>(self).cast::<u8>(),
                std::mem::size_of::<Self>(),
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlignH {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlignV {
    Top,
    Center,
    Bottom,
}

const WE_TEXT_PX_PER_PT: f32 = 300.0 / 72.0;
const MAX_TEXT_DIM: u32 = 8192;

#[derive(Debug, Clone)]
pub struct TextLayerConfig {
    pub initial_text: String,
    pub padding: f32,
    pub point_size: f32,
    pub align_h: TextAlignH,
    pub align_v: TextAlignV,
    pub opaque_background: bool,
    pub bg_color: [f32; 3],
    pub max_width: Option<f32>,
    pub max_rows: Option<usize>,
    pub use_ellipsis: bool,
}

impl TextLayerConfig {
    fn bounds(&self, width: u32, height: u32) -> (f32, f32, f32, f32) {
        let (width, height) = (width as f32, height as f32);
        let (x0, x1) = match self.align_h {
            TextAlignH::Left => (0.0, width),
            TextAlignH::Right => (-width, 0.0),
            TextAlignH::Center => (-width * 0.5, width * 0.5),
        };
        let (y0, y1) = match self.align_v {
            TextAlignV::Bottom => (0.0, height),
            TextAlignV::Top => (-height, 0.0),
            TextAlignV::Center => (-height * 0.5, height * 0.5),
        };
        return (x0, x1, y0, y1);
    }
}

fn style(obj: &SceneObject, user_props: &BTreeMap<String, Value>) -> (f32, [f32; 3]) {
    let point_size = obj
        .pointsize
        .as_ref()
        .and_then(|size| size.resolve_value(user_props))
        .and_then(|value| {
            return value
                .as_f64()
                .map(|size| size as f32)
                .or_else(|| value.as_str()?.trim().parse().ok());
        })
        .unwrap_or(24.0)
        .clamp(4.0, 512.0);
    let brightness = obj
        .backgroundbrightness
        .as_ref()
        .and_then(|brightness| brightness.resolve_value(user_props))
        .and_then(|value| value.as_f64())
        .map_or(1.0, |brightness| brightness as f32);
    let background = obj
        .backgroundcolor
        .as_ref()
        .and_then(|color| color.resolve_value(user_props))
        .and_then(|value| crate::doc::parse_vec3_str(value.as_str()?))
        .unwrap_or([0.0; 3])
        .map(|channel| (channel * brightness).clamp(0.0, 1.0));
    return (point_size, background);
}

struct TextGpuResources {
    tex_width: u32,
    tex_height: u32,
    gpu_texture: Arc<GpuTexture>,
    vertex_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

const MAX_CACHED_GLYPHS: usize = 4096;

type GlyphCacheKey = (usize, u16, u32);

thread_local! {
    static FONTS: RefCell<HashMap<Option<String>, Arc<Font>>> = RefCell::new(HashMap::new());
    static GLYPHS: RefCell<HashMap<GlyphCacheKey, (fontdue::Metrics, Vec<u8>)>> =
        RefCell::new(HashMap::new());
}

pub fn clear_font_cache() {
    GLYPHS.with(|cache| cache.borrow_mut().clear());
    FONTS.with(|cache| cache.borrow_mut().clear());
}

fn load_font(assets: &SceneAssetSource, font_path: Option<&str>) -> Result<Arc<Font>, String> {
    let key = font_path.map(str::to_string);
    if let Some(font) = FONTS.with(|cache| cache.borrow().get(&key).cloned()) {
        return Ok(font);
    }
    let bytes = load_font_bytes(assets, font_path)?;
    let font = Font::from_bytes(bytes, FontSettings::default())
        .map_err(|e| format!("fontdue parse failed: {e}"))?;
    let font = Arc::new(font);
    FONTS.with(|cache| cache.borrow_mut().insert(key, Arc::clone(&font)));
    return Ok(font);
}

fn rasterize_glyph(font: &Font, glyph_index: u16, px: f32) -> (fontdue::Metrics, Vec<u8>) {
    let key = (font.file_hash(), glyph_index, px.to_bits());
    if let Some(hit) = GLYPHS.with(|cache| cache.borrow().get(&key).cloned()) {
        return hit;
    }
    let rasterized = font.rasterize_indexed(glyph_index, px);
    GLYPHS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= MAX_CACHED_GLYPHS {
            cache.clear();
        }
        cache.insert(key, rasterized.clone());
    });
    return rasterized;
}

pub struct TextQuadRenderer {
    font: Arc<Font>,
    config: TextLayerConfig,
    label: String,
    fixed_size: bool,
    bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform_buffer: wgpu::Buffer,
    pipeline: wgpu::RenderPipeline,
    gpu_res: RefCell<TextGpuResources>,
    last_text: RefCell<Option<String>>,
}

impl TextQuadRenderer {
    pub fn new(
        gpu: &GpuContext,
        target_format: wgpu::TextureFormat,
        depth_stencil: Option<wgpu::DepthStencilState>,
        assets: &SceneAssetSource,
        obj: &SceneObject,
        initial_text: String,
        user_props: &BTreeMap<String, Value>,
    ) -> Result<Self, String> {
        return Self::new_with_fixed_size(
            gpu,
            target_format,
            depth_stencil,
            assets,
            obj,
            initial_text,
            user_props,
            false,
        );
    }

    pub fn new_for_effects(
        gpu: &GpuContext,
        target_format: wgpu::TextureFormat,
        depth_stencil: Option<wgpu::DepthStencilState>,
        assets: &SceneAssetSource,
        obj: &SceneObject,
        initial_text: String,
        user_props: &BTreeMap<String, Value>,
    ) -> Result<Self, String> {
        return Self::new_with_fixed_size(
            gpu,
            target_format,
            depth_stencil,
            assets,
            obj,
            initial_text,
            user_props,
            true,
        );
    }

    fn new_with_fixed_size(
        gpu: &GpuContext,
        target_format: wgpu::TextureFormat,
        depth_stencil: Option<wgpu::DepthStencilState>,
        assets: &SceneAssetSource,
        obj: &SceneObject,
        initial_text: String,
        user_props: &BTreeMap<String, Value>,
        fixed_size: bool,
    ) -> Result<Self, String> {
        let font = load_font(assets, obj.font.as_deref())?;

        let padding = obj.padding_px().clamp(0.0, 256.0);
        let (point_size, bg_color) = style(obj, user_props);
        let align_h = match obj
            .horizontalalign
            .as_deref()
            .unwrap_or("center")
            .to_ascii_lowercase()
            .as_str()
        {
            "left" => TextAlignH::Left,
            "right" => TextAlignH::Right,
            _ => TextAlignH::Center,
        };
        let align_v = match obj
            .verticalalign
            .as_deref()
            .unwrap_or("center")
            .to_ascii_lowercase()
            .as_str()
        {
            "top" => TextAlignV::Top,
            "bottom" => TextAlignV::Bottom,
            _ => TextAlignV::Center,
        };
        let opaque_background = obj.opaquebackground.unwrap_or(false);
        let max_width = if obj.limitwidth == Some(true) {
            obj.maxwidth.filter(|w| *w > 0.0)
        } else {
            None
        };
        let max_rows = if obj.limitrows == Some(true) {
            obj.maxrows.map(|r| r.max(1) as usize)
        } else {
            None
        };
        let use_ellipsis = obj.limituseellipsis.unwrap_or(false);

        let config = TextLayerConfig {
            initial_text,
            padding,
            point_size,
            align_h,
            align_v,
            opaque_background,
            bg_color,
            max_width,
            max_rows,
            use_ellipsis,
        };

        let (tex_width, tex_height) = text_box(&font, &config, &config.initial_text);

        let sampler = gpu.device().create_sampler(&wgpu::SamplerDescriptor {
            label: Some("text-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let init_uniforms = TextUniforms {
            mvp: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            tint_alpha: [1.0, 1.0, 1.0, 1.0],
        };
        let uniform_buffer = gpu
            .device()
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(&format!("text-ubo-{}", obj.name)),
                contents: init_uniforms.as_bytes(),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });

        let bgl = gpu
            .device()
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("text-bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let gpu_res = build_text_gpu_resources(
            gpu,
            &obj.name,
            &config,
            tex_width,
            tex_height,
            &bgl,
            &uniform_buffer,
            &sampler,
        );

        let shader = gpu
            .device()
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("text-quad-shader"),
                source: wgpu::ShaderSource::Wgsl(TEXT_QUAD_WGSL.into()),
            });
        let pipeline_layout =
            gpu.device()
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("text-pipeline-layout"),
                    bind_group_layouts: &[Some(&bgl)],
                    immediate_size: 0,
                });
        let pipeline = gpu
            .device()
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(&format!("text-pipeline-{}", obj.name)),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<TextVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &[
                            wgpu::VertexAttribute {
                                format: wgpu::VertexFormat::Float32x3,
                                offset: 0,
                                shader_location: 0,
                            },
                            wgpu::VertexAttribute {
                                format: wgpu::VertexFormat::Float32x2,
                                offset: 12,
                                shader_location: 1,
                            },
                        ],
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let renderer = Self {
            font,
            config,
            label: obj.name.clone(),
            fixed_size,
            bgl,
            sampler,
            uniform_buffer,
            pipeline,
            gpu_res: RefCell::new(gpu_res),
            last_text: RefCell::new(None),
        };

        let init_str = renderer.config.initial_text.clone();
        renderer.sync_text_if_changed(gpu, &init_str);
        return Ok(renderer);
    }

    pub fn initial_text(&self) -> &str {
        return &self.config.initial_text;
    }

    pub fn set_initial_text(&mut self, text: &str) {
        if self.config.initial_text == text {
            return;
        }
        self.config.initial_text = text.to_string();
    }

    pub fn update_style(
        &mut self,
        obj: &SceneObject,
        user_props: &BTreeMap<String, Value>,
    ) -> bool {
        let (point_size, bg_color) = style(obj, user_props);
        if (self.config.point_size - point_size).abs() < 1e-6 && self.config.bg_color == bg_color {
            return false;
        }
        self.config.point_size = point_size;
        self.config.bg_color = bg_color;
        *self.last_text.borrow_mut() = None;
        return true;
    }

    pub fn gpu_texture(&self) -> Arc<GpuTexture> {
        return Arc::clone(&self.gpu_res.borrow().gpu_texture);
    }

    pub fn quad_bounds(&self) -> (f32, f32, f32, f32) {
        let res = self.gpu_res.borrow();
        return self.config.bounds(res.tex_width, res.tex_height);
    }

    pub fn fit(&self, gpu: &GpuContext, text: &str) -> bool {
        let is_empty = text.is_empty() && !self.config.opaque_background;
        if is_empty || self.last_text.borrow().as_deref() == Some(text) {
            return false;
        }
        let (width, height) = text_box(&self.font, &self.config, text);
        let mut res = self.gpu_res.borrow_mut();
        if (width, height) == (res.tex_width, res.tex_height) {
            return false;
        }
        *res = build_text_gpu_resources(
            gpu,
            &self.label,
            &self.config,
            width,
            height,
            &self.bgl,
            &self.uniform_buffer,
            &self.sampler,
        );
        *self.last_text.borrow_mut() = None;
        return true;
    }

    pub fn sync_text_if_changed(&self, gpu: &GpuContext, text: &str) -> bool {
        let is_empty = text.is_empty() && !self.config.opaque_background;
        let changed = self.last_text.borrow().as_deref() != Some(text);
        if !changed {
            return !is_empty;
        }

        {
            let mut res = self.gpu_res.borrow_mut();
            let (width, height) = text_box(&self.font, &self.config, text);
            if (width, height) != (res.tex_width, res.tex_height) && !is_empty {
                if self.fixed_size {
                    return self
                        .last_text
                        .borrow()
                        .as_deref()
                        .is_some_and(|t| !t.is_empty());
                }
                *res = build_text_gpu_resources(
                    gpu,
                    &self.label,
                    &self.config,
                    width,
                    height,
                    &self.bgl,
                    &self.uniform_buffer,
                    &self.sampler,
                );
            }

            let mut buf = vec![0u8; (res.tex_width as usize) * (res.tex_height as usize) * 4];
            rasterize_text_rgba(
                &self.font,
                &self.config,
                text,
                res.tex_width,
                res.tex_height,
                &mut buf,
            );

            gpu.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &res.gpu_texture.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &buf,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(res.tex_width * 4),
                    rows_per_image: Some(res.tex_height),
                },
                wgpu::Extent3d {
                    width: res.tex_width,
                    height: res.tex_height,
                    depth_or_array_layers: 1,
                },
            );
        }
        *self.last_text.borrow_mut() = Some(text.to_string());
        return !is_empty;
    }

    pub fn upload_uniforms(
        &self,
        gpu: &GpuContext,
        mvp: [f32; 16],
        color_rgb: [f32; 3],
        brightness: f32,
        alpha: f32,
    ) {
        let uniforms = TextUniforms {
            mvp,
            tint_alpha: [
                color_rgb[0] * brightness,
                color_rgb[1] * brightness,
                color_rgb[2] * brightness,
                alpha.clamp(0.0, 1.0),
            ],
        };
        gpu.queue()
            .write_buffer(&self.uniform_buffer, 0, uniforms.as_bytes());
    }

    pub fn record_draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        let res = self.gpu_res.borrow();
        let bg = res.bind_group.clone();
        let vb = res.vertex_buffer.clone();
        drop(res);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.set_vertex_buffer(0, vb.slice(..));
        pass.draw(0..6, 0..1);
    }
}

fn build_text_gpu_resources(
    gpu: &GpuContext,
    name: &str,
    config: &TextLayerConfig,
    tex_width: u32,
    tex_height: u32,
    bgl: &wgpu::BindGroupLayout,
    uniform_buffer: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
) -> TextGpuResources {
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some(&format!("text-tex-{name}")),
        size: wgpu::Extent3d {
            width: tex_width,
            height: tex_height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let tex_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let gpu_sampler = gpu.device().create_sampler(&wgpu::SamplerDescriptor {
        label: Some(&format!("text-eff-sampler-{name}")),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        ..Default::default()
    });
    let gpu_texture = Arc::new(GpuTexture {
        texture,
        view: tex_view,
        sampler: gpu_sampler,
        texture_size: (tex_width, tex_height),
        image_size: (tex_width, tex_height),
        natural_size: (tex_width, tex_height),
        uv_scale: [1.0, 1.0],
        is_bc_compressed: false,
        format: wgpu::TextureFormat::Rgba8Unorm,
        we_format_id: 0,
        mask_channels: 0,
        media_slot: 0,
    });

    let (x0, x1, y0, y1) = config.bounds(tex_width, tex_height);
    let verts = [
        TextVertex {
            pos: [x0, y0, 0.0],
            uv: [0.0, 1.0],
        },
        TextVertex {
            pos: [x1, y0, 0.0],
            uv: [1.0, 1.0],
        },
        TextVertex {
            pos: [x1, y1, 0.0],
            uv: [1.0, 0.0],
        },
        TextVertex {
            pos: [x0, y0, 0.0],
            uv: [0.0, 1.0],
        },
        TextVertex {
            pos: [x1, y1, 0.0],
            uv: [1.0, 0.0],
        },
        TextVertex {
            pos: [x0, y1, 0.0],
            uv: [0.0, 0.0],
        },
    ];
    let vertex_buffer = gpu
        .device()
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("text-vb-{name}")),
            contents: TextVertex::as_bytes(&verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
    let bind_group = gpu.device().create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(&format!("text-bg-{name}")),
        layout: bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&gpu_texture.view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    return TextGpuResources {
        tex_width,
        tex_height,
        gpu_texture,
        vertex_buffer,
        bind_group,
    };
}

struct TextBlock {
    glyphs: Vec<GlyphPosition>,
    width: f32,
    height: f32,
}

impl TextBlock {
    fn new(font: &Font, cfg: &TextLayerConfig, text: &str) -> Self {
        let px_size = (cfg.point_size * WE_TEXT_PX_PER_PT).clamp(6.0, 1024.0);
        let settings = LayoutSettings {
            max_width: cfg.max_width.map(|width| width.max(8.0)),
            ..LayoutSettings::default()
        };
        let fonts = [font];
        let mut layout = Layout::new(CoordinateSystem::PositiveYDown);
        layout.reset(&settings);
        layout.append(&fonts, &TextStyle::new(text, px_size, 0));

        if let Some(max_r) = cfg.max_rows
            && let Some(lines) = layout.lines()
            && lines.len() > max_r
        {
            let end_glyph = lines[max_r - 1].glyph_end;
            let mut trimmed: String = layout
                .glyphs()
                .iter()
                .take(end_glyph)
                .map(|g| g.parent)
                .collect();
            trimmed.truncate(trimmed.trim_end().len());
            if cfg.use_ellipsis {
                let count = trimmed.chars().count();
                if count > 3 {
                    trimmed = trimmed.chars().take(count - 3).collect();
                    trimmed.truncate(trimmed.trim_end().len());
                }
                trimmed.push_str("...");
            }
            layout.reset(&settings);
            layout.append(&fonts, &TextStyle::new(&trimmed, px_size, 0));
        }

        let mut glyphs = layout.glyphs().clone();
        let lines: Vec<(usize, usize, f32)> = layout
            .lines()
            .into_iter()
            .flatten()
            .map(|line| {
                let end = (line.glyph_end + 1).min(glyphs.len());
                let start = line.glyph_start.min(end);
                let right = glyphs[start..end]
                    .iter()
                    .map(|g| g.x + g.width as f32)
                    .fold(0.0, f32::max);
                return (start, end, right);
            })
            .collect();
        let width = lines.iter().map(|line| line.2).fold(0.0, f32::max);
        for (start, end, right) in lines {
            let shift = match cfg.align_h {
                TextAlignH::Left => 0.0,
                TextAlignH::Center => (width - right) * 0.5,
                TextAlignH::Right => width - right,
            };
            for glyph in &mut glyphs[start..end] {
                glyph.x += shift;
            }
        }
        return Self {
            glyphs,
            width,
            height: layout.height(),
        };
    }
}

fn text_box(font: &Font, cfg: &TextLayerConfig, text: &str) -> (u32, u32) {
    let block = TextBlock::new(font, cfg, text);
    let side = |length: f32| {
        return ((length + cfg.padding * 2.0).ceil() as u32).clamp(16, MAX_TEXT_DIM);
    };
    return (side(block.width), side(block.height));
}

pub fn rasterize_text_rgba(
    font: &Font,
    cfg: &TextLayerConfig,
    text: &str,
    width: u32,
    height: u32,
    out_rgba: &mut [u8],
) {
    let w = width as usize;
    let h = height as usize;
    debug_assert_eq!(out_rgba.len(), w * h * 4);

    if cfg.opaque_background {
        let r = (cfg.bg_color[0] * 255.0).round().clamp(0.0, 255.0) as u8;
        let g = (cfg.bg_color[1] * 255.0).round().clamp(0.0, 255.0) as u8;
        let b = (cfg.bg_color[2] * 255.0).round().clamp(0.0, 255.0) as u8;
        for px in out_rgba.as_chunks_mut::<4>().0 {
            px[0] = r;
            px[1] = g;
            px[2] = b;
            px[3] = 255;
        }
    } else {
        out_rgba.fill(0);
    }

    if text.is_empty() {
        return;
    }

    let block = TextBlock::new(font, cfg, text);
    let free = height as f32 - cfg.padding * 2.0 - block.height;
    let top = cfg.padding
        + match cfg.align_v {
            TextAlignV::Top => 0.0,
            TextAlignV::Center => free * 0.5,
            TextAlignV::Bottom => free,
        };

    for glyph in &block.glyphs {
        if glyph.width == 0 || glyph.height == 0 {
            continue;
        }
        let (metrics, bitmap) = rasterize_glyph(font, glyph.key.glyph_index, glyph.key.px);
        let gx = (glyph.x + cfg.padding).round() as i32;
        let gy = (glyph.y + top).round() as i32;

        for row in 0..metrics.height {
            let py = gy + row as i32;
            if py < 0 || py >= h as i32 {
                continue;
            }
            for col in 0..metrics.width {
                let px = gx + col as i32;
                if px < 0 || px >= w as i32 {
                    continue;
                }
                let cov = bitmap[row * metrics.width + col];
                if cov == 0 {
                    continue;
                }
                let cov_gamma = ((f32::from(cov) / 255.0).powf(0.72) * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let dst_idx = (py as usize * w + px as usize) * 4;
                if cfg.opaque_background {
                    let a = f32::from(cov_gamma) / 255.0;
                    let inv = 1.0 - a;
                    out_rgba[dst_idx] = (255.0 * a + f32::from(out_rgba[dst_idx]) * inv) as u8;
                    out_rgba[dst_idx + 1] =
                        (255.0 * a + f32::from(out_rgba[dst_idx + 1]) * inv) as u8;
                    out_rgba[dst_idx + 2] =
                        (255.0 * a + f32::from(out_rgba[dst_idx + 2]) * inv) as u8;
                    out_rgba[dst_idx + 3] = 255;
                } else {
                    out_rgba[dst_idx] = 255;
                    out_rgba[dst_idx + 1] = 255;
                    out_rgba[dst_idx + 2] = 255;
                    out_rgba[dst_idx + 3] = out_rgba[dst_idx + 3].max(cov_gamma);
                }
            }
        }
    }
}

const FONT_FOLDERS: [&str; 3] = [
    "/System/Library/Fonts/Supplemental",
    "/System/Library/Fonts",
    "/Library/Fonts",
];
const FALLBACK_FONTS: [&str; 3] = ["Arial.ttf", "Arial Unicode.ttf", "Verdana.ttf"];

fn load_font_bytes(assets: &SceneAssetSource, font_path: Option<&str>) -> Result<Vec<u8>, String> {
    if let Some(bytes) = font_path.and_then(|path| assets.read_bytes(path)) {
        return Ok(bytes);
    }
    let wanted = font_path.and_then(|path| {
        return match path.strip_prefix("systemfont_") {
            Some(name) => Some(format!("{}.ttf", name.replace('_', " "))),
            None => path.rsplit(['/', '\\']).next().map(str::to_string),
        };
    });
    return wanted
        .into_iter()
        .chain(FALLBACK_FONTS.map(str::to_string))
        .find_map(|name| {
            return FONT_FOLDERS
                .iter()
                .find_map(|folder| std::fs::read(Path::new(folder).join(&name)).ok());
        })
        .ok_or_else(|| format!("no font for {}", font_path.unwrap_or("text")));
}
