mod contour_voxel;
mod mesh_slice;
mod voxel_mesh;

pub use contour_voxel::{contour_to_voxel, extract_loops_2d, voxel_to_contour};
pub use mesh_slice::{mesh_to_contour, mesh_to_voxel, slice_mesh_on_plane};
pub use voxel_mesh::voxel_to_mesh;

use med_core::{Result, VolumeGeometry};

use crate::contour::ContourSet;
use crate::mesh::TriangleMesh;

/// Converts a `ContourSet` directly to a `TriangleMesh` via voxelization and Surface Nets.
pub fn contour_to_mesh(contours: &ContourSet, geom: &VolumeGeometry) -> Result<TriangleMesh> {
    let mask = contour_to_voxel(contours, geom)?;
    voxel_to_mesh(&mask, geom)
}
