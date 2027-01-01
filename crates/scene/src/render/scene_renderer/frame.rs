use std::cell::RefCell;

use super::SceneRenderer;
use super::camera::{SceneCameraMode, SceneView};
use super::draw::NodeDrawer;
use super::lights::SceneLight;
use super::math::Mat4;
use super::output::{SceneOutput, dont_care};
use super::quality::SceneAlignment;
use super::settings::SceneSettings;
use super::shadow::SHADOW_TILE_DIM;
use super::textures::DepthTarget;
use crate::audio::AudioSpectrumSnapshot;
use crate::render::context::GpuContext;

pub(super) struct FrameContext<'a> {
    pub(super) gpu: &'a GpuContext,
    pub(super) settings: &'a SceneSettings,
    pub(super) lights: &'a [SceneLight],
    pub(super) uniform_scratch: &'a RefCell<Vec<u8>>,
    pub(super) view: SceneView,
    pub(super) time_sec: f32,
    pub(super) frametime: f32,
    pub(super) viewport: [f32; 2],
    pub(super) output_viewport: [f32; 2],
    pub(super) cursor: Option<[f32; 2]>,
    pub(super) pointer: [f32; 2],
    pub(super) pointer_last: [f32; 2],
    pub(super) pointer_state: [f32; 4],
    pub(super) parallax: [f32; 2],
    pub(super) parallax_position: [f32; 2],
    pub(super) shadow_matrices: [Mat4; 4],
    pub(super) shadow_atlas_info: [f32; 4],
    pub(super) ssao_texel: [f32; 4],
    pub(super) audio: AudioSpectrumSnapshot,
}

struct FrameInput {
    output_size: (u32, u32),
    cursor: Option<[f32; 2]>,
    time_sec: f32,
    frametime: f32,
}

impl SceneRenderer {
    pub fn render_to_view(
        &mut self,
        gpu: &GpuContext,
        target_view: &wgpu::TextureView,
        viewport_width: u32,
        viewport_height: u32,
        time_sec: f32,
        cursor_norm: Option<(f32, f32)>,
    ) {
        let output_size = (viewport_width.max(1), viewport_height.max(1));
        let frametime = match self.last_time_sec.replace(Some(time_sec)) {
            Some(prev) => (time_sec - prev).clamp(1.0 / 240.0, 0.1),
            None => 1.0 / 60.0,
        };
        let input = FrameInput {
            output_size,
            cursor: cursor_norm.map(|(x, y)| [x, y]),
            time_sec,
            frametime,
        };
        self.visible_size.set(self.visible_size_in(output_size));
        self.step_layer_timelines(time_sec);
        self.sync_media_textures(gpu);
        self.sync_videos(gpu, time_sec);
        self.step_scripts(gpu, &input);
        self.fit_texts(gpu);
        self.draw_frame(gpu, target_view, &input);
        self.particle_scene_frame = self.particle_scene_frame.wrapping_add(1);
    }

    fn visible_size_in(&self, output_size: (u32, u32)) -> [f32; 2] {
        let (width, height) = (self.ortho_width, self.ortho_height);
        let output = [output_size.0 as f32, output_size.1 as f32];
        let aspect = output[0] / output[1];
        let is_wider = aspect > width / height;
        let size = match self.quality.alignment {
            SceneAlignment::Cover if is_wider => [width, width / aspect],
            SceneAlignment::Cover => [height * aspect, height],
            SceneAlignment::Contain if is_wider => [height * aspect, height],
            SceneAlignment::Contain => [width, width / aspect],
            SceneAlignment::Stretch => [width, height],
            SceneAlignment::Center => output,
        };
        return size.map(|side| side / self.settings.zoom);
    }

    fn sync_videos(&self, gpu: &GpuContext, time_sec: f32) {
        for (texture, player) in &self.video_textures {
            if !player.has_started() || self.is_video_shown(texture) {
                player.request_time(f64::from(time_sec));
            }
        }
        for (texture, player) in &self.video_textures {
            player.upload_ready(gpu, texture);
        }
    }

    fn step_scripts(&self, gpu: &GpuContext, input: &FrameInput) {
        let Some(engine) = &self.script_engine else {
            return;
        };
        let mut engine = engine.borrow_mut();
        let size = input.output_size;
        if self.script_viewport.replace(Some(size)) != Some(size) {
            engine.dispatch_resize_screen(
                (self.canvas_size.0 as f32, self.canvas_size.1 as f32),
                (size.0 as f32, size.1 as f32),
            );
        }
        let [x, y] = input.cursor.unwrap_or([0.5; 2]);
        engine.begin_frame(
            input.frametime,
            input.time_sec,
            &self.audio_spectrum.borrow(),
            self.cursor_world_pos(x, y),
        );
        self.step_layer_scripts(gpu, &mut engine, input.time_sec);
    }

    fn draw_frame(&self, gpu: &GpuContext, target_view: &wgpu::TextureView, input: &FrameInput) {
        let mut frame = self.frame_context(gpu, input);
        self.update_parent_transforms(frame.time_sec, frame.parallax);
        self.render_prepasses(&mut frame);

        self.sync_depth_target(&frame);
        let depth_target = self.depth_target.borrow();
        let scene_view = self.scene_rt.as_ref().map_or(target_view, |rt| &rt.view);
        let output = SceneOutput::new(
            &frame,
            scene_view,
            depth_target.as_ref().map(|depth| &depth.view),
        );
        let created = self.created_layers.borrow();
        let meshes = self.script_meshes.borrow();
        let mut drawer = NodeDrawer::new(self, &frame, target_view, output, &created, &meshes);
        for item in self.draw_order.borrow().iter() {
            drawer.draw(*item);
        }
        let mut output = drawer.into_output();
        output.flush();
        self.draw_final_passes(&mut output, target_view);
        gpu.queue().submit(Some(output.finish()));
    }

