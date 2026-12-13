use med_core::{MedError, Result};

/// Shared `wgpu` device, queue, and optional instance for native, external `egui`, and browser rendering.
#[derive(Debug)]
pub struct GpuContext {
    pub instance: Option<wgpu::Instance>,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_name: String,
    pub backend_name: String,
}

impl GpuContext {
    /// Wraps an externally owned `wgpu` device and queue (such as `eframe`/`egui_wgpu`).
    pub fn from_external(
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter_name: impl Into<String>,
        backend_name: impl Into<String>,
    ) -> Self {
        Self {
            instance: None,
            device,
            queue,
            adapter_name: adapter_name.into(),
            backend_name: backend_name.into(),
        }
    }
    /// Initializes a headless native GPU context (Metal on macOS, Vulkan/DX12, or fallback).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new_headless() -> Result<Self> {
        pollster::block_on(Self::new_headless_async())
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn new_headless_async() -> Result<Self> {
        let instance = wgpu::Instance::default();
        let adapter = match instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
            })
            .await
        {
            Some(a) => a,
            None => instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: None,
                    force_fallback_adapter: true,
                })
                .await
                .ok_or_else(|| {
                    MedError::Render("no wgpu adapter available for headless rendering".into())
                })?,
        };

        let info = adapter.get_info();
        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("med-render-headless"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                        .using_resolution(adapter.limits()),
                    memory_hints: wgpu::MemoryHints::Performance,
                },
                None,
            )
            .await
            .map_err(|e| MedError::Render(format!("request_device failed: {e}")))?;

        Ok(Self {
            instance: Some(instance),
            device,
            queue,
            adapter_name: info.name,
            backend_name: format!("{:?}", info.backend),
        })
    }

    /// Initializes a WebGPU / WebGL2 `wgpu` context bound to an HTML `<canvas>`.
    #[cfg(target_arch = "wasm32")]
    pub async fn new_for_canvas(
        canvas: web_sys::HtmlCanvasElement,
        width: u32,
        height: u32,
    ) -> Result<(Self, wgpu::Surface<'static>, wgpu::SurfaceConfiguration)> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL,
            ..Default::default()
        });
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(|e| MedError::Render(format!("create_surface failed: {e}")))?;

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .ok_or_else(|| MedError::Render("no WebGPU/WebGL adapter available".into()))?;

        let info = adapter.get_info();
        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("med-render-wasm"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                        .using_resolution(adapter.limits()),
                    memory_hints: wgpu::MemoryHints::Performance,
                },
                None,
            )
            .await
            .map_err(|e| MedError::Render(format!("request_device failed: {e}")))?;

        device.on_uncaptured_error(Box::new(|err| {
            web_sys::console::error_1(&format!("wgpu uncaptured error: {err}").into());
        }));

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .unwrap_or(caps.formats[0]);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let backend_name = format!("{:?}", info.backend);
        let adapter_name = if info.name.trim().is_empty() {
            backend_name.clone()
        } else {
            info.name
        };

        let ctx = Self {
            instance: Some(instance),
            device,
            queue,
            adapter_name,
            backend_name,
        };
        Ok((ctx, surface, config))
    }
}
