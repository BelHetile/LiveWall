use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::render::error::{RenderError, Result};

const UPLOAD_FLUSH_BYTES: usize = 8 * 1024 * 1024;

pub struct GpuContext {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    lost: Arc<AtomicBool>,
    pending_upload: AtomicUsize,
    flushing: Mutex<()>,
}

impl GpuContext {
    pub fn new() -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::METAL,
            flags: wgpu::InstanceFlags::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            backend_options: wgpu::BackendOptions::default(),
            display: None,
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            ..Default::default()
        }))
        .map_err(|error| RenderError::Adapter(error.to_string()))?;
        let limits = adapter.limits();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("scene"),
            required_features: adapter.features() & wgpu::Features::TEXTURE_COMPRESSION_BC,
            required_limits: wgpu::Limits {
                max_inter_stage_shader_variables: limits.max_inter_stage_shader_variables,
                ..wgpu::Limits::downlevel_defaults().using_resolution(limits)
            },
            memory_hints: wgpu::MemoryHints::Manual {
                suballocated_device_memory_block_size: (4 * 1024 * 1024)..(8 * 1024 * 1024),
            },
            ..Default::default()
        }))
        .map_err(|error| RenderError::Device(error.to_string()))?;
        let lost = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&lost);
        device.set_device_lost_callback(move |reason, message| {
            tracing::error!(?reason, %message, "GPU device lost");
            flag.store(true, Ordering::Release);
        });
        return Ok(Self {
            instance,
            adapter,
            device,
            queue,
            lost,
            pending_upload: AtomicUsize::new(0),
            flushing: Mutex::new(()),
        });
    }

    pub fn instance(&self) -> &wgpu::Instance {
        return &self.instance;
    }

    pub fn device(&self) -> &wgpu::Device {
        return &self.device;
    }

    pub fn queue(&self) -> &wgpu::Queue {
        return &self.queue;
    }

    pub fn is_device_lost(&self) -> bool {
        return self.lost.load(Ordering::Acquire);
    }

    pub fn record_texture_upload_bytes(&self, bytes: usize) {
        let total = self.pending_upload.fetch_add(bytes, Ordering::AcqRel) + bytes;
        if total >= UPLOAD_FLUSH_BYTES
            && let Ok(_guard) = self.flushing.lock()
            && self.pending_upload.load(Ordering::Acquire) >= UPLOAD_FLUSH_BYTES
        {
            self.flush();
        }
    }

    pub fn flush_uploads(&self) {
        if let Ok(_guard) = self.flushing.lock() {
            self.flush();
        }
    }

    fn flush(&self) {
        self.pending_upload.store(0, Ordering::Release);
        self.queue.submit(std::iter::empty());
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    pub fn supports_bc_compression(&self) -> bool {
        return self
            .device
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
    }

    pub fn surface_config(
        &self,
        surface: &wgpu::Surface<'_>,
        (width, height): (u32, u32),
    ) -> Result<wgpu::SurfaceConfiguration> {
        let offered = surface.get_capabilities(&self.adapter);
        if !offered.formats.contains(&wgpu::TextureFormat::Bgra8Unorm) {
            return Err(RenderError::SurfaceCreation("unsupported format".into()));
        }
        return Ok(wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: wgpu::TextureFormat::Bgra8Unorm,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: Vec::new(),
        });
    }
}
