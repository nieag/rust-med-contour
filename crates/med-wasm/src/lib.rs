//! Browser WebAssembly bindings exposing `WorkspaceSession` and unified WebGPU/WebGL2
//! `wgpu` rendering for the React UI.
//!
//! Layer 5c: depends on `med-app`, `med-render`, `med-core`, `med-roi`, `med-io`.

#[cfg(target_arch = "wasm32")]
use med_app::{EditCommand, WorkspaceSession};
#[cfg(target_arch = "wasm32")]
use med_io::PhantomKind;
#[cfg(target_arch = "wasm32")]
use med_render::{GpuContext, QuadPick, RenderSurfaceDesc, ViewportRenderer, ViewportTarget};
#[cfg(target_arch = "wasm32")]
use serde::Serialize;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
#[derive(Serialize)]
struct PickResult {
    hit: bool,
    plane: Option<med_core::SlicePlane>,
    slice_index: Option<usize>,
    ijk: Option<[f64; 3]>,
    lps: Option<[f64; 3]>,
    is_oblique: bool,
    oblique_frame: Option<med_core::PlaneFrame>,
}

/// WebAssembly workbench binding `WorkspaceSession` + `wgpu` WebGPU/WebGL2 canvas surface.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
#[derive(Debug)]
pub struct WasmWorkbench {
    session: WorkspaceSession,
    renderer: ViewportRenderer,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl WasmWorkbench {
    /// Creates a new `WasmWorkbench` bound to an HTML `<canvas>` initialized with the Pelvis phantom.
    pub async fn create(
        canvas: web_sys::HtmlCanvasElement,
        width: u32,
        height: u32,
    ) -> Result<WasmWorkbench, JsValue> {
        let w = width.max(2);
        let h = height.max(2);
        let (ctx, surface, config) = GpuContext::new_for_canvas(canvas, w, h)
            .await
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        let renderer = ViewportRenderer::new(ctx, config.format);
        let session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        Ok(Self {
            session,
            renderer,
            surface,
            config,
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(2);
        let h = height.max(2);
        if self.config.width != w || self.config.height != h {
            self.config.width = w;
            self.config.height = h;
            self.surface
                .configure(&self.renderer.ctx.device, &self.config);
        }
    }

    pub fn render(&mut self) -> Result<(), JsValue> {
        let frame = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface
                    .configure(&self.renderer.ctx.device, &self.config);
                self.surface
                    .get_current_texture()
                    .map_err(|e| JsValue::from_str(&format!("surface error: {e}")))?
            }
            Err(e) => return Err(JsValue::from_str(&format!("surface error: {e}"))),
        };
        let tex_w = frame.texture.width().max(2);
        let tex_h = frame.texture.height().max(2);
        self.config.width = tex_w;
        self.config.height = tex_h;
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.renderer
            .render_into_view(
                &view,
                RenderSurfaceDesc {
                    width: tex_w,
                    height: tex_h,
                    target: ViewportTarget::Quad,
                },
                &self.session.volume,
                &mut self.session.rois,
                &self.session.view_state,
            )
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        frame.present();
        Ok(())
    }

    pub fn dispatch(&mut self, command_json: &str) -> Result<String, JsValue> {
        let cmd: EditCommand = serde_json::from_str(command_json)
            .map_err(|e| JsValue::from_str(&format!("invalid EditCommand JSON: {e}")))?;
        let summary = self
            .session
            .dispatch(cmd)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        serde_json::to_string(&summary).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn get_state_json(&mut self) -> Result<String, JsValue> {
        let summary = self
            .session
            .summary()
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        serde_json::to_string(&summary).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn load_nifti_bytes(&mut self, bytes: &[u8]) -> Result<String, JsValue> {
        let summary = self
            .session
            .load_nifti_bytes(bytes)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        serde_json::to_string(&summary).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn load_rtstruct_bytes(&mut self, bytes: &[u8]) -> Result<String, JsValue> {
        let summary = self
            .session
            .load_rtstruct_bytes(bytes)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        serde_json::to_string(&summary).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn export_rtstruct_bytes(&mut self) -> Result<Vec<u8>, JsValue> {
        self.session
            .export_rtstruct_bytes()
            .map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn export_nifti_bytes(&self) -> Result<Vec<u8>, JsValue> {
        self.session
            .export_nifti_gz_bytes()
            .map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn screen_to_lps(&self, norm_x: f64, norm_y: f64) -> String {
        let pick = ViewportRenderer::quad_pick(
            &self.session.volume,
            &self.session.view_state,
            norm_x,
            norm_y,
            self.config.width,
            self.config.height,
        );
        let res = match pick {
            Some(QuadPick {
                plane,
                slice_index,
                ijk,
                lps,
                is_oblique,
                oblique_frame,
            }) => PickResult {
                hit: true,
                plane: Some(plane),
                slice_index: Some(slice_index),
                ijk: Some(ijk),
                lps: Some(lps),
                is_oblique,
                oblique_frame,
            },
            None => PickResult {
                hit: false,
                plane: None,
                slice_index: None,
                ijk: None,
                lps: None,
                is_oblique: false,
                oblique_frame: None,
            },
        };
        serde_json::to_string(&res)
            .unwrap_or_else(|_| "{\"hit\":false,\"is_oblique\":false}".to_string())
    }

    pub fn gpu_info(&self) -> String {
        format!(
            "{} ({})",
            self.renderer.ctx.adapter_name, self.renderer.ctx.backend_name
        )
    }
}

/// Native build marker confirming workspace linkage.
#[cfg(not(target_arch = "wasm32"))]
pub fn wasm_target_note() -> &'static str {
    "med-wasm provides wasm-bindgen exports on wasm32-unknown-unknown"
}
