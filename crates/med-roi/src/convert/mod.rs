mod contour_voxel;
mod mesh_slice;
mod sdf_mesh;
mod voxel_mesh;

pub use contour_voxel::{contour_to_voxel, extract_loops_2d, voxel_to_contour};
pub use mesh_slice::{
    mesh_to_contour, mesh_to_voxel, slice_mesh_on_plane, slice_mesh_on_plane_frame,
};
pub use sdf_mesh::{
    ObliqueSlabCsgInput, SdfGridCache, SlabShape2D, apply_oblique_slab_csg,
    apply_oblique_slab_csg_cached,
};
pub use voxel_mesh::voxel_to_mesh;

use med_core::{Result, VolumeGeometry};

use crate::contour::ContourSet;
use crate::mesh::TriangleMesh;

/// Converts a `ContourSet` directly to a smooth `TriangleMesh` via ROI-local continuous SDF Surface Nets.
pub fn contour_to_mesh(contours: &ContourSet, geom: &VolumeGeometry) -> Result<TriangleMesh> {
    sdf_mesh::contour_to_mesh_sdf(contours, geom)
}
