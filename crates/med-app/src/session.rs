use serde::{Deserialize, Serialize};

use med_core::{ImageVolume, MedError, PlaneFrame, Result, WindowLevel};
use med_io::{
    PhantomKind, generate_phantom, read_dicom_ct_slices_bytes, read_nifti_bytes,
    read_rtstruct_bytes, write_nifti_gz_bytes, write_rtstruct_bytes,
};
use med_render::ViewState;
use med_roi::{
    CacheStatus, ContourBrushStroke, ObliqueBrushStroke, RepresentationKind, RoiId, RoiMetadata,
    RoiMetrics, RoiSet, RtRoiType, VoxelMask,
};

use crate::command::EditCommand;

const MAX_UNDO_DEPTH: usize = 32;

/// Summary of the loaded `ImageVolume` for UI / CLI / MCP inspection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeSummary {
    pub modality: String,
    pub series_description: String,
    pub dims: [usize; 3],
    pub spacing_mm: [f64; 3],
    pub origin_lps: [f64; 3],
    pub hu_range: (f32, f32),
}

/// Summary of one ROI including authoritative backend, cache freshness, and metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoiSummary {
    pub id: RoiId,
    pub name: String,
    pub color: [u8; 4],
    pub rt_type: RtRoiType,
    pub visible: bool,
    pub opacity: f32,
    pub authoritative: RepresentationKind,
    pub cache_status: CacheStatus,
    pub metrics: RoiMetrics,
    #[serde(default)]
    pub sdf_active_bricks: usize,
}

/// Complete serializable snapshot of the active workbench session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub volume: VolumeSummary,
    pub view_state: ViewState,
    pub rois: Vec<RoiSummary>,
    pub undo_depth: usize,
    pub redo_depth: usize,
    pub last_created_roi_id: Option<RoiId>,
}

/// Stateful medical contouring workbench session shared by native, web, CLI, and MCP.
#[derive(Debug, Clone)]
pub struct WorkspaceSession {
    pub volume: ImageVolume,
    pub hu_range: (f32, f32),
    pub rois: RoiSet,
    pub view_state: ViewState,
    pub undo_stack: Vec<RoiSet>,
    pub redo_stack: Vec<RoiSet>,
    pub command_log: Vec<EditCommand>,
    pub last_created_roi_id: Option<RoiId>,
}

impl WorkspaceSession {
    /// Creates a new session initialized with a synthetic phantom.
    pub fn from_phantom(kind: PhantomKind) -> Result<Self> {
        let (volume, rois) = generate_phantom(kind)?;
        let hu_range = volume.min_max_hu();
        let mut view_state = ViewState::for_volume(&volume);
        if kind == PhantomKind::Pelvis {
            view_state.crosshair_ijk = [64, 62, 30];
            view_state.camera_distance = 310.0;
        } else if kind == PhantomKind::Thorax {
            view_state.window_level = WindowLevel::new(-250.0, 1400.0);
            view_state.crosshair_ijk = [86, 62, 35];
            view_state.camera_distance = 380.0;
        } else {
            view_state.camera_distance = 260.0;
        }
        Ok(Self {
            volume,
            hu_range,
            rois,
            view_state,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            command_log: Vec::new(),
            last_created_roi_id: None,
        })
    }

    /// Creates a session from an explicit volume and optional ROI set.
    pub fn from_volume(volume: ImageVolume, rois: RoiSet) -> Self {
        let hu_range = volume.min_max_hu();
        let view_state = ViewState::for_volume(&volume);
        Self {
            volume,
            hu_range,
            rois,
            view_state,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            command_log: Vec::new(),
            last_created_roi_id: None,
        }
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_DEPTH {
            self.undo_stack.remove(0);
        }
        let mut snap = self.rois.clone();
        snap.strip_transient_caches();
        self.undo_stack.push(snap);
        self.redo_stack.clear();
    }

