mod mesh_slice;
mod sdf_mesh;
mod slice_2d;
mod sparse_sdf;

pub use mesh_slice::{
    MeshSliceBvh, build_mesh_slice_bvh, mesh_to_contour, mesh_to_voxel, slice_mesh_on_plane,
    slice_mesh_on_plane_frame, slice_mesh_on_plane_frame_with_bvh,
};
pub use slice_2d::extract_loops_2d;
pub use sparse_sdf::{
    BASE_CELL_MM, ObliqueSlabCsgInput, SdfDebugBox, SdfDebugBoxKind, SdfDebugNormalSample,
    SdfDebugSnapshot, SlabShape2D, SparseBrickCounts, SparseSdfGrid,
};
