use serde::{Deserialize, Serialize};

use med_core::{PlaneFrame, SlicePlane};
use med_io::PhantomKind;
use med_roi::{BooleanOp, RoiId, RoiKind, RtRoiType};

fn default_roi_kind() -> RoiKind {
    RoiKind::Sdf
}

/// Serializable, deterministic edit command executed against [`crate::WorkspaceSession`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EditCommand {
    LoadPhantom {
        kind: PhantomKind,
    },
    CreateRoi {
        name: String,
        color: [u8; 4],
        rt_type: RtRoiType,
        #[serde(default = "default_roi_kind")]
        kind: RoiKind,
    },
    DeleteRoi {
        roi_id: RoiId,
    },
    SetRoiVisibility {
        roi_id: RoiId,
        visible: bool,
    },
    #[serde(rename = "brush_2d")]
    Brush2D {
        roi_id: RoiId,
        plane: SlicePlane,
        slice_index: usize,
        center_lps: [f64; 3],
        prev_lps: Option<[f64; 3]>,
        radius_mm: f64,
        erase: bool,
        #[serde(default)]
        slice_lock: bool,
    },
    ObliqueBrush {
        roi_id: RoiId,
        frame: PlaneFrame,
        center_lps: [f64; 3],
        prev_lps: Option<[f64; 3]>,
        radius_mm: f64,
        erase: bool,
        #[serde(default)]
        slice_lock: bool,
    },
    AddPolygon {
        roi_id: RoiId,
        frame: PlaneFrame,
        points_lps: Vec<[f64; 3]>,
        #[serde(default)]
        erase: bool,
    },
    ApplySpline {
        roi_id: RoiId,
        frame: Option<PlaneFrame>,
        plane: SlicePlane,
        slice_index: usize,
        control_points_lps: Vec<[f64; 3]>,
    },
    #[serde(rename = "nudge_3d")]
    Nudge3D {
        roi_id: RoiId,
        center_lps: [f64; 3],
        prev_lps: [f64; 3],
        radius_mm: f64,
        #[serde(default)]
        erase_override: Option<bool>,
    },
    #[serde(rename = "deform_3d")]
    Deform3D {
        roi_id: RoiId,
        center_lps: [f64; 3],
        radius_mm: f64,
        delta_lps: [f64; 3],
    },
    #[serde(rename = "sculpt_3d")]
    Sculpt3D {
        roi_id: RoiId,
        center_lps: [f64; 3],
        radius_mm: f64,
        displacement_mm: f64,
    },
    FinishStroke {
        roi_id: RoiId,
    },
    ThresholdRoi {
        roi_id: RoiId,
        min_hu: f32,
        max_hu: f32,
        bounds_lps: Option<([f64; 3], [f64; 3])>,
    },
    MarginRoi {
        roi_id: RoiId,
        margin_mm: f64,
    },
    BooleanRoi {
        target_id: RoiId,
        other_id: RoiId,
        op: BooleanOp,
    },
    CurvatureSmoothRoi {
        roi_id: RoiId,
        iterations: usize,
    },
    SetWindowLevel {
        center: f32,
        width: f32,
    },
    SetCrosshair {
        ijk: [usize; 3],
    },
    #[serde(rename = "set_camera_3d")]
    SetCamera3D {
        yaw: f32,
        pitch: f32,
        distance: f32,
    },
    SetDisplayFlags {
        show_fill: bool,
        show_contours: bool,
        show_crosshair: bool,
    },
    SetMarginPreview {
        margin_mm: f32,
    },
    SetSdfDebug {
        enabled: bool,
    },
    SetObliquePlane {
        enabled: bool,
        tilt_x_deg: f64,
        tilt_y_deg: f64,
        spin_z_deg: f64,
        offset_mm: f64,
    },
    Undo,
    Redo,
}
