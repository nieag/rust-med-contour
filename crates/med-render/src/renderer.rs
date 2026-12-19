use serde::{Deserialize, Serialize};

#[cfg(not(target_arch = "wasm32"))]
use med_core::MedError;
use med_core::{ImageVolume, PlaneFrame, Result, SlicePlane, VolumeGeometry, WindowLevel};
use med_roi::RoiSet;

use crate::context::GpuContext;
#[cfg(not(target_arch = "wasm32"))]
use crate::hud::encode_rgba_png;
use crate::mesh_pass::{MeshFrame, MeshPass};
use crate::mpr_pass::{
    MprFrame, MprPass, ObliqueFrame, compute_aspect_scale, compute_aspect_scale_mm,
};

/// Cache hit/miss statistics across `MprPass` and `MeshPass`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderCacheStats {
    pub mpr_hu_hits: usize,
    pub mpr_hu_misses: usize,
    pub mpr_contour_hits: usize,
    pub mpr_contour_misses: usize,
    pub mesh_gpu_hits: usize,
    pub mesh_gpu_misses: usize,
}

/// Interactive viewport camera, window/level, oblique plane, and overlay state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewState {
    pub crosshair_ijk: [usize; 3],
    pub window_level: WindowLevel,
    pub camera_yaw: f32,
    pub camera_pitch: f32,
    pub camera_distance: f32,
    pub show_fill: bool,
    pub show_contours: bool,
    pub show_crosshair: bool,
    #[serde(default)]
    pub oblique_enabled: bool,
    #[serde(default)]
    pub oblique_tilt_x_deg: f64,
    #[serde(default)]
    pub oblique_tilt_y_deg: f64,
    #[serde(default)]
    pub oblique_spin_z_deg: f64,
    #[serde(default)]
    pub oblique_offset_mm: f64,
    #[serde(default)]
    pub show_sdf_debug: bool,
    #[serde(default)]
    pub margin_preview_mm: f32,
}

impl ViewState {
    pub fn for_volume(volume: &ImageVolume) -> Self {
        Self {
            crosshair_ijk: volume.geometry.center_ijk(),
            window_level: WindowLevel::SOFT_TISSUE,
            camera_yaw: 0.45,
            camera_pitch: 0.28,
            camera_distance: 320.0,
            show_fill: false,
            show_contours: true,
            show_crosshair: true,
            oblique_enabled: false,
            oblique_tilt_x_deg: 0.0,
            oblique_tilt_y_deg: 0.0,
            oblique_spin_z_deg: 0.0,
            oblique_offset_mm: 0.0,
            show_sdf_debug: false,
            margin_preview_mm: 0.0,
        }
    }

    /// Computes the active oblique `PlaneFrame` anchored at `geom.center_ijk()` in LPS mm.
    pub fn active_oblique_frame(&self, geom: &VolumeGeometry) -> PlaneFrame {
        let c_ijk = geom.center_ijk();
        let center_lps = geom.ijk_to_lps([c_ijk[0] as f64, c_ijk[1] as f64, c_ijk[2] as f64]);
        PlaneFrame::from_euler_deg(
            geom,
            center_lps,
            self.oblique_tilt_x_deg,
            self.oblique_tilt_y_deg,
            self.oblique_spin_z_deg,
        )
        .offset_along_normal(self.oblique_offset_mm)
    }
}

/// Which viewport layout to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewportTarget {
    Mpr(SlicePlane),
    Oblique,
    Mesh3D,
    Quad,
}

/// Physical and plane hit metadata returned from 2D quadrant picking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuadPick {
    pub plane: SlicePlane,
    pub slice_index: usize,
    pub ijk: [f64; 3],
    pub lps: [f64; 3],
    pub is_oblique: bool,
    pub oblique_frame: Option<PlaneFrame>,
}

