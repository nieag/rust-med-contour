use serde::{Deserialize, Serialize};

use med_core::{PlaneFrame, SlicePlane};
use med_io::PhantomKind;
use med_roi::{BooleanOp, RepresentationKind, RoiId, RtRoiType};

/// Serializable command protocol shared across React UI, Tauri IPC, WASM, CLI batch, and MCP.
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
        backend: RepresentationKind,
    },
    DeleteRoi {
        roi_id: RoiId,
    },
    SetRoiVisibility {
        roi_id: RoiId,
        visible: bool,
    },
    ConvertRoiBackend {
        roi_id: RoiId,
        target: RepresentationKind,
    },
    #[serde(rename = "paint_brush_3d")]
    PaintBrush3D {
        roi_id: RoiId,
        center_lps: [f64; 3],
        radius_mm: f64,
        erase: bool,
    },
    #[serde(rename = "paint_brush_2d")]
    PaintBrush2D {
        roi_id: RoiId,
        plane: SlicePlane,
        slice_index: usize,
        center_lps: [f64; 3],
        radius_mm: f64,
        erase: bool,
    },
    #[serde(rename = "contour_brush_2d")]
    ContourBrush2D {
        roi_id: RoiId,
        plane: SlicePlane,
        slice_index: usize,
        center_lps: [f64; 3],
        prev_lps: Option<[f64; 3]>,
        radius_mm: f64,
        erase: bool,
    },
    ThresholdRoi {
        roi_id: RoiId,
        min_hu: f32,
        max_hu: f32,
        bounds_lps: Option<[[f64; 3]; 2]>,
    },
    MarginRoi {
        roi_id: RoiId,
        margin_mm: f64,
    },
    BooleanRoi {
        target_roi: RoiId,
        other_roi: RoiId,
        op: BooleanOp,
    },
    AddContourPolygon {
        roi_id: RoiId,
        slice_index: i32,
        points_lps: Vec<[f64; 3]>,
    },
    NudgeContour {
        roi_id: RoiId,
        slice_index: i32,
        center_lps: [f64; 3],
        radius_mm: f64,
        delta_lps: [f64; 3],
    },
    InterpolateContours {
        roi_id: RoiId,
    },
    SmoothMesh {
        roi_id: RoiId,
        iterations: usize,
        lambda: f32,
    },
    SculptMesh {
        roi_id: RoiId,
        center_lps: [f32; 3],
        radius_mm: f32,
        displacement_mm: f32,
    },
    DeformMesh {
        roi_id: RoiId,
        center_lps: [f32; 3],
        radius_mm: f32,
        delta_lps: [f32; 3],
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
        show_voxel_fill: bool,
        show_contours: bool,
        show_crosshair: bool,
    },
    SetSdfDebug {
        enabled: bool,
    },
    CurvatureSmoothRoi {
        roi_id: RoiId,
        iterations: usize,
    },
    SetObliquePlane {
        enabled: bool,
        tilt_x_deg: f64,
        tilt_y_deg: f64,
        spin_z_deg: f64,
        offset_mm: f64,
    },
    ObliqueContourBrush {
        roi_id: RoiId,
        frame: PlaneFrame,
        center_lps: [f64; 3],
        prev_lps: Option<[f64; 3]>,
        radius_mm: f64,
        erase: bool,
    },
    ObliqueAddPolygon {
        roi_id: RoiId,
        frame: PlaneFrame,
        points_lps: Vec<[f64; 3]>,
    },
    ApplySpline {
        roi_id: RoiId,
        frame: Option<PlaneFrame>,
        plane: SlicePlane,
        slice_index: usize,
        control_points_lps: Vec<[f64; 3]>,
    },
    Undo,
    Redo,
}
