use serde::{Deserialize, Serialize};

use med_core::{ImageVolume, PlaneFrame, Result};
use med_io::{
    PhantomKind, generate_phantom, read_dicom_ct_slices_bytes, read_nifti_bytes,
    read_rtstruct_bytes, write_nifti_gz_bytes, write_rtstruct_bytes,
};
use med_render::ViewState;
use med_roi::{RoiId, RoiKind, RoiMetadata, RoiMetrics, RoiPerfStats, RoiSet, RtRoiType};

use crate::command::EditCommand;

const MAX_UNDO_HISTORY: usize = 32;

/// Summary of the currently loaded CT/MR volume.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeSummary {
    pub modality: String,
    pub series_description: String,
    pub dims: [usize; 3],
    pub spacing_mm: [f64; 3],
    pub origin_lps: [f64; 3],
    pub hu_range: (f32, f32),
}

/// Summary of one ROI including canonical representation kind, lazy mesh freshness, and metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoiSummary {
    pub id: RoiId,
    pub name: String,
    pub color: [u8; 4],
    pub rt_type: RtRoiType,
    pub visible: bool,
    pub opacity: f32,
    pub kind: RoiKind,
    pub generation: u64,
    pub mesh_fresh: bool,
    pub metrics: RoiMetrics,
    pub perf_stats: RoiPerfStats,
}

/// Complete serializable summary returned after loading, exporting, or dispatching commands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub volume: VolumeSummary,
    pub view_state: ViewState,
    pub rois: Vec<RoiSummary>,
    pub undo_depth: usize,
    pub redo_depth: usize,
    pub last_created_roi_id: Option<RoiId>,
}

