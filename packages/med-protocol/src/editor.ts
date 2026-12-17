export type SlicePlane = "axial" | "coronal" | "sagittal";
export type PhantomKind = "pelvis" | "thorax" | "calibration";
export type RepresentationKind = "voxel" | "contour" | "mesh";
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
  show_voxel_fill: boolean;
  show_contours: boolean;
  show_crosshair: boolean;
  oblique_enabled: boolean;
  oblique_tilt_x_deg: number;
  oblique_tilt_y_deg: number;
  oblique_spin_z_deg: number;
  oblique_offset_mm: number;
  show_sdf_debug?: boolean;
}

export interface CacheStatus {
  authoritative: RepresentationKind;
  generation: number;
  voxel_fresh: boolean;
  contour_fresh: boolean;
  mesh_fresh: boolean;
}

export interface RoiMetrics {
  volume_cc: number;
  voxel_count: number;
  slice_count: number;
  contour_vertices: number;
  triangle_count: number;
  surface_area_cm2: number;
}

export interface RoiSummary {
  id: number;
  name: string;
  color: [number, number, number, number];
  rt_type: RtRoiType;
  visible: boolean;
  opacity: number;
  authoritative: RepresentationKind;
  cache_status: CacheStatus;
  metrics: RoiMetrics;
  sdf_active_bricks?: number;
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
      backend: RepresentationKind;
    }
  | { type: "delete_roi"; roi_id: number }
  | { type: "set_roi_visibility"; roi_id: number; visible: boolean }
  | { type: "convert_roi_backend"; roi_id: number; target: RepresentationKind }
  | {
      type: "paint_brush_3d";
      roi_id: number;
      center_lps: [number, number, number];
      radius_mm: number;
      erase: boolean;
    }
  | {
      type: "paint_brush_2d";
      roi_id: number;
      plane: SlicePlane;
      slice_index: number;
      center_lps: [number, number, number];
      radius_mm: number;
      erase: boolean;
    }
  | {
      type: "contour_brush_2d";
      roi_id: number;
      plane: SlicePlane;
      slice_index: number;
      center_lps: [number, number, number];
      prev_lps: [number, number, number] | null;
      radius_mm: number;
      erase: boolean;
    }
  | {
      type: "threshold_roi";
      roi_id: number;
      min_hu: number;
      max_hu: number;
      bounds_lps: [[number, number, number], [number, number, number]] | null;
    }
  | { type: "margin_roi"; roi_id: number; margin_mm: number }
  | { type: "boolean_roi"; target_roi: number; other_roi: number; op: BooleanOp }
  | {
      type: "add_contour_polygon";
      roi_id: number;
      slice_index: number;
      points_lps: [number, number, number][];
    }
  | {
      type: "nudge_contour";
      roi_id: number;
      slice_index: number;
      center_lps: [number, number, number];
      radius_mm: number;
      delta_lps: [number, number, number];
    }
  | { type: "interpolate_contours"; roi_id: number }
  | { type: "smooth_mesh"; roi_id: number; iterations: number; lambda: number }
  | {
      type: "sculpt_mesh";
      roi_id: number;
      center_lps: [number, number, number];
      radius_mm: number;
      displacement_mm: number;
    }
  | {
      type: "deform_mesh";
      roi_id: number;
      center_lps: [number, number, number];
      radius_mm: number;
      delta_lps: [number, number, number];
    }
  | { type: "set_window_level"; center: number; width: number }
  | { type: "set_crosshair"; ijk: [number, number, number] }
  | { type: "set_camera_3d"; yaw: number; pitch: number; distance: number }
  | {
      type: "set_display_flags";
      show_voxel_fill: boolean;
      show_contours: boolean;
      show_crosshair: boolean;
    }
  | { type: "set_sdf_debug"; enabled: boolean }
  | { type: "curvature_smooth_roi"; roi_id: number; iterations: number }
  | {
      type: "set_oblique_plane";
      enabled: boolean;
      tilt_x_deg: number;
      tilt_y_deg: number;
      spin_z_deg: number;
      offset_mm: number;
    }
  | {
      type: "oblique_contour_brush";
      roi_id: number;
      frame: PlaneFrame;
      center_lps: [number, number, number];
      prev_lps: [number, number, number] | null;
      radius_mm: number;
      erase: boolean;
    }
  | {
      type: "oblique_add_polygon";
      roi_id: number;
      frame: PlaneFrame;
      points_lps: [number, number, number][];
    }
  | {
      type: "apply_spline";
      roi_id: number;
      frame: PlaneFrame | null;
      plane: SlicePlane;
      slice_index: number;
      control_points_lps: [number, number, number][];
    }
  | { type: "undo" }
  | { type: "redo" };

export type ToolMode =
  | "crosshair"
  | "brush"
  | "eraser"
  | "spline"
  | "deform"
  | "sculpt_push"
  | "sculpt_pull";
