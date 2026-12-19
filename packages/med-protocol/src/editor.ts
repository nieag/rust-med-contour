export type SlicePlane = "axial" | "coronal" | "sagittal";
export type PhantomKind = "pelvis" | "thorax" | "calibration";
export type RoiKind = "sdf" | "mesh_native";
export type RtRoiType = "gtv" | "ctv" | "ptv" | "oar" | "external" | "other";
export type BooleanOp = "union" | "intersect" | "subtract";

export interface VolumeSummary {
  modality: string;
  series_description: string;
  dims: [number, number, number];
  spacing_mm: [number, number, number];
  origin_lps: [number, number, number];
  hu_range: [number, number];
}

export interface PlaneFrame {
  origin_lps: [number, number, number];
  u_axis: [number, number, number];
  v_axis: [number, number, number];
  normal: [number, number, number];
  width_mm: number;
  height_mm: number;
  slice_step_mm: number;
}

export interface WindowLevel {
  center: number;
  width: number;
}

export interface ViewState {
  crosshair_ijk: [number, number, number];
  window_level: WindowLevel;
  camera_yaw: number;
  camera_pitch: number;
  camera_distance: number;
  show_fill: boolean;
  show_contours: boolean;
  show_crosshair: boolean;
  oblique_enabled: boolean;
  oblique_tilt_x_deg: number;
  oblique_tilt_y_deg: number;
  oblique_spin_z_deg: number;
  oblique_offset_mm: number;
  show_sdf_debug?: boolean;
  margin_preview_mm?: number;
}

export interface RoiMetrics {
  volume_cc: number;
  surface_area_cm2: number;
  triangle_count: number;
  narrow_band_bricks: number;
  solid_inside_bricks: number;
}

export interface RoiPerfStats {
  sdf_edits: number;
  mesh_rebuilds: number;
  sdf_active_bricks: number;
  sdf_solid_bricks: number;
}

export interface RoiSummary {
  id: number;
  name: string;
  color: [number, number, number, number];
  rt_type: RtRoiType;
  visible: boolean;
  opacity: number;
  kind: RoiKind;
  generation: number;
  mesh_fresh: boolean;
  metrics: RoiMetrics;
  perf_stats: RoiPerfStats;
}

export interface SessionSummary {
  volume: VolumeSummary;
  view_state: ViewState;
  rois: RoiSummary[];
  undo_depth: number;
  redo_depth: number;
  last_created_roi_id: number | null;
}

export interface PickResult {
  hit: boolean;
  plane: SlicePlane | null;
  slice_index: number | null;
  ijk: [number, number, number] | null;
  lps: [number, number, number] | null;
  is_oblique: boolean;
  oblique_frame: PlaneFrame | null;
}

export type EditCommand =
  | { type: "load_phantom"; kind: PhantomKind }
  | {
      type: "create_roi";
      name: string;
      color: [number, number, number, number];
      rt_type: RtRoiType;
      kind: RoiKind;
    }
  | { type: "delete_roi"; roi_id: number }
  | { type: "set_roi_visibility"; roi_id: number; visible: boolean }
  | {
      type: "brush_2d";
      roi_id: number;
      plane: SlicePlane;
      slice_index: number;
      center_lps: [number, number, number];
      prev_lps: [number, number, number] | null;
      radius_mm: number;
      erase: boolean;
      slice_lock: boolean;
    }
  | {
      type: "oblique_brush";
      roi_id: number;
      frame: PlaneFrame;
      center_lps: [number, number, number];
      prev_lps: [number, number, number] | null;
      radius_mm: number;
      erase: boolean;
      slice_lock: boolean;
    }
  | {
      type: "add_polygon";
      roi_id: number;
      frame: PlaneFrame;
      points_lps: [number, number, number][];
      erase: boolean;
    }
  | {
      type: "apply_spline";
      roi_id: number;
      frame: PlaneFrame | null;
      plane: SlicePlane;
      slice_index: number;
      control_points_lps: [number, number, number][];
    }
  | {
      type: "nudge_3d";
      roi_id: number;
      center_lps: [number, number, number];
      prev_lps: [number, number, number];
      radius_mm: number;
      erase_override: boolean | null;
    }
  | {
      type: "deform_3d";
      roi_id: number;
      center_lps: [number, number, number];
      radius_mm: number;
      delta_lps: [number, number, number];
    }
  | {
      type: "sculpt_3d";
      roi_id: number;
      center_lps: [number, number, number];
      radius_mm: number;
      displacement_mm: number;
    }
  | { type: "finish_stroke"; roi_id: number }
  | {
      type: "threshold_roi";
      roi_id: number;
      min_hu: number;
      max_hu: number;
      bounds_lps: [[number, number, number], [number, number, number]] | null;
    }
  | { type: "margin_roi"; roi_id: number; margin_mm: number }
  | { type: "boolean_roi"; target_id: number; other_id: number; op: BooleanOp }
  | { type: "curvature_smooth_roi"; roi_id: number; iterations: number }
  | { type: "set_window_level"; center: number; width: number }
  | { type: "set_crosshair"; ijk: [number, number, number] }
  | { type: "set_camera_3d"; yaw: number; pitch: number; distance: number }
  | {
      type: "set_display_flags";
      show_fill: boolean;
      show_contours: boolean;
      show_crosshair: boolean;
    }
  | { type: "set_margin_preview"; margin_mm: number }
  | { type: "set_sdf_debug"; enabled: boolean }
  | {
      type: "set_oblique_plane";
      enabled: boolean;
      tilt_x_deg: number;
      tilt_y_deg: number;
      spin_z_deg: number;
      offset_mm: number;
    }
  | { type: "undo" }
  | { type: "redo" };

export type ToolMode =
  | "crosshair"
  | "brush"
  | "eraser"
  | "spline"
  | "deform"
  | "nudge"
  | "sculpt_push"
  | "sculpt_pull";