/// Render target dimensions and viewport layout selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RenderSurfaceDesc {
    pub width: u32,
    pub height: u32,
    pub target: ViewportTarget,
}

/// Unified `wgpu` renderer shared across headless QA, CLI, MCP, WASM WebGPU/WebGL2, and Tauri.
#[derive(Debug)]
pub struct ViewportRenderer {
    pub ctx: GpuContext,
    #[cfg(not(target_arch = "wasm32"))]
    target_format: wgpu::TextureFormat,
    mpr_pass: MprPass,
    mesh_pass: MeshPass,
    depth_tex: Option<(u32, u32, wgpu::Texture)>,
}

impl ViewportRenderer {
    pub fn new(ctx: GpuContext, target_format: wgpu::TextureFormat) -> Self {
        let mpr_pass = MprPass::new(&ctx.device, target_format);
        let mesh_pass = MeshPass::new(&ctx.device, target_format);
        Self {
            ctx,
            #[cfg(not(target_arch = "wasm32"))]
            target_format,
            mpr_pass,
            mesh_pass,
            depth_tex: None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn new_headless() -> Result<Self> {
        let ctx = GpuContext::new_headless()?;
        Ok(Self::new(ctx, wgpu::TextureFormat::Rgba8Unorm))
    }

    /// Returns accumulated cache hit/miss counters across MPR and 3D mesh passes.
    pub fn cache_stats(&self) -> RenderCacheStats {
        RenderCacheStats {
            mpr_hu_hits: self.mpr_pass.hu_hits,
            mpr_hu_misses: self.mpr_pass.hu_misses,
            mpr_contour_hits: self.mpr_pass.contour_hits,
            mpr_contour_misses: self.mpr_pass.contour_misses,
            mesh_gpu_hits: self.mesh_pass.gpu_hits,
            mesh_gpu_misses: self.mesh_pass.gpu_misses,
        }
    }

    /// Resets renderer cache hit/miss counters to zero.
    pub fn reset_cache_stats(&mut self) {
        self.mpr_pass.reset_stats();
        self.mesh_pass.reset_stats();
    }

    fn ensure_depth_view(&mut self, width: u32, height: u32) -> wgpu::TextureView {
        let w = width.max(1);
        let h = height.max(1);
        if let Some((tw, th, ref tex)) = self.depth_tex
            && tw == w
            && th == h
        {
            return tex.create_view(&Default::default());
        }
        let tex = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport-depth-tex"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let (_, _, stored) = self.depth_tex.insert((w, h, tex));
        stored.create_view(&Default::default())
    }

    /// Renders `desc.target` directly into an existing `wgpu::TextureView`.
    pub fn render_into_view(
        &mut self,
        target_view: &wgpu::TextureView,
        desc: RenderSurfaceDesc,
        volume: &ImageVolume,
        rois: &mut RoiSet,
        view_state: &ViewState,
    ) -> Result<()> {
        let w = desc.width.max(2);
        let h = desc.height.max(2);
        let depth_view = self.ensure_depth_view(w, h);

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("viewport-encoder"),
            });

        {
            let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewport-clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.043,
                            g: 0.059,
                            b: 0.078,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
        }

        match desc.target {
            ViewportTarget::Mpr(plane) => {
                let frame = MprFrame {
                    vp_rect: [0, 0, w, h],
                    plane,
                    view_state,
                };
                self.mpr_pass.render_into(
                    &self.ctx,
                    &mut encoder,
                    target_view,
                    &frame,
                    volume,
                    rois,
                )?;
            }
            ViewportTarget::Oblique => {
                let frame = ObliqueFrame {
                    vp_rect: [0, 0, w, h],
                    view_state,
                };
                self.mpr_pass.render_oblique_into(
                    &self.ctx,
                    &mut encoder,
                    target_view,
                    &frame,
                    volume,
                    rois,
                )?;
            }
            ViewportTarget::Mesh3D => {
                let frame = MeshFrame {
                    vp_rect: [0, 0, w, h],
                    geom: &volume.geometry,
                    view_state,
                };
                self.mesh_pass.render_into(
                    &self.ctx,
                    &mut encoder,
                    target_view,
                    &depth_view,
                    &frame,
                    rois,
                )?;
            }
            ViewportTarget::Quad => {
                let gap = 2u32;
                let half_w = (w.saturating_sub(gap)) / 2;
                let half_h = (h.saturating_sub(gap)) / 2;
                let right_x = half_w + gap;
                let bottom_y = half_h + gap;
                let right_w = w.saturating_sub(right_x);
                let bottom_h = h.saturating_sub(bottom_y);

                if view_state.oblique_enabled {
                    let ob_frame = ObliqueFrame {
                        vp_rect: [0, 0, half_w, half_h],
                        view_state,
                    };
                    self.mpr_pass.render_oblique_into(
                        &self.ctx,
                        &mut encoder,
                        target_view,
                        &ob_frame,
                        volume,
                        rois,
                    )?;
                } else {
                    let ax_frame = MprFrame {
                        vp_rect: [0, 0, half_w, half_h],
                        plane: SlicePlane::Axial,
                        view_state,
                    };
                    self.mpr_pass.render_into(
                        &self.ctx,
                        &mut encoder,
                        target_view,
                        &ax_frame,
                        volume,
                        rois,
                    )?;
                }

                for (rect, plane) in [
                    ([right_x, 0, right_w, half_h], SlicePlane::Coronal),
                    ([0, bottom_y, half_w, bottom_h], SlicePlane::Sagittal),
                ] {
                    let frame = MprFrame {
                        vp_rect: rect,
                        plane,
                        view_state,
                    };
                    self.mpr_pass.render_into(
                        &self.ctx,
                        &mut encoder,
                        target_view,
                        &frame,
                        volume,
                        rois,
                    )?;
                }

                let frame = MeshFrame {
                    vp_rect: [right_x, bottom_y, right_w, bottom_h],
                    geom: &volume.geometry,
                    view_state,
                };
                self.mesh_pass.render_into(
                    &self.ctx,
                    &mut encoder,
                    target_view,
                    &depth_view,
                    &frame,
                    rois,
                )?;
            }
        }

        self.ctx.queue.submit(Some(encoder.finish()));
        Ok(())
    }

