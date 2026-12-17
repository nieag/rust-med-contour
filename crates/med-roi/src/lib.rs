//! Multi-backend ROI/structure engine supporting Voxel, Contour, and Triangle Mesh
//! representations with master-representation tracking and lazy conversion graph.
//!
//! Layer 1: depends strictly on `med-core`.

mod contour;
mod convert;
mod mesh;
mod set;
mod spline;
mod structure;
mod types;
mod voxel;

pub use contour::{
    ContourBrushStroke, ContourPlaneBasis, ContourPolygon, ContourSet, ObliqueBrushStroke,
};
pub use convert::{
    MeshSliceBvh, ObliqueSlabCsgInput, SdfDebugBox, SdfDebugBoxKind, SdfDebugNormalSample,
    SdfDebugSnapshot, SdfGridCache, SlabShape2D, SparseBrickCounts, SparseSdfGrid,
    apply_oblique_slab_csg, apply_oblique_slab_csg_cached, apply_oblique_slab_csg_from_contour,
    apply_sdf_boolean_op, apply_sdf_curvature_smooth, apply_sdf_margin_mm,
    apply_sdf_sphere_nudge_3d, build_mesh_slice_bvh,
    contour_to_mesh, contour_to_voxel, extract_loops_2d, mesh_to_contour, mesh_to_voxel,
    slice_mesh_on_plane, slice_mesh_on_plane_frame, slice_mesh_on_plane_frame_with_bvh,
    voxel_to_contour, voxel_to_mesh,
};
pub use mesh::TriangleMesh;
pub use set::RoiSet;
pub use spline::{
    SplineEditOp, resolve_spline_edit_2d, sample_closed_catmull_rom_2d, sample_open_catmull_rom_2d,
};
pub use structure::{RoiPerfStats, RoiStructure};
pub use types::{
    BooleanOp, CacheStatus, ConversionEvent, RepresentationKind, RoiId, RoiMetadata, RoiMetrics,
    RtRoiType,
};
pub use voxel::VoxelMask;