    /// Executes an `EditCommand`, updating undo/redo history and returning a `SessionSummary`.
    pub fn dispatch(&mut self, cmd: EditCommand) -> Result<SessionSummary> {
        let geom = self.volume.geometry.clone();
        match &cmd {
            EditCommand::LoadPhantom { kind } => {
                *self = Self::from_phantom(*kind)?;
                return self.summary();
            }
            EditCommand::CreateRoi {
                name,
                color,
                rt_type,
                backend,
            } => {
                self.push_undo();
                let id = self.rois.create_empty(
                    RoiMetadata::new(name.clone(), *color, *rt_type),
                    *backend,
                    &geom,
                )?;
                self.last_created_roi_id = Some(id);
            }
            EditCommand::DeleteRoi { roi_id } => {
                self.push_undo();
                self.rois.remove(*roi_id)?;
            }
            EditCommand::SetRoiVisibility { roi_id, visible } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.metadata.visible = *visible;
            }
            EditCommand::ConvertRoiBackend { roi_id, target } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.convert_authoritative(&geom, *target)?;
            }
            EditCommand::PaintBrush3D {
                roi_id,
                center_lps,
                radius_mm,
                erase,
            } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.mutate_voxel(&geom, |mask| {
                    mask.paint_sphere_lps(*center_lps, *radius_mm, !*erase);
                    Ok(())
                })?;
            }
            EditCommand::PaintBrush2D {
                roi_id,
                plane,
                slice_index,
                center_lps,
                radius_mm,
                erase,
            } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.mutate_voxel(&geom, |mask| {
                    mask.paint_circle_on_plane(
                        *plane,
                        *slice_index,
                        *center_lps,
                        *radius_mm,
                        !*erase,
                    );
                    Ok(())
                })?;
            }
            EditCommand::ContourBrush2D {
                roi_id,
                plane,
                slice_index,
                center_lps,
                prev_lps,
                radius_mm,
                erase,
            } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_orthogonal_brush(
                    &geom,
                    ContourBrushStroke {
                        plane: *plane,
                        slice_index: *slice_index,
                        center_lps: *center_lps,
                        prev_lps: *prev_lps,
                        radius_mm: *radius_mm,
                        erase: *erase,
                    },
                )?;
            }
            EditCommand::ThresholdRoi {
                roi_id,
                min_hu,
                max_hu,
                bounds_lps,
            } => {
                self.push_undo();
                let new_mask =
                    VoxelMask::from_threshold(&self.volume, *min_hu, *max_hu, *bounds_lps)?;
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.mutate_voxel(&geom, |mask| {
                    *mask = new_mask;
                    Ok(())
                })?;
            }
            EditCommand::MarginRoi { roi_id, margin_mm } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_margin_mm(&geom, *margin_mm)?;
            }
            EditCommand::BooleanRoi {
                target_roi,
                other_roi,
                op,
            } => {
                self.push_undo();
                self.rois.boolean_op(&geom, *target_roi, *other_roi, *op)?;
            }
            EditCommand::AddContourPolygon {
                roi_id,
                slice_index,
                points_lps,
            } => {
                if points_lps.len() < 3 {
                    return Err(MedError::InvalidRoi(
                        "polygon requires at least 3 LPS points".into(),
                    ));
                }
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_orthogonal_polygon(&geom, *slice_index, points_lps.clone())?;
            }
            EditCommand::NudgeContour {
                roi_id,
                slice_index,
                center_lps,
                radius_mm,
                delta_lps,
            } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.mutate_contour(&geom, |contours| {
                    contours.nudge(&geom, *slice_index, *center_lps, *radius_mm, *delta_lps);
                    Ok(())
                })?;
            }
            EditCommand::InterpolateContours { roi_id } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.mutate_contour(&geom, |contours| {
                    contours.interpolate_slices(&geom);
                    Ok(())
                })?;
            }
            EditCommand::SmoothMesh {
                roi_id,
                iterations,
                lambda,
            } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.mutate_mesh(&geom, |mesh| {
                    let mu = -(*lambda + 0.03);
                    mesh.taubin_smooth(*iterations, *lambda, mu);
                    Ok(())
                })?;
            }
            EditCommand::SculptMesh {
                roi_id,
                center_lps,
                radius_mm,
                displacement_mm,
            } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_sculpt_3d(&geom, *center_lps, *radius_mm, *displacement_mm >= 0.0)?;
            }
            EditCommand::DeformMesh {
                roi_id,
                center_lps,
                radius_mm,
                delta_lps,
            } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_nudge_3d(&geom, *center_lps, *radius_mm, *delta_lps)?;
            }
            EditCommand::SetWindowLevel { center, width } => {
                self.view_state.window_level = WindowLevel::new(*center, *width);
            }
            EditCommand::SetCrosshair { ijk } => {
                self.view_state.crosshair_ijk = [
                    ijk[0].min(geom.dims[0] - 1),
                    ijk[1].min(geom.dims[1] - 1),
                    ijk[2].min(geom.dims[2] - 1),
                ];
            }
            EditCommand::SetCamera3D {
                yaw,
                pitch,
                distance,
            } => {
                self.view_state.camera_yaw = *yaw;
                self.view_state.camera_pitch = pitch.clamp(-1.45, 1.45);
                self.view_state.camera_distance = distance.clamp(60.0, 1200.0);
            }
            EditCommand::SetDisplayFlags {
                show_voxel_fill,
                show_contours,
                show_crosshair,
            } => {
                self.view_state.show_voxel_fill = *show_voxel_fill;
                self.view_state.show_contours = *show_contours;
                self.view_state.show_crosshair = *show_crosshair;
            }
            EditCommand::SetSdfDebug { enabled } => {
                self.view_state.show_sdf_debug = *enabled;
            }
            EditCommand::CurvatureSmoothRoi { roi_id, iterations } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_curvature_smooth(&geom, (*iterations).clamp(1, 20))?;
            }
            EditCommand::SetObliquePlane {
                enabled,
                tilt_x_deg,
                tilt_y_deg,
                spin_z_deg,
                offset_mm,
            } => {
                self.view_state.oblique_enabled = *enabled;
                self.view_state.oblique_tilt_x_deg = tilt_x_deg.clamp(-90.0, 90.0);
                self.view_state.oblique_tilt_y_deg = tilt_y_deg.clamp(-90.0, 90.0);
                self.view_state.oblique_spin_z_deg = spin_z_deg.clamp(-180.0, 180.0);
                self.view_state.oblique_offset_mm = offset_mm.clamp(-250.0, 250.0);
            }
            EditCommand::ObliqueContourBrush {
                roi_id,
                frame,
                center_lps,
                prev_lps,
                radius_mm,
                erase,
            } => {
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_oblique_brush(
                    &geom,
                    ObliqueBrushStroke {
                        frame: *frame,
                        center_lps: *center_lps,
                        prev_lps: *prev_lps,
                        radius_mm: *radius_mm,
                        erase: *erase,
                    },
                )?;
            }
            EditCommand::ObliqueAddPolygon {
                roi_id,
                frame,
                points_lps,
            } => {
                if points_lps.len() < 3 {
                    return Err(MedError::InvalidRoi(
                        "polygon requires at least 3 LPS points".into(),
                    ));
                }
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_oblique_polygon(&geom, frame, points_lps.clone())?;
            }
            EditCommand::ApplySpline {
                roi_id,
                frame,
                plane,
                slice_index,
                control_points_lps,
            } => {
                if control_points_lps.len() < 2 {
                    return Err(MedError::InvalidRoi(
                        "spline requires at least 2 control points".into(),
                    ));
                }
                let active_frame =
                    frame.unwrap_or_else(|| PlaneFrame::from_orthogonal(&geom, *plane, *slice_index));
                self.push_undo();
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_spline_edit(&geom, &active_frame, control_points_lps)?;
            }
            EditCommand::Undo => {
                let prev = self
                    .undo_stack
                    .pop()
                    .ok_or_else(|| MedError::Command("nothing to undo".into()))?;
                let mut snap = self.rois.clone();
                snap.strip_transient_caches();
                self.redo_stack.push(snap);
                self.rois = prev;
            }
            EditCommand::Redo => {
                let next = self
                    .redo_stack
                    .pop()
                    .ok_or_else(|| MedError::Command("nothing to redo".into()))?;
                let mut snap = self.rois.clone();
                snap.strip_transient_caches();
                self.undo_stack.push(snap);
                self.rois = next;
            }
        }
        self.command_log.push(cmd);
        self.summary()
    }

    /// Computes full session summary (ensuring ROI metrics caches as needed).
    pub fn summary(&mut self) -> Result<SessionSummary> {
        let geom = &self.volume.geometry;
        let mut roi_summaries = Vec::with_capacity(self.rois.rois.len());
        for roi in &mut self.rois.rois {
            let metrics = roi.metrics(geom)?;
            let perf = roi.perf_stats();
            roi_summaries.push(RoiSummary {
                id: roi.id,
                name: roi.metadata.name.clone(),
                color: roi.metadata.color,
                rt_type: roi.metadata.rt_type,
                visible: roi.metadata.visible,
                opacity: roi.metadata.opacity,
                authoritative: roi.authoritative,
                cache_status: roi.cache_status(),
                metrics,
                sdf_active_bricks: perf.sdf_active_bricks,
            });
        }
        Ok(SessionSummary {
            volume: VolumeSummary {
                modality: self.volume.modality.clone(),
                series_description: self.volume.series_description.clone(),
                dims: self.volume.geometry.dims,
                spacing_mm: self.volume.geometry.spacing_mm,
                origin_lps: self.volume.geometry.origin_lps,
                hu_range: self.hu_range,
            },
            view_state: self.view_state.clone(),
            rois: roi_summaries,
            undo_depth: self.undo_stack.len(),
            redo_depth: self.redo_stack.len(),
            last_created_roi_id: self.last_created_roi_id,
        })
    }

    pub fn load_nifti_bytes(&mut self, bytes: &[u8]) -> Result<SessionSummary> {
        let volume = read_nifti_bytes(bytes)?;
        *self = Self::from_volume(volume, RoiSet::new());
        self.summary()
    }

    pub fn export_nifti_gz_bytes(&self) -> Result<Vec<u8>> {
        write_nifti_gz_bytes(&self.volume)
    }

    pub fn load_rtstruct_bytes(&mut self, bytes: &[u8]) -> Result<SessionSummary> {
        let rois = read_rtstruct_bytes(bytes, &self.volume.geometry)?;
        self.push_undo();
        self.rois = rois;
        self.summary()
    }

    pub fn export_rtstruct_bytes(&mut self) -> Result<Vec<u8>> {
        write_rtstruct_bytes(&self.volume, &mut self.rois)
    }

    pub fn load_dicom_ct_slices_bytes(&mut self, slices: &[&[u8]]) -> Result<SessionSummary> {
        let volume = read_dicom_ct_slices_bytes(slices)?;
        *self = Self::from_volume(volume, RoiSet::new());
        self.summary()
    }
}