    /// Maps normalized Quad viewport coordinates `(norm_x, norm_y)` in `[0, 1]` to a slice plane
    /// and continuous `(ijk, lps)` coordinates (or `None` if outside image / in 3D quadrant).
    pub fn quad_pick(
        volume: &ImageVolume,
        view_state: &ViewState,
        norm_x: f64,
        norm_y: f64,
        vp_w: u32,
        vp_h: u32,
    ) -> Option<QuadPick> {
        let half_w = vp_w / 2;
        let half_h = vp_h / 2;
        if view_state.oblique_enabled && norm_x < 0.5 && norm_y < 0.5 {
            let local_u = norm_x * 2.0;
            let local_v = norm_y * 2.0;
            let frame = view_state.active_oblique_frame(&volume.geometry);
            let (scale_x, scale_y) = compute_aspect_scale_mm(
                frame.width_mm,
                frame.height_mm,
                half_w.max(1),
                half_h.max(1),
            );
            let u_norm = (local_u - 0.5) / scale_x as f64 + 0.5;
            let v_norm = (local_v - 0.5) / scale_y as f64 + 0.5;
            if !(0.0..=1.0).contains(&u_norm) || !(0.0..=1.0).contains(&v_norm) {
                return None;
            }
            let lps = frame.norm_uv_to_lps(u_norm, v_norm);
            let ijk = volume.geometry.lps_to_ijk(lps);
            let slice_index = ijk[2]
                .round()
                .clamp(0.0, volume.geometry.dims[2].saturating_sub(1) as f64)
                as usize;
            return Some(QuadPick {
                plane: SlicePlane::Axial,
                slice_index,
                ijk,
                lps,
                is_oblique: true,
                oblique_frame: Some(frame),
            });
        }

        let (plane, local_u, local_v, q_w, q_h) = if norm_x < 0.5 && norm_y < 0.5 {
            (
                SlicePlane::Axial,
                norm_x * 2.0,
                norm_y * 2.0,
                half_w,
                half_h,
            )
        } else if norm_x >= 0.5 && norm_y < 0.5 {
            (
                SlicePlane::Coronal,
                (norm_x - 0.5) * 2.0,
                norm_y * 2.0,
                half_w,
                half_h,
            )
        } else if norm_x < 0.5 && norm_y >= 0.5 {
            (
                SlicePlane::Sagittal,
                norm_x * 2.0,
                (norm_y - 0.5) * 2.0,
                half_w,
                half_h,
            )
        } else {
            return None;
        };

        let (scale_x, scale_y) =
            compute_aspect_scale(&volume.geometry, plane, q_w.max(1), q_h.max(1));
        let u_norm = (local_u - 0.5) / scale_x as f64 + 0.5;
        let v_norm = (local_v - 0.5) / scale_y as f64 + 0.5;
        if !(0.0..=1.0).contains(&u_norm) || !(0.0..=1.0).contains(&v_norm) {
            return None;
        }
        let slice_index = plane.slice_from_crosshair(&volume.geometry, view_state.crosshair_ijk);
        let ijk = plane.norm_uv_to_ijk_f64(volume.geometry.dims, slice_index, u_norm, v_norm);
        let lps = volume.geometry.ijk_to_lps(ijk);
        Some(QuadPick {
            plane,
            slice_index,
            ijk,
            lps,
            is_oblique: false,
            oblique_frame: None,
        })
    }

