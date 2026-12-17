mod contour_voxel;
mod mesh_slice;
mod sdf_mesh;
mod sparse_sdf;
mod voxel_mesh;

pub use contour_voxel::{contour_to_voxel, extract_loops_2d, voxel_to_contour};
pub use mesh_slice::{
    MeshSliceBvh, build_mesh_slice_bvh, mesh_to_contour, mesh_to_voxel, slice_mesh_on_plane,
    slice_mesh_on_plane_frame, slice_mesh_on_plane_frame_with_bvh,
};
pub use sparse_sdf::{
    ObliqueSlabCsgInput, SdfDebugBox, SdfDebugBoxKind, SdfDebugNormalSample, SdfDebugSnapshot,
    SlabShape2D, SparseBrickCounts, SparseSdfGrid, SparseSdfGrid as SdfGridCache,
    apply_oblique_slab_csg, apply_oblique_slab_csg_cached, apply_oblique_slab_csg_from_contour,
    apply_sdf_boolean_op, apply_sdf_curvature_smooth, apply_sdf_margin_mm,
    apply_sdf_sphere_nudge_3d,
};
pub use voxel_mesh::voxel_to_mesh;

use med_core::{Result, VolumeGeometry};

use crate::contour::ContourSet;
use crate::mesh::TriangleMesh;

/// Converts a `ContourSet` directly to a smooth `TriangleMesh` via ROI-local continuous SDF Surface Nets.
pub fn contour_to_mesh(contours: &ContourSet, geom: &VolumeGeometry) -> Result<TriangleMesh> {
    sdf_mesh::contour_to_mesh_sdf(contours, geom)
}
