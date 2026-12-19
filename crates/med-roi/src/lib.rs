//! Canonical Sparse Octree SDF engine with lazy Dual Contouring and I/O adapters.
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

pub use contour::{ContourPolygon, ContourSet};
pub use convert::{
    BASE_CELL_MM, MeshSliceBvh, ObliqueSlabCsgInput, SdfDebugBox, SdfDebugBoxKind,
    SdfDebugNormalSample, SdfDebugSnapshot, SlabShape2D, SparseBrickCounts, SparseSdfGrid,
    build_mesh_slice_bvh, extract_loops_2d, mesh_to_contour, mesh_to_voxel, slice_mesh_on_plane,
    slice_mesh_on_plane_frame, slice_mesh_on_plane_frame_with_bvh,
};
pub use mesh::TriangleMesh;
pub use set::RoiSet;
pub use spline::{
    SplineEditOp, resolve_spline_edit_2d, sample_closed_catmull_rom_2d, sample_open_catmull_rom_2d,
};
pub use structure::{RoiGeometry, RoiPerfStats, RoiStructure};
pub use types::{BooleanOp, RoiId, RoiKind, RoiMetadata, RoiMetrics, RtRoiType};
pub use voxel::VoxelMask;