/// Authoritative in-memory workspace state with SDF-primary ROIs and deterministic command dispatch.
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
    /// Initializes a workspace from a synthetic phantom volume and reference SDF/mesh-native ROIs.
    pub fn from_phantom(kind: PhantomKind) -> Result<Self> {
        let (volume, rois) = generate_phantom(kind)?;
        let mut session = Self::from_volume(volume, rois);
        session.last_created_roi_id = session.rois.rois.first().map(|r| r.id);
        Ok(session)
    }

    /// Initializes a workspace from an image volume and ROI set.
    pub fn from_volume(volume: ImageVolume, rois: RoiSet) -> Self {
        let hu_range = compute_hu_range(&volume.voxels);
        let view_state = ViewState::for_volume(&volume);
        let last_created_roi_id = rois.rois.first().map(|r| r.id);
        Self {
            volume,
            hu_range,
            rois,
            view_state,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            command_log: Vec::new(),
            last_created_roi_id,
        }
    }

    /// Dispatches one serializable edit or view command and returns the updated summary.
    pub fn dispatch(&mut self, cmd: EditCommand) -> Result<SessionSummary> {
        match &cmd {
            EditCommand::LoadPhantom { kind } => {
                *self = Self::from_phantom(*kind)?;
            }
            EditCommand::Undo => {
                if let Some(prev) = self.undo_stack.pop() {
                    let mut current = std::mem::replace(&mut self.rois, prev);
                    current.strip_transient_caches();
                    self.redo_stack.push(current);
                }
            }
            EditCommand::Redo => {
                if let Some(next) = self.redo_stack.pop() {
                    let mut current = std::mem::replace(&mut self.rois, next);
                    current.strip_transient_caches();
                    self.undo_stack.push(current);
                }
            }
            EditCommand::FinishStroke { roi_id } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                let _ = roi.finish_stroke();
            }
            EditCommand::SetWindowLevel { center, width } => {
                if center.is_finite() {
                    self.view_state.window_level.center = *center;
                }
                if width.is_finite() {
                    self.view_state.window_level.width = width.max(1.0);
                }
            }
            EditCommand::SetCrosshair { ijk } => {
                let dims = self.volume.geometry.dims;
                self.view_state.crosshair_ijk = [
                    ijk[0].min(dims[0].saturating_sub(1)),
                    ijk[1].min(dims[1].saturating_sub(1)),
                    ijk[2].min(dims[2].saturating_sub(1)),
                ];
            }
            EditCommand::SetCamera3D {
                yaw,
                pitch,
                distance,
            } => {
                if yaw.is_finite() {
                    self.view_state.camera_yaw = *yaw;
                }
                if pitch.is_finite() {
                    self.view_state.camera_pitch = pitch.clamp(-1.45, 1.45);
                }
                if distance.is_finite() {
                    self.view_state.camera_distance = distance.clamp(40.0, 1500.0);
                }
            }
            EditCommand::SetDisplayFlags {
                show_fill,
                show_contours,
                show_crosshair,
            } => {
                self.view_state.show_fill = *show_fill;
                self.view_state.show_contours = *show_contours;
                self.view_state.show_crosshair = *show_crosshair;
            }
            EditCommand::SetMarginPreview { margin_mm } => {
                self.view_state.margin_preview_mm = if margin_mm.is_finite() {
                    margin_mm.clamp(-4.0, 4.0)
                } else {
                    0.0
                };
            }
            EditCommand::SetSdfDebug { enabled } => {
                self.view_state.show_sdf_debug = *enabled;
            }
            EditCommand::SetObliquePlane {
                enabled,
                tilt_x_deg,
                tilt_y_deg,
                spin_z_deg,
                offset_mm,
            } => {
                self.view_state.oblique_enabled = *enabled;
                if tilt_x_deg.is_finite() {
                    self.view_state.oblique_tilt_x_deg = tilt_x_deg.clamp(-85.0, 85.0);
                }
                if tilt_y_deg.is_finite() {
                    self.view_state.oblique_tilt_y_deg = tilt_y_deg.clamp(-85.0, 85.0);
                }
                if spin_z_deg.is_finite() {
                    self.view_state.oblique_spin_z_deg = spin_z_deg.clamp(-180.0, 180.0);
                }
                if offset_mm.is_finite() {
                    self.view_state.oblique_offset_mm = offset_mm.clamp(-250.0, 250.0);
                }
            }
            _ => {
                let mut snapshot = self.rois.clone();
                snapshot.strip_transient_caches();
                self.apply_undoable_command(&cmd)?;
                if self.undo_stack.len() >= MAX_UNDO_HISTORY {
                    self.undo_stack.remove(0);
                }
                self.undo_stack.push(snapshot);
                self.redo_stack.clear();
            }
        }

        self.command_log.push(cmd);
        self.summary()
    }

    fn apply_undoable_command(&mut self, cmd: &EditCommand) -> Result<()> {
        match cmd {
            EditCommand::CreateRoi {
                name,
                color,
                rt_type,
                kind,
            } => {
                let meta = RoiMetadata::new(name.clone(), *color, *rt_type);
                let id = self.rois.create_empty(meta, *kind);
                self.last_created_roi_id = Some(id);
            }
            EditCommand::DeleteRoi { roi_id } => {
                self.rois.remove(*roi_id)?;
                if self.last_created_roi_id == Some(*roi_id) {
                    self.last_created_roi_id = self.rois.rois.last().map(|r| r.id);
                }
            }
            EditCommand::SetRoiVisibility { roi_id, visible } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.metadata.visible = *visible;
            }
            EditCommand::Brush2D {
                roi_id,
                plane,
                slice_index,
                center_lps,
                prev_lps,
                radius_mm,
                erase,
                slice_lock,
            } => {
                let frame =
                    PlaneFrame::from_orthogonal(&self.volume.geometry, *plane, *slice_index);
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_brush_on_frame(
                    &frame,
                    prev_lps.unwrap_or(*center_lps),
                    *center_lps,
                    *radius_mm,
                    *erase,
                    *slice_lock,
                )?;
            }
            EditCommand::ObliqueBrush {
                roi_id,
                frame,
                center_lps,
                prev_lps,
                radius_mm,
                erase,
                slice_lock,
            } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_brush_on_frame(
                    frame,
                    prev_lps.unwrap_or(*center_lps),
                    *center_lps,
                    *radius_mm,
                    *erase,
                    *slice_lock,
                )?;
            }
            EditCommand::AddPolygon {
                roi_id,
                frame,
                points_lps,
                erase,
            } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_polygon_on_frame(frame, points_lps, *erase)?;
            }
            EditCommand::ApplySpline {
                roi_id,
                frame,
                plane,
                slice_index,
                control_points_lps,
            } => {
                let resolved = frame.unwrap_or_else(|| {
                    PlaneFrame::from_orthogonal(&self.volume.geometry, *plane, *slice_index)
                });
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_spline_on_frame(&resolved, control_points_lps)?;
            }
            EditCommand::Nudge3D {
                roi_id,
                center_lps,
                prev_lps,
                radius_mm,
                erase_override,
            } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_nudge_3d(*prev_lps, *center_lps, *radius_mm, *erase_override)?;
            }
            EditCommand::Deform3D {
                roi_id,
                center_lps,
                radius_mm,
                delta_lps,
            } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_deform_3d(*center_lps, *radius_mm, *delta_lps)?;
            }
            EditCommand::Sculpt3D {
                roi_id,
                center_lps,
                radius_mm,
                displacement_mm,
            } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_sculpt_3d(*center_lps, *radius_mm, *displacement_mm)?;
            }
            EditCommand::ThresholdRoi {
                roi_id,
                min_hu,
                max_hu,
                bounds_lps,
            } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.replace_with_threshold(&self.volume, *min_hu, *max_hu, *bounds_lps)?;
            }
            EditCommand::MarginRoi { roi_id, margin_mm } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_margin_mm(*margin_mm)?;
            }
            EditCommand::BooleanRoi {
                target_id,
                other_id,
                op,
            } => {
                self.rois.boolean_op(*target_id, *other_id, *op)?;
            }
            EditCommand::CurvatureSmoothRoi { roi_id, iterations } => {
                let roi = self.rois.get_mut_or_err(*roi_id)?;
                roi.apply_curvature_smooth(*iterations)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Computes a full serializable snapshot of the workspace summary without forcing lazy mesh builds.
    pub fn summary(&mut self) -> Result<SessionSummary> {
        let mut roi_summaries = Vec::with_capacity(self.rois.rois.len());
        for roi in &mut self.rois.rois {
            let mesh_fresh = roi.is_mesh_fresh();
            let metrics = roi.ensure_metrics();
            roi_summaries.push(RoiSummary {
                id: roi.id,
                name: roi.metadata.name.clone(),
                color: roi.metadata.color,
                rt_type: roi.metadata.rt_type,
                visible: roi.metadata.visible,
                opacity: roi.metadata.opacity,
                kind: roi.kind(),
                generation: roi.generation,
                mesh_fresh,
                metrics,
                perf_stats: roi.perf_stats(),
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

    /// Replaces the active volume from NIfTI bytes (clearing existing ROIs) and returns the summary.
    pub fn load_nifti_bytes(&mut self, bytes: &[u8]) -> Result<SessionSummary> {
        let vol = read_nifti_bytes(bytes)?;
        *self = Self::from_volume(vol, RoiSet::new());
        self.summary()
    }

    /// Serializes the loaded image volume as compressed `.nii.gz` bytes.
    pub fn export_nifti_gz_bytes(&self) -> Result<Vec<u8>> {
        write_nifti_gz_bytes(&self.volume)
    }

    /// Imports an RTSTRUCT file at the I/O boundary, converting contour polygons into canonical SDF ROIs.
    pub fn load_rtstruct_bytes(&mut self, bytes: &[u8]) -> Result<SessionSummary> {
        let imported = read_rtstruct_bytes(bytes, &self.volume.geometry)?;
        let mut snapshot = self.rois.clone();
        snapshot.strip_transient_caches();
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snapshot);
        self.redo_stack.clear();
        self.rois = imported;
        self.last_created_roi_id = self.rois.rois.last().map(|r| r.id);
        self.summary()
    }

    /// Exports the active ROI set as a DICOM RTSTRUCT by slicing canonical SDF/mesh-native structures on demand.
    pub fn export_rtstruct_bytes(&mut self) -> Result<Vec<u8>> {
        write_rtstruct_bytes(&self.volume, &mut self.rois)
    }

    /// Replaces the active volume from raw DICOM CT slice files and clears existing ROIs.
    pub fn load_dicom_ct_slices_bytes(&mut self, slices: &[&[u8]]) -> Result<SessionSummary> {
        let vol = read_dicom_ct_slices_bytes(slices)?;
        *self = Self::from_volume(vol, RoiSet::new());
        self.summary()
    }
}

fn compute_hu_range(hu: &[f32]) -> (f32, f32) {
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for &v in hu {
        if v.is_finite() {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    if min_v.is_finite() && max_v.is_finite() {
        (min_v, max_v)
    } else {
        (-1000.0, 1000.0)
    }
}
