use std::sync::Arc;
use std::time::Instant;

use eframe::egui;
use eframe::egui_wgpu;
use eframe::wgpu;

use med_app::{EditCommand, SessionSummary, WorkspaceSession};
use med_core::{PlaneFrame, SlicePlane};
use med_io::PhantomKind;
use med_render::{GpuContext, RenderSurfaceDesc, ViewportRenderer, ViewportTarget};
use med_roi::{
    BooleanOp, RepresentationKind, RoiId, RtRoiType, SdfDebugBoxKind, sample_open_catmull_rom_2d,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolMode {
    Crosshair,
    Brush,
    Eraser,
    Spline,
    Deform,
}

#[derive(Debug, Clone, Default)]
struct DragState {
    mode: Option<DragKind>,
    last_lps: Option<[f64; 3]>,
    last_plane: Option<SlicePlane>,
    last_slice: Option<usize>,
    last_oblique_origin: Option<[i64; 3]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragKind {
    MprTool,
    Orbit3d,
    WindowLevel,
}

struct QuadTarget {
    width: u32,
    height: u32,
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    tex_id: egui::TextureId,
}

#[derive(Debug, Clone, Copy, Default)]
struct SdfDebugCounts {
    macro_tiles: usize,
    solid_inside: usize,
    l0: usize,
    l1: usize,
    l2: usize,
    dirty: usize,
    sharp_normals: usize,
    total_normals: usize,
    finest_mm: f32,
}

struct MedEguiApp {
    session: WorkspaceSession,
    summary: SessionSummary,
    renderer: ViewportRenderer,
    egui_renderer: Arc<egui::mutex::RwLock<egui_wgpu::Renderer>>,
    quad: QuadTarget,
    dirty: bool,
    selected_roi_id: Option<RoiId>,
    phantom: PhantomKind,
    tool: ToolMode,
    brush_radius_mm: f64,
    margin_mm: f64,
    boolean_other_id: Option<RoiId>,
    last_edit_ms: f64,
    last_render_ms: f64,
    status_msg: Option<String>,
    drag: DragState,
    scroll_accum: f32,
    scroll_pane: Option<u8>,
    sdf_debug_cache: Option<(RoiId, u64, SdfDebugCounts)>,
    draft_spline_lps: Vec<[f64; 3]>,
    draft_spline_screen: Vec<egui::Pos2>,
    draft_spline_frame: Option<PlaneFrame>,
    draft_spline_plane: Option<SlicePlane>,
    draft_spline_slice: Option<usize>,
    draft_spline_key: Option<String>,
}

fn create_quad_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("egui-quad-target"),
        size: wgpu::Extent3d {
            width: width.max(2),
            height: height.max(2),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

impl MedEguiApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Result<Self, String> {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = egui::Color32::from_rgb(13, 19, 29);
        visuals.window_fill = egui::Color32::from_rgb(15, 23, 36);
        cc.egui_ctx.set_visuals(visuals);

        let wgpu_state = cc
            .wgpu_render_state
            .as_ref()
            .ok_or_else(|| "eframe initialized without wgpu backend".to_string())?;
        let info = wgpu_state.adapter.get_info();
        let gpu_ctx = GpuContext::from_external(
            wgpu_state.device.clone(),
            wgpu_state.queue.clone(),
            info.name,
            format!("{:?}", info.backend),
        );
        let renderer = ViewportRenderer::new(gpu_ctx, wgpu::TextureFormat::Rgba8Unorm);

        let (tex, view) = create_quad_texture(&renderer.ctx.device, 1024, 800);
        let tex_id = wgpu_state.renderer.write().register_native_texture(
            &renderer.ctx.device,
            &view,
            wgpu::FilterMode::Linear,
        );

        let mut session =
            WorkspaceSession::from_phantom(PhantomKind::Pelvis).map_err(|e| e.to_string())?;
        let summary = session.summary().map_err(|e| e.to_string())?;
        let selected_roi_id = summary.rois.first().map(|r| r.id);
        let boolean_other_id = summary.rois.get(1).map(|r| r.id);

        Ok(Self {
            session,
            summary,
            renderer,
            egui_renderer: wgpu_state.renderer.clone(),
            quad: QuadTarget {
                width: 1024,
                height: 800,
                _texture: tex,
                view,
                tex_id,
            },
            dirty: true,
            selected_roi_id,
            phantom: PhantomKind::Pelvis,
            tool: ToolMode::Crosshair,
            brush_radius_mm: 12.0,
            margin_mm: 5.0,
            boolean_other_id,
            last_edit_ms: 0.0,
            last_render_ms: 0.0,
            status_msg: None,
            drag: DragState::default(),
            scroll_accum: 0.0,
            scroll_pane: None,
            sdf_debug_cache: None,
            draft_spline_lps: Vec::new(),
            draft_spline_screen: Vec::new(),
            draft_spline_frame: None,
            draft_spline_plane: None,
            draft_spline_slice: None,
            draft_spline_key: None,
        })
    }

    fn clear_spline_draft(&mut self) {
        self.draft_spline_lps.clear();
        self.draft_spline_screen.clear();
        self.draft_spline_frame = None;
        self.draft_spline_plane = None;
        self.draft_spline_slice = None;
        self.draft_spline_key = None;
    }

    fn commit_spline_draft(&mut self) {
        if let (Some(roi_id), Some(plane), Some(slice_index)) = (
            self.selected_roi_id,
            self.draft_spline_plane,
            self.draft_spline_slice,
        ) && self.draft_spline_lps.len() >= 2
        {
            let pts = std::mem::take(&mut self.draft_spline_lps);
            let frame = self.draft_spline_frame.take();
            self.clear_spline_draft();
            self.dispatch(EditCommand::ApplySpline {
                roi_id,
                frame,
                plane,
                slice_index,
                control_points_lps: pts,
            });
            return;
        }
        self.clear_spline_draft();
    }

    fn add_spline_point_at(&mut self, norm_x: f64, norm_y: f64, screen_pos: egui::Pos2) {
        let Some(pick) = ViewportRenderer::quad_pick(
            &self.session.volume,
            &self.session.view_state,
            norm_x,
            norm_y,
            self.quad.width,
            self.quad.height,
        ) else {
            return;
        };
        let key = if pick.is_oblique
            && let Some(f) = pick.oblique_frame
        {
            format!(
                "ob_{:.2}_{:.2}_{:.2}",
                f.origin_lps[0], f.origin_lps[1], f.origin_lps[2]
            )
        } else {
            format!("{:?}_{}", pick.plane, pick.slice_index)
        };
        if self.draft_spline_key.as_ref() != Some(&key) {
            self.clear_spline_draft();
            self.draft_spline_key = Some(key);
            self.draft_spline_frame = if pick.is_oblique {
                pick.oblique_frame
            } else {
                None
            };
            self.draft_spline_plane = Some(pick.plane);
            self.draft_spline_slice = Some(pick.slice_index);
        }
        self.draft_spline_lps.push(pick.lps);
        self.draft_spline_screen.push(screen_pos);
    }

    fn dispatch(&mut self, cmd: EditCommand) {
        let t0 = Instant::now();
        match self.session.dispatch(cmd) {
            Ok(summary) => {
                self.last_edit_ms = t0.elapsed().as_secs_f64() * 1000.0;
                if let Some(created_id) = summary.last_created_roi_id
                    && summary.rois.iter().any(|r| r.id == created_id)
                {
                    self.selected_roi_id = Some(created_id);
                } else if self
                    .selected_roi_id
                    .is_none_or(|cur| !summary.rois.iter().any(|r| r.id == cur))
                {
                    self.selected_roi_id = summary.rois.first().map(|r| r.id);
                }
                self.summary = summary;
                self.status_msg = None;
                self.dirty = true;
            }
            Err(err) => {
                self.status_msg = Some(err.to_string());
            }
        }
    }

    fn ensure_rendered(&mut self, width: u32, height: u32) {
        let w = width.max(2);
        let h = height.max(2);
        if self.quad.width != w || self.quad.height != h {
            let (tex, view) = create_quad_texture(&self.renderer.ctx.device, w, h);
            self.egui_renderer
                .write()
                .update_egui_texture_from_wgpu_texture(
                    &self.renderer.ctx.device,
                    &view,
                    wgpu::FilterMode::Linear,
                    self.quad.tex_id,
                );
            self.quad.width = w;
            self.quad.height = h;
            self.quad._texture = tex;
            self.quad.view = view;
            self.dirty = true;
        }

        if self.dirty {
            let t0 = Instant::now();
            if let Err(err) = self.renderer.render_into_view(
                &self.quad.view,
                RenderSurfaceDesc {
                    width: self.quad.width,
                    height: self.quad.height,
                    target: ViewportTarget::Quad,
                },
                &self.session.volume,
                &mut self.session.rois,
                &self.session.view_state,
            ) {
                self.status_msg = Some(err.to_string());
            } else {
                self.last_render_ms = t0.elapsed().as_secs_f64() * 1000.0;
                self.dirty = false;
            }
        }
    }

    fn apply_mpr_tool_at(&mut self, norm_x: f64, norm_y: f64, is_click: bool) {
        let Some(pick) = ViewportRenderer::quad_pick(
            &self.session.volume,
            &self.session.view_state,
            norm_x,
            norm_y,
            self.quad.width,
            self.quad.height,
        ) else {
            return;
        };

        if self.tool == ToolMode::Crosshair {
            let ijk = [
                pick.ijk[0].round().max(0.0) as usize,
                pick.ijk[1].round().max(0.0) as usize,
                pick.ijk[2].round().max(0.0) as usize,
            ];
            if self.session.view_state.crosshair_ijk != ijk {
                self.dispatch(EditCommand::SetCrosshair { ijk });
            }
            return;
        }

        let Some(roi_id) = self.selected_roi_id else {
            return;
        };

        match self.tool {
            ToolMode::Brush | ToolMode::Eraser => {
                let erase = self.tool == ToolMode::Eraser;
                if pick.is_oblique
                    && let Some(ob_frame) = pick.oblique_frame
                {
                    let ob_key = [
                        (ob_frame.origin_lps[0] * 100.0).round() as i64,
                        (ob_frame.origin_lps[1] * 100.0).round() as i64,
                        (ob_frame.origin_lps[2] * 100.0).round() as i64,
                    ];
                    let same_ob = !is_click && self.drag.last_oblique_origin == Some(ob_key);
                    let prev_lps = if same_ob { self.drag.last_lps } else { None };
                    if let Some(prev) = prev_lps
                        && dist_lps(pick.lps, prev) < 0.25
                    {
                        return;
                    }
                    self.drag.last_lps = Some(pick.lps);
                    self.drag.last_oblique_origin = Some(ob_key);
                    self.drag.last_plane = None;
                    self.drag.last_slice = None;
                    self.dispatch(EditCommand::ObliqueContourBrush {
                        roi_id,
                        frame: ob_frame,
                        center_lps: pick.lps,
                        prev_lps,
                        radius_mm: self.brush_radius_mm,
                        erase,
                    });
                    return;
                }

                let same_slice = !is_click
                    && self.drag.last_oblique_origin.is_none()
                    && self.drag.last_plane == Some(pick.plane)
                    && self.drag.last_slice == Some(pick.slice_index);
                let prev_lps = if same_slice { self.drag.last_lps } else { None };
                if let Some(prev) = prev_lps
                    && dist_lps(pick.lps, prev) < 0.25
                {
                    return;
                }
                self.drag.last_lps = Some(pick.lps);
                self.drag.last_plane = Some(pick.plane);
                self.drag.last_slice = Some(pick.slice_index);
                self.drag.last_oblique_origin = None;
                self.dispatch(EditCommand::ContourBrush2D {
                    roi_id,
                    plane: pick.plane,
                    slice_index: pick.slice_index,
                    center_lps: pick.lps,
                    prev_lps,
                    radius_mm: self.brush_radius_mm,
                    erase,
                });
            }
            ToolMode::Deform => {
                let ob_key = pick.oblique_frame.map(|f| {
                    [
                        (f.origin_lps[0] * 100.0).round() as i64,
                        (f.origin_lps[1] * 100.0).round() as i64,
                        (f.origin_lps[2] * 100.0).round() as i64,
                    ]
                });
                let same_target = !is_click
                    && self.drag.last_plane == Some(pick.plane)
                    && self.drag.last_slice == Some(pick.slice_index)
                    && self.drag.last_oblique_origin == ob_key;
                let prev_lps = if same_target {
                    self.drag.last_lps
                } else {
                    None
                };
                self.drag.last_plane = Some(pick.plane);
                self.drag.last_slice = Some(pick.slice_index);
                self.drag.last_oblique_origin = ob_key;
                if let Some(prev) = prev_lps {
                    let dx = pick.lps[0] - prev[0];
                    let dy = pick.lps[1] - prev[1];
                    let dz = pick.lps[2] - prev[2];
                    if (dx * dx + dy * dy + dz * dz).sqrt() >= 0.2 {
                        self.drag.last_lps = Some(pick.lps);
                        self.dispatch(EditCommand::DeformMesh {
                            roi_id,
                            center_lps: [prev[0] as f32, prev[1] as f32, prev[2] as f32],
                            radius_mm: self.brush_radius_mm as f32,
                            delta_lps: [dx as f32, dy as f32, dz as f32],
                        });
                    }
                } else {
                    self.drag.last_lps = Some(pick.lps);
                }
            }
            ToolMode::Crosshair | ToolMode::Spline => {}
        }
    }

    fn draw_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("rust-med-contour [Native egui + wgpu POC]");
                ui.separator();

                let mut chosen = self.phantom;
                for (kind, label) in [
                    (PhantomKind::Pelvis, "Pelvis"),
                    (PhantomKind::Thorax, "Thorax"),
                    (PhantomKind::Calibration, "Calibration"),
                ] {
                    ui.selectable_value(&mut chosen, kind, label);
                }
                if chosen != self.phantom {
                    self.phantom = chosen;
                    self.dispatch(EditCommand::LoadPhantom { kind: chosen });
                }

                ui.separator();
                if ui
                    .add_enabled(
                        self.summary.undo_depth > 0,
                        egui::Button::new(format!("Undo ({})", self.summary.undo_depth)),
                    )
                    .clicked()
                {
                    self.dispatch(EditCommand::Undo);
                }
                if ui
                    .add_enabled(
                        self.summary.redo_depth > 0,
                        egui::Button::new(format!("Redo ({})", self.summary.redo_depth)),
                    )
                    .clicked()
                {
                    self.dispatch(EditCommand::Redo);
                }

                ui.separator();
                for (label, c, w) in [
                    ("Soft", 40.0_f32, 400.0_f32),
                    ("Bone", 400.0, 1800.0),
                    ("Lung", -600.0, 1500.0),
                ] {
                    if ui.button(label).clicked() {
                        self.dispatch(EditCommand::SetWindowLevel {
                            center: c,
                            width: w,
                        });
                    }
                }

                ui.separator();
                let mut vs = self.session.view_state.clone();
                let changed_flags = ui.checkbox(&mut vs.show_contours, "Contours").changed()
                    | ui.checkbox(&mut vs.show_voxel_fill, "Voxel Fill").changed()
                    | ui.checkbox(&mut vs.show_crosshair, "Crosshair").changed();
                if changed_flags {
                    self.dispatch(EditCommand::SetDisplayFlags {
                        show_voxel_fill: vs.show_voxel_fill,
                        show_contours: vs.show_contours,
                        show_crosshair: vs.show_crosshair,
                    });
                }
                let mut sdf_debug = self.session.view_state.show_sdf_debug;
                if ui.checkbox(&mut sdf_debug, "SDF Debug (3D)").changed() {
                    self.dispatch(EditCommand::SetSdfDebug { enabled: sdf_debug });
                }

                ui.separator();
                let stats = self.renderer.cache_stats();
                ui.monospace(format!(
                    "{} | edit {:.2}ms | gpu {:.2}ms | hits H:{} C:{} M:{}",
                    self.renderer.ctx.adapter_name,
                    self.last_edit_ms,
                    self.last_render_ms,
                    stats.mpr_hu_hits,
                    stats.mpr_contour_hits,
                    stats.mesh_gpu_hits
                ));
            });
            if let Some(ref msg) = self.status_msg {
                ui.colored_label(egui::Color32::LIGHT_RED, msg);
            }
        });
    }

    fn draw_roi_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("roi_panel")
            .resizable(true)
            .default_width(250.0)
            .show(ctx, |ui| {
                ui.heading("Structures (ROIs)");
                ui.horizontal(|ui| {
                    let create_palette = |idx: usize| -> [u8; 4] {
                        let palette = [
                            [56, 189, 248, 255],
                            [244, 114, 182, 255],
                            [74, 222, 128, 255],
                            [251, 146, 60, 255],
                        ];
                        palette[(idx - 1) % palette.len()]
                    };
                    if ui.button("+ Mesh ROI").clicked() {
                        let next_idx = self.summary.rois.len() + 1;
                        self.dispatch(EditCommand::CreateRoi {
                            name: format!("Mesh_ROI_{next_idx}"),
                            color: create_palette(next_idx),
                            rt_type: RtRoiType::Gtv,
                            backend: RepresentationKind::Mesh,
                        });
                    }
                    if ui.button("+ Contour ROI").clicked() {
                        let next_idx = self.summary.rois.len() + 1;
                        self.dispatch(EditCommand::CreateRoi {
                            name: format!("Contour_ROI_{next_idx}"),
                            color: create_palette(next_idx),
                            rt_type: RtRoiType::Ctv,
                            backend: RepresentationKind::Contour,
                        });
                    }
                });
                ui.separator();

                let rois = self.summary.rois.clone();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for roi in &rois {
                        let is_selected = self.selected_roi_id == Some(roi.id);
                        ui.horizontal(|ui| {
                            let mut vis = roi.visible;
                            if ui.checkbox(&mut vis, "").changed() {
                                self.dispatch(EditCommand::SetRoiVisibility {
                                    roi_id: roi.id,
                                    visible: vis,
                                });
                            }
                            let swatch =
                                egui::Color32::from_rgb(roi.color[0], roi.color[1], roi.color[2]);
                            ui.colored_label(swatch, "■");
                            let tag = match roi.authoritative {
                                RepresentationKind::Contour => "CON",
                                RepresentationKind::Voxel => "VOX",
                                RepresentationKind::Mesh => "MSH",
                            };
                            let text = format!("{} [{tag}]", roi.name);
                            if ui.selectable_label(is_selected, text).clicked() {
                                self.selected_roi_id = Some(roi.id);
                            }
                        });
                        ui.indent(roi.id.0, |ui| {
                            if roi.sdf_active_bricks > 0 {
                                ui.small(format!(
                                    "vol {:.2} cc | slc {} | tri {} | octree brk {}",
                                    roi.metrics.volume_cc,
                                    roi.metrics.slice_count,
                                    roi.metrics.triangle_count,
                                    roi.sdf_active_bricks
                                ));
                            } else {
                                ui.small(format!(
                                    "vol {:.2} cc | slc {} | tri {} | adaptive",
                                    roi.metrics.volume_cc,
                                    roi.metrics.slice_count,
                                    roi.metrics.triangle_count
                                ));
                            }
                        });
                    }
                });

                if let Some(sel_id) = self.selected_roi_id
                    && let Some(sel) = rois.iter().find(|r| r.id == sel_id)
                {
                    ui.separator();
                    ui.label(format!("Convert {} ->", sel.name));
                    ui.horizontal(|ui| {
                        for (kind, label) in [
                            (RepresentationKind::Contour, "Contour"),
                            (RepresentationKind::Mesh, "Mesh"),
                            (RepresentationKind::Voxel, "Voxel"),
                        ] {
                            let active = sel.authoritative == kind;
                            if ui.selectable_label(active, label).clicked() && !active {
                                self.dispatch(EditCommand::ConvertRoiBackend {
                                    roi_id: sel_id,
                                    target: kind,
                                });
                            }
                        }
                    });
                }
            });
    }

    fn draw_tool_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("tool_panel")
            .resizable(true)
            .default_width(250.0)
            .show(ctx, |ui| {
                ui.heading("Tools");
                let prev_tool = self.tool;
                for (mode, label) in [
                    (ToolMode::Crosshair, "Crosshair (Navigate)"),
                    (ToolMode::Brush, "Brush (Contour)"),
                    (ToolMode::Eraser, "Eraser (Contour)"),
                    (ToolMode::Spline, "Smooth Spline"),
                    (ToolMode::Deform, "Nudge 3D (SDF)"),
                ] {
                    ui.selectable_value(&mut self.tool, mode, label);
                }
                if self.tool != prev_tool && self.tool != ToolMode::Spline {
                    self.clear_spline_draft();
                }

                if self.tool == ToolMode::Spline {
                    ui.add_space(4.0);
                    ui.small(format!(
                        "Left-click points · Right-click finish ({} pts) · Esc cancel",
                        self.draft_spline_lps.len()
                    ));
                    ui.horizontal(|ui| {
                        if self.draft_spline_lps.len() >= 2 && ui.button("Finish Spline").clicked()
                        {
                            self.commit_spline_draft();
                        }
                        if !self.draft_spline_lps.is_empty() && ui.button("Clear").clicked() {
                            self.clear_spline_draft();
                        }
                    });
                }

                ui.add_space(6.0);
                ui.add(
                    egui::Slider::new(&mut self.brush_radius_mm, 3.0..=35.0)
                        .text("Radius (mm)")
                        .fixed_decimals(1),
                );

                if let Some(sel_id) = self.selected_roi_id
                    && self.summary.rois.iter().any(|r| r.id == sel_id)
                {
                    ui.separator();
                    ui.heading("Adaptive Octree SDF & Surface");
                    ui.horizontal(|ui| {
                        if ui.button("Smooth (3x)").clicked() {
                            self.dispatch(EditCommand::SmoothMesh {
                                roi_id: sel_id,
                                iterations: 3,
                                lambda: 0.45,
                            });
                        }
                        if ui.button("Curv Smooth").clicked() {
                            self.dispatch(EditCommand::CurvatureSmoothRoi {
                                roi_id: sel_id,
                                iterations: 3,
                            });
                        }
                        if ui.button("-3 mm").clicked() {
                            self.dispatch(EditCommand::MarginRoi {
                                roi_id: sel_id,
                                margin_mm: -3.0,
                            });
                        }
                        if ui.button("+5 mm").clicked() {
                            self.dispatch(EditCommand::MarginRoi {
                                roi_id: sel_id,
                                margin_mm: 5.0,
                            });
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Slider::new(&mut self.margin_mm, -10.0..=15.0)
                                .text("mm")
                                .fixed_decimals(1),
                        );
                        if ui.button("Apply Margin").clicked() {
                            self.dispatch(EditCommand::MarginRoi {
                                roi_id: sel_id,
                                margin_mm: self.margin_mm,
                            });
                        }
                    });

                    let other_candidates: Vec<_> = self
                        .summary
                        .rois
                        .iter()
                        .filter(|r| r.id != sel_id)
                        .cloned()
                        .collect();
                    if !other_candidates.is_empty() {
                        if self
                            .boolean_other_id
                            .is_none_or(|oid| !other_candidates.iter().any(|r| r.id == oid))
                        {
                            self.boolean_other_id = Some(other_candidates[0].id);
                        }
                        let cur_label = self
                            .boolean_other_id
                            .and_then(|oid| other_candidates.iter().find(|r| r.id == oid))
                            .map_or("Select ROI", |r| r.name.as_str());
                        egui::ComboBox::from_label("Boolean ROI")
                            .selected_text(cur_label)
                            .show_ui(ui, |ui| {
                                for cand in &other_candidates {
                                    ui.selectable_value(
                                        &mut self.boolean_other_id,
                                        Some(cand.id),
                                        &cand.name,
                                    );
                                }
                            });
                        if let Some(other_id) = self.boolean_other_id {
                            ui.horizontal(|ui| {
                                for (op, label) in [
                                    (BooleanOp::Union, "Union"),
                                    (BooleanOp::Subtract, "Subtract"),
                                    (BooleanOp::Intersect, "Intersect"),
                                ] {
                                    if ui.button(label).clicked() {
                                        self.dispatch(EditCommand::BooleanRoi {
                                            target_roi: sel_id,
                                            other_roi: other_id,
                                            op,
                                        });
                                    }
                                }
                            });
                        }
                    }
                }

                ui.separator();
                ui.heading("Slice Plane (Oblique)");
                let mut vs = self.session.view_state.clone();
                let mut changed = ui
                    .checkbox(&mut vs.oblique_enabled, "Enable Oblique")
                    .changed();
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Axial 0°").clicked() {
                        vs.oblique_enabled = false;
                        vs.oblique_tilt_x_deg = 0.0;
                        vs.oblique_tilt_y_deg = 0.0;
                        vs.oblique_spin_z_deg = 0.0;
                        vs.oblique_offset_mm = 0.0;
                        changed = true;
                    }
                    if ui.button("Tilt X 30°").clicked() {
                        vs.oblique_enabled = true;
                        vs.oblique_tilt_x_deg = 30.0;
                        vs.oblique_tilt_y_deg = 0.0;
                        vs.oblique_spin_z_deg = 0.0;
                        changed = true;
                    }
                    if ui.button("Tilt Y 30°").clicked() {
                        vs.oblique_enabled = true;
                        vs.oblique_tilt_x_deg = 0.0;
                        vs.oblique_tilt_y_deg = 30.0;
                        vs.oblique_spin_z_deg = 0.0;
                        changed = true;
                    }
                    if ui.button("Compound").clicked() {
                        vs.oblique_enabled = true;
                        vs.oblique_tilt_x_deg = -35.0;
                        vs.oblique_tilt_y_deg = 30.0;
                        vs.oblique_spin_z_deg = 0.0;
                        changed = true;
                    }
                });

                changed |= ui
                    .add(
                        egui::Slider::new(&mut vs.oblique_tilt_x_deg, -90.0..=90.0)
                            .text("Tilt X°")
                            .fixed_decimals(0),
                    )
                    .changed();
                changed |= ui
                    .add(
                        egui::Slider::new(&mut vs.oblique_tilt_y_deg, -90.0..=90.0)
                            .text("Tilt Y°")
                            .fixed_decimals(0),
                    )
                    .changed();
                changed |= ui
                    .add(
                        egui::Slider::new(&mut vs.oblique_spin_z_deg, -180.0..=180.0)
                            .text("Spin Z°")
                            .fixed_decimals(0),
                    )
                    .changed();
                changed |= ui
                    .add(
                        egui::Slider::new(&mut vs.oblique_offset_mm, -150.0..=150.0)
                            .text("Offset mm")
                            .fixed_decimals(1),
                    )
                    .changed();

                if changed {
                    self.dispatch(EditCommand::SetObliquePlane {
                        enabled: vs.oblique_enabled,
                        tilt_x_deg: vs.oblique_tilt_x_deg,
                        tilt_y_deg: vs.oblique_tilt_y_deg,
                        spin_z_deg: vs.oblique_spin_z_deg,
                        offset_mm: vs.oblique_offset_mm,
                    });
                }

                if self.session.view_state.show_sdf_debug {
                    ui.separator();
                    ui.heading("SDF Debug Legend");
                    for (r, g, b, label) in [
                        (56, 189, 248, "L0 Coarse 1.6mm (12.8mm)"),
                        (166, 140, 250, "L1 Medium 0.8mm (6.4mm)"),
                        (250, 191, 36, "L2 Fine 0.4mm (3.2mm)"),
                        (255, 107, 46, "Dirty Recent Edit"),
                        (38, 115, 217, "Solid Inside Brick"),
                        (115, 140, 173, "MacroTile (25.6mm)"),
                        (255, 209, 46, "QEF Sharp Normal"),
                        (51, 224, 166, "Smooth Hermite Normal"),
                    ] {
                        ui.horizontal(|ui| {
                            ui.colored_label(egui::Color32::from_rgb(r, g, b), "■");
                            ui.small(label);
                        });
                    }
                    if let Some(sel_id) = self.selected_roi_id {
                        let geom = self.session.volume.geometry.clone();
                        let cur_gen = self
                            .session
                            .rois
                            .get(sel_id)
                            .map(|r| r.generation)
                            .unwrap_or(0);
                        let cache_hit = self
                            .sdf_debug_cache
                            .is_some_and(|(id, g, _)| id == sel_id && g == cur_gen);
                        if !cache_hit
                            && let Ok(roi) = self.session.rois.get_mut_or_err(sel_id)
                            && let Ok(snap) = roi.ensure_sdf_debug_snapshot(&geom)
                        {
                            let mut counts = SdfDebugCounts {
                                l0: snap.l0_bricks,
                                l1: snap.l1_bricks,
                                l2: snap.l2_bricks,
                                finest_mm: snap.spacing_mm as f32,
                                total_normals: snap.normals.len(),
                                sharp_normals: snap
                                    .normals
                                    .iter()
                                    .filter(|n| n.is_qef_sharp)
                                    .count(),
                                ..Default::default()
                            };
                            for b in &snap.boxes {
                                match b.kind {
                                    SdfDebugBoxKind::MacroTile => counts.macro_tiles += 1,
                                    SdfDebugBoxKind::SolidInside => counts.solid_inside += 1,
                                    SdfDebugBoxKind::DirtyRecent => counts.dirty += 1,
                                    SdfDebugBoxKind::NarrowBandL0
                                    | SdfDebugBoxKind::NarrowBandL1
                                    | SdfDebugBoxKind::NarrowBandL2 => {}
                                }
                            }
                            self.sdf_debug_cache = Some((sel_id, roi.generation, counts));
                        }
                        if let Some((id, _, c)) = self.sdf_debug_cache
                            && id == sel_id
                        {
                            ui.monospace(format!(
                                "fin:{:.1}mm L0:{} L1:{} L2:{} d:{}\nin:{} mac:{} qef:{}/{}",
                                c.finest_mm,
                                c.l0,
                                c.l1,
                                c.l2,
                                c.dirty,
                                c.solid_inside,
                                c.macro_tiles,
                                c.sharp_normals,
                                c.total_normals
                            ));
                        }
                    }
                }

                ui.separator();
                let ch = self.session.view_state.crosshair_ijk;
                ui.monospace(format!("Crosshair IJK: [{}, {}, {}]", ch[0], ch[1], ch[2]));
                ui.small("LMB: Tool / 3D Orbit | RMB drag: W/L | Wheel: Slice / Zoom");
            });
    }

    fn draw_viewport(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let avail = ui.available_size();
                let ppp = ctx.pixels_per_point();
                let target_w = (avail.x * ppp).round().max(2.0) as u32;
                let target_h = (avail.y * ppp).round().max(2.0) as u32;
                self.ensure_rendered(target_w, target_h);

                let (rect, response) = ui.allocate_exact_size(avail, egui::Sense::click_and_drag());

                let pointer_pos = response
                    .hover_pos()
                    .or_else(|| response.interact_pointer_pos());
                let to_norm = |pos: egui::Pos2| -> (f64, f64) {
                    let nx = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
                    let ny = ((pos.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0) as f64;
                    (nx, ny)
                };

                if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !self.draft_spline_lps.is_empty()
                {
                    self.clear_spline_draft();
                }

                if response.secondary_clicked()
                    && self.tool == ToolMode::Spline
                    && !self.draft_spline_lps.is_empty()
                {
                    self.commit_spline_draft();
                } else if let Some(pos) = response.interact_pointer_pos() {
                    let (nx, ny) = to_norm(pos);
                    if self.tool == ToolMode::Spline && response.clicked_by(egui::PointerButton::Primary)
                    {
                        if !(nx >= 0.5 && ny >= 0.5) {
                            self.add_spline_point_at(nx, ny, pos);
                        }
                    } else if response.drag_started_by(egui::PointerButton::Secondary) {
                        if self.tool != ToolMode::Spline || self.draft_spline_lps.is_empty() {
                            self.drag.mode = Some(DragKind::WindowLevel);
                        }
                    } else if response.drag_started_by(egui::PointerButton::Primary) {
                        if nx >= 0.5 && ny >= 0.5 {
                            self.drag.mode = Some(DragKind::Orbit3d);
                        } else if self.tool != ToolMode::Spline {
                            self.drag.mode = Some(DragKind::MprTool);
                            self.drag.last_lps = None;
                            self.drag.last_plane = None;
                            self.drag.last_slice = None;
                            self.drag.last_oblique_origin = None;
                            self.apply_mpr_tool_at(nx, ny, true);
                        }
                    } else if response.clicked_by(egui::PointerButton::Primary)
                        && !(nx >= 0.5 && ny >= 0.5)
                        && self.tool != ToolMode::Spline
                    {
                        self.apply_mpr_tool_at(nx, ny, true);
                    }
                }

                if response.dragged_by(egui::PointerButton::Secondary)
                    && (self.tool != ToolMode::Spline || self.draft_spline_lps.is_empty())
                {
                    let delta = response.drag_delta();
                    if delta.length_sq() > 0.0 {
                        let wl = self.session.view_state.window_level;
                        self.dispatch(EditCommand::SetWindowLevel {
                            center: wl.center - delta.y * 2.0,
                            width: (wl.width + delta.x * 3.0).max(10.0),
                        });
                    }
                } else if response.dragged_by(egui::PointerButton::Primary)
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let (nx, ny) = to_norm(pos);
                    match self.drag.mode {
                        Some(DragKind::Orbit3d) => {
                            let delta = response.drag_delta();
                            if delta.length_sq() > 0.0 {
                                let vs = &self.session.view_state;
                                self.dispatch(EditCommand::SetCamera3D {
                                    yaw: vs.camera_yaw + delta.x * 0.01,
                                    pitch: vs.camera_pitch + delta.y * 0.01,
                                    distance: vs.camera_distance,
                                });
                            }
                        }
                        Some(DragKind::MprTool) => {
                            self.apply_mpr_tool_at(nx, ny, false);
                        }
                        _ => {}
                    }
                }

                if response.drag_stopped() {
                    self.drag = DragState::default();
                }

                if response.hovered()
                    && let Some(pos) = pointer_pos
                {
                    let (nx, ny) = to_norm(pos);
                    let pane: u8 = if nx >= 0.5 && ny >= 0.5 {
                        3
                    } else if nx < 0.5 && ny < 0.5 {
                        0
                    } else if nx >= 0.5 && ny < 0.5 {
                        1
                    } else {
                        2
                    };
                    if self.scroll_pane != Some(pane) {
                        self.scroll_accum = 0.0;
                        self.scroll_pane = Some(pane);
                    }
                    let (wheel_lines, wheel_points) = ui.input(|i| {
                        let mut lines = 0.0_f32;
                        let mut points = 0.0_f32;
                        for ev in &i.events {
                            if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                                match unit {
                                    egui::MouseWheelUnit::Line => lines += delta.y,
                                    egui::MouseWheelUnit::Page => lines += delta.y * 3.0,
                                    egui::MouseWheelUnit::Point => points += delta.y,
                                }
                            }
                        }
                        (lines, points)
                    });
                    if wheel_points != 0.0
                        && self.scroll_accum != 0.0
                        && wheel_points.signum() != self.scroll_accum.signum()
                    {
                        self.scroll_accum = 0.0;
                    }
                    self.scroll_accum += wheel_points;
                    let mut steps = -(wheel_lines.round() as isize);
                    while self.scroll_accum >= 24.0 {
                        self.scroll_accum -= 24.0;
                        steps -= 1;
                    }
                    while self.scroll_accum <= -24.0 {
                        self.scroll_accum += 24.0;
                        steps += 1;
                    }
                    steps = steps.clamp(-8, 8);
                    if steps != 0 {
                        let vs = &self.session.view_state;
                        let [ci, cj, ck] = vs.crosshair_ijk;
                        let [dx, dy, dz] = self.session.volume.geometry.dims;
                        if pane == 3 {
                            self.dispatch(EditCommand::SetCamera3D {
                                yaw: vs.camera_yaw,
                                pitch: vs.camera_pitch,
                                distance: vs.camera_distance + (steps as f32) * 18.0,
                            });
                        } else if pane == 0 && vs.oblique_enabled {
                            let sp = self.session.volume.geometry.spacing_mm;
                            let min_sp = sp[0].min(sp[1]).min(sp[2]);
                            self.dispatch(EditCommand::SetObliquePlane {
                                enabled: true,
                                tilt_x_deg: vs.oblique_tilt_x_deg,
                                tilt_y_deg: vs.oblique_tilt_y_deg,
                                spin_z_deg: vs.oblique_spin_z_deg,
                                offset_mm: (vs.oblique_offset_mm + (steps as f64) * min_sp)
                                    .clamp(-150.0, 150.0),
                            });
                        } else if pane == 0 {
                            let nk = (ck as isize + steps).clamp(0, (dz - 1) as isize) as usize;
                            self.dispatch(EditCommand::SetCrosshair { ijk: [ci, cj, nk] });
                        } else if pane == 1 {
                            let nj = (cj as isize + steps).clamp(0, (dy - 1) as isize) as usize;
                            self.dispatch(EditCommand::SetCrosshair { ijk: [ci, nj, ck] });
                        } else {
                            let ni = (ci as isize + steps).clamp(0, (dx - 1) as isize) as usize;
                            self.dispatch(EditCommand::SetCrosshair { ijk: [ni, cj, ck] });
                        }
                    }
                }

                if self.dirty {
                    self.ensure_rendered(target_w, target_h);
                }

                let painter = ui.painter_at(rect);
                painter.image(
                    self.quad.tex_id,
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );

                self.draw_viewport_overlay(&painter, rect, pointer_pos);
            });
    }

    fn draw_viewport_overlay(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        pointer_pos: Option<egui::Pos2>,
    ) {
        let ch = self.session.view_state.crosshair_ijk;
        let vs = &self.session.view_state;
        let tl_label = if vs.oblique_enabled {
            format!(
                "OBLIQUE TX={:.0}° TY={:.0}° OFF={:.0}mm",
                vs.oblique_tilt_x_deg, vs.oblique_tilt_y_deg, vs.oblique_offset_mm
            )
        } else {
            format!("AXIAL K={}", ch[2])
        };

        let badges = [
            (rect.left() + 10.0, rect.top() + 8.0, tl_label),
            (
                rect.center().x + 10.0,
                rect.top() + 8.0,
                format!("CORONAL J={}", ch[1]),
            ),
            (
                rect.left() + 10.0,
                rect.center().y + 8.0,
                format!("SAGITTAL I={}", ch[0]),
            ),
            (
                rect.center().x + 10.0,
                rect.center().y + 8.0,
                if vs.show_sdf_debug {
                    "3D SDF DEBUG (DUAL CONTOURING)".to_string()
                } else {
                    "3D DUAL CONTOURING".to_string()
                },
            ),
        ];
        let badge_bg = egui::Color32::from_rgba_unmultiplied(15, 23, 42, 210);
        let badge_fg = egui::Color32::from_rgb(226, 232, 240);
        let font = egui::FontId::monospace(11.0);
        for (x, y, text) in badges {
            let galley = painter.layout_no_wrap(text, font.clone(), badge_fg);
            let bg_rect =
                egui::Rect::from_min_size(egui::pos2(x, y), galley.size() + egui::vec2(10.0, 4.0));
            painter.rect_filled(bg_rect, 3.0, badge_bg);
            painter.galley(egui::pos2(x + 5.0, y + 2.0), galley, badge_fg);
        }

        if self.tool == ToolMode::Spline && !self.draft_spline_screen.is_empty() {
            let mut ctrl_uv: Vec<[f64; 2]> = self
                .draft_spline_screen
                .iter()
                .map(|p| [p.x as f64, p.y as f64])
                .collect();
            if let Some(pos) = pointer_pos
                && rect.contains(pos)
            {
                let (nx, ny) = (
                    (pos.x - rect.left()) / rect.width().max(1.0),
                    (pos.y - rect.top()) / rect.height().max(1.0),
                );
                if !(nx >= 0.5 && ny >= 0.5) {
                    ctrl_uv.push([pos.x as f64, pos.y as f64]);
                }
            }
            let sampled = sample_open_catmull_rom_2d(&ctrl_uv);
            if sampled.len() >= 2 {
                let pts: Vec<egui::Pos2> = sampled
                    .into_iter()
                    .map(|[x, y]| egui::pos2(x as f32, y as f32))
                    .collect();
                painter.add(egui::Shape::line(
                    pts,
                    egui::Stroke::new(2.0, egui::Color32::from_rgb(56, 189, 248)),
                ));
            }
            for (idx, &p) in self.draft_spline_screen.iter().enumerate() {
                let col = if idx == 0 {
                    egui::Color32::from_rgb(251, 191, 36)
                } else {
                    egui::Color32::from_rgb(56, 189, 248)
                };
                painter.circle_filled(p, if idx == 0 { 4.0 } else { 3.0 }, col);
            }
        }

        if let Some(pos) = pointer_pos
            && rect.contains(pos)
        {
            let nx = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
            let ny = ((pos.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0) as f64;
            if !(nx >= 0.5 && ny >= 0.5)
                && self.tool != ToolMode::Crosshair
                && self.tool != ToolMode::Spline
            {
                let radius_px = self.compute_ring_radius_px(rect.size(), nx, ny);
                let stroke_col = match self.tool {
                    ToolMode::Eraser => egui::Color32::from_rgb(248, 113, 113),
                    ToolMode::Deform => egui::Color32::from_rgb(192, 132, 252),
                    ToolMode::Brush => egui::Color32::from_rgb(251, 191, 36),
                    ToolMode::Crosshair | ToolMode::Spline => egui::Color32::TRANSPARENT,
                };
                painter.circle_stroke(pos, radius_px, egui::Stroke::new(1.5, stroke_col));
            }
        }
    }

    fn compute_ring_radius_px(&self, size: egui::Vec2, nx: f64, ny: f64) -> f32 {
        let q_w = size.x * 0.5;
        let q_h = size.y * 0.5;
        let [dx, dy, dz] = self.session.volume.geometry.dims;
        let [sx, sy, sz] = self.session.volume.geometry.spacing_mm;
        let (phys_w, phys_h) = if nx < 0.5 && ny < 0.5 {
            if self.session.view_state.oblique_enabled {
                let span = (dx as f64 * sx)
                    .max(dy as f64 * sy)
                    .max(dz as f64 * sz)
                    .max(10.0)
                    * 1.15;
                (span, span)
            } else {
                (dx as f64 * sx, dy as f64 * sy)
            }
        } else if nx >= 0.5 && ny < 0.5 {
            (dx as f64 * sx, dz as f64 * sz)
        } else {
            (dy as f64 * sy, dz as f64 * sz)
        };
        let px_per_mm = ((q_w as f64) / phys_w.max(1.0)).min((q_h as f64) / phys_h.max(1.0));
        ((self.brush_radius_mm * px_per_mm) as f32).max(3.0)
    }
}

#[inline]
fn dist_lps(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

impl eframe::App for MedEguiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.draw_top_bar(ctx);
        self.draw_roi_panel(ctx);
        self.draw_tool_panel(ctx);
        self.draw_viewport(ctx);
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 920.0])
            .with_title("rust-med-contour | Native egui + wgpu POC"),
        ..Default::default()
    };
    eframe::run_native(
        "rust-med-contour | Native egui + wgpu POC",
        options,
        Box::new(|cc| Ok(Box::new(MedEguiApp::new(cc)?))),
    )
}