    fn frame_context<'a>(&'a self, gpu: &'a GpuContext, input: &FrameInput) -> FrameContext<'a> {
        let output_viewport = [input.output_size.0 as f32, input.output_size.1 as f32];
        let pointer = input.cursor.unwrap_or([0.5; 2]);
        let pointer_state = self.pointer_state.get();
        self.pointer_state
            .set([pointer_state[0], pointer_state[1], 0.0, 0.0]);
        let (parallax, parallax_position) = self.step_parallax(pointer, input.frametime);
        return FrameContext {
            gpu,
            settings: &self.settings,
            lights: &self.lights,
            uniform_scratch: &self.ubo_scratch,
            view: self.scene_view(output_viewport[0] / output_viewport[1], input.time_sec),
            time_sec: input.time_sec,
            frametime: input.frametime,
            viewport: self.scene_rt.as_ref().map_or(output_viewport, |rt| {
                return [rt.texture_size.0 as f32, rt.texture_size.1 as f32];
            }),
            output_viewport,
            cursor: input.cursor,
            pointer,
            pointer_last: self.last_pointer.replace(Some(pointer)).unwrap_or(pointer),
            pointer_state,
            parallax,
            parallax_position,
            shadow_matrices: [Mat4::identity(); 4],
            shadow_atlas_info: [1.0, 1.0, 0.0, 1.0 / SHADOW_TILE_DIM as f32],
            ssao_texel: [1.0; 4],
            audio: *self.audio_spectrum.borrow(),
        };
    }

    fn step_parallax(&self, pointer: [f32; 2], frametime: f32) -> ([f32; 2], [f32; 2]) {
        let parallax = &self.settings.parallax;
        if !parallax.enabled {
            return ([0.0; 2], [0.5; 2]);
        }
        let smooth = if parallax.delay <= 1e-3 {
            1.0
        } else {
            (1.0 - (-frametime / parallax.delay).exp()).clamp(0.01, 1.0)
        };
        let [x, y] = self.parallax_cursor.get();
        let cursor = [x + (pointer[0] - x) * smooth, y + (pointer[1] - y) * smooth];
        self.parallax_cursor.set(cursor);
        let offset = [cursor[0] - 0.5, 0.5 - cursor[1]];
        let gain = parallax.amount * parallax.mouse_influence * 0.65;
        return (
            [
                offset[0] * gain * self.ortho_width,
                offset[1] * gain * self.ortho_height,
            ],
            offset.map(|side| 0.5 + side * parallax.mouse_influence),
        );
    }

    fn scene_view(&self, aspect: f32, time_sec: f32) -> SceneView {
        match self.settings.camera_mode {
            SceneCameraMode::Ortho => {
                let center = [self.ortho_width * 0.5, self.ortho_height * 0.5];
                return SceneView::ortho(center, self.visible_size.get());
            }
            SceneCameraMode::Perspective {
                eye,
                center,
                up,
                fov_deg,
                near_z,
                far_z,
            } => {
                let scripted = *self.script_camera.borrow();
                let camera = scripted.unwrap_or_else(|| {
                    return self
                        .camera_path
                        .as_ref()
                        .map_or((eye, center, up), |path| path.evaluate(time_sec));
                });
                let fov = (fov_deg / self.settings.zoom).clamp(5.0, 160.0);
                let projection = Mat4::perspective_wgpu_rh(fov.to_radians(), aspect, near_z, far_z);
                return SceneView::perspective(projection, camera);
            }
        }
    }

    fn sync_depth_target(&self, frame: &FrameContext<'_>) {
        if !self.has_depth {
            return;
        }
        let size = frame.viewport.map(|side| side as u32);
        let size = (size[0], size[1]);
        let mut target = self.depth_target.borrow_mut();
        if target.as_ref().is_none_or(|target| target.size != size) {
            *target = Some(DepthTarget::new(
                frame.gpu.device(),
                "scene-depth-buffer",
                size,
            ));
        }
    }

    fn draw_final_passes(&self, output: &mut SceneOutput<'_>, target_view: &wgpu::TextureView) {
        if let Some(blit) = &self.scene_blit {
            let mut rpass = output.begin_pass("scene-final-blit-pass", target_view, dont_care());
            rpass.set_pipeline(&blit.pipeline);
            rpass.set_bind_group(0, &blit.bind_group, &[]);
            rpass.draw(0..3, 0..1);
        }
        if let Some(bloom) = &self.scene_bloom {
            let mut rpass =
                output.begin_pass("scene-bloom-extract-h", &bloom.bloom_rt.view, dont_care());
            rpass.set_pipeline(&bloom.extract_h_pipeline);
            rpass.set_bind_group(0, &bloom.extract_h_bg, &[]);
            rpass.draw(0..3, 0..1);
            drop(rpass);
            let mut rpass =
                output.begin_pass("scene-bloom-blur-v-add", target_view, wgpu::LoadOp::Load);
            rpass.set_pipeline(&bloom.blur_v_add_pipeline);
            rpass.set_bind_group(0, &bloom.blur_v_add_bg, &[]);
            rpass.draw(0..3, 0..1);
        }
    }
}