    /// Renders offscreen to a tightly packed RGBA8 buffer (`width * height * 4` bytes).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn render_to_rgba(
        &mut self,
        width: u32,
        height: u32,
        target: ViewportTarget,
        volume: &ImageVolume,
        rois: &mut RoiSet,
        view_state: &ViewState,
    ) -> Result<Vec<u8>> {
        let w = width.max(2);
        let h = height.max(2);

        let color_tex = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen-color"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&Default::default());

        self.render_into_view(
            &color_view,
            RenderSurfaceDesc {
                width: w,
                height: h,
                target,
            },
            volume,
            rois,
            view_state,
        )?;

        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let unpadded_bpr = w * 4;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;

        let staging = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offscreen-readback"),
            size: (padded_bpr * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("readback-encoder"),
            });
        encoder.copy_texture_to_buffer(
            color_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.submit(Some(encoder.finish()));

        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.ctx.device.poll(wgpu::Maintain::Wait);
        rx.recv()
            .map_err(|e| MedError::Render(format!("readback channel error: {e}")))?
            .map_err(|e| MedError::Render(format!("buffer map failed: {e}")))?;

        let mapped = slice.get_mapped_range();
        let mut rgba = Vec::with_capacity((unpadded_bpr * h) as usize);
        for row in 0..h {
            let start = (row * padded_bpr) as usize;
            let end = start + unpadded_bpr as usize;
            rgba.extend_from_slice(&mapped[start..end]);
        }
        drop(mapped);
        staging.unmap();

        Ok(rgba)
    }

    /// Renders offscreen directly into encoded PNG bytes.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn render_to_png(
        &mut self,
        width: u32,
        height: u32,
        target: ViewportTarget,
        volume: &ImageVolume,
        rois: &mut RoiSet,
        view_state: &ViewState,
    ) -> Result<Vec<u8>> {
        let rgba = self.render_to_rgba(width, height, target, volume, rois, view_state)?;
        encode_rgba_png(width.max(2), height.max(2), &rgba)
    }
}
