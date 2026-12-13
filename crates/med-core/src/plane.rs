use serde::{Deserialize, Serialize};

use crate::coord::VolumeGeometry;

/// Anatomical orthogonal slice plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlicePlane {
    Axial,
    Coronal,
    Sagittal,
}

impl SlicePlane {
    /// Human-readable uppercase label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Axial => "AXIAL",
            Self::Coronal => "CORONAL",
            Self::Sagittal => "SAGITTAL",
        }
    }

    /// Number of slices along the plane's normal axis.
    pub fn slice_count(self, dims: [usize; 3]) -> usize {
        match self {
            Self::Axial => dims[2],
            Self::Coronal => dims[1],
            Self::Sagittal => dims[0],
        }
    }

    /// Returns `(u_dim, v_dim)` pixel dimensions of a 2D slice image for this plane.
    ///
    /// - `Axial`: `u = i (0..nx)`, `v = j (0..ny)`
    /// - `Coronal`: `u = i (0..nx)`, `v = ny_z inverted (0..nz, top = Superior)`
    /// - `Sagittal`: `u = j (0..ny)`, `v = z inverted (0..nz, top = Superior)`
    pub fn slice_dims(self, dims: [usize; 3]) -> (usize, usize) {
        match self {
            Self::Axial => (dims[0], dims[1]),
            Self::Coronal => (dims[0], dims[2]),
            Self::Sagittal => (dims[1], dims[2]),
        }
    }

    /// Maps 2D slice pixel `(u, v)` on `slice_index` to 3D voxel `[i, j, k]`.
    #[inline]
    pub fn uv_to_ijk(self, dims: [usize; 3], slice_index: usize, u: usize, v: usize) -> [usize; 3] {
        match self {
            Self::Axial => [u, v, slice_index],
            Self::Coronal => [u, slice_index, dims[2] - 1 - v],
            Self::Sagittal => [slice_index, u, dims[2] - 1 - v],
        }
    }

    /// Maps continuous normalized slice coordinates `(u_norm, v_norm)` in `[0, 1]` to continuous `[i, j, k]`.
    pub fn norm_uv_to_ijk_f64(
        self,
        dims: [usize; 3],
        slice_index: usize,
        u_norm: f64,
        v_norm: f64,
    ) -> [f64; 3] {
        let (u_dim, v_dim) = self.slice_dims(dims);
        let u = u_norm.clamp(0.0, 1.0) * (u_dim.saturating_sub(1) as f64);
        let v = v_norm.clamp(0.0, 1.0) * (v_dim.saturating_sub(1) as f64);
        match self {
            Self::Axial => [u, v, slice_index as f64],
            Self::Coronal => [u, slice_index as f64, (dims[2] - 1) as f64 - v],
            Self::Sagittal => [slice_index as f64, u, (dims[2] - 1) as f64 - v],
        }
    }

    /// Maps continuous 3D voxel coordinates `[i, j, k]` to normalized 2D coordinates `(u_norm, v_norm)` in `[0, 1]`.
    pub fn ijk_to_norm_uv(self, dims: [usize; 3], ijk: [f64; 3]) -> (f64, f64) {
        let (u_dim, v_dim) = self.slice_dims(dims);
        let max_u = (u_dim.saturating_sub(1)).max(1) as f64;
        let max_v = (v_dim.saturating_sub(1)).max(1) as f64;
        let (u, v) = match self {
            Self::Axial => (ijk[0], ijk[1]),
            Self::Coronal => (ijk[0], (dims[2] - 1) as f64 - ijk[2]),
            Self::Sagittal => (ijk[1], (dims[2] - 1) as f64 - ijk[2]),
        };
        (u / max_u, v / max_v)
    }

    /// Extracts the crosshair `(u_norm, v_norm)` in `[0, 1]` for a voxel index.
    pub fn crosshair_norm_uv(self, dims: [usize; 3], crosshair_ijk: [usize; 3]) -> (f32, f32) {
        let (u, v) = self.ijk_to_norm_uv(
            dims,
            [
                crosshair_ijk[0] as f64,
                crosshair_ijk[1] as f64,
                crosshair_ijk[2] as f64,
            ],
        );
        (u as f32, v as f32)
    }

    /// Extracts the active slice index on this plane from a 3D crosshair `[i, j, k]`.
    pub fn slice_from_crosshair(self, geom: &VolumeGeometry, crosshair_ijk: [usize; 3]) -> usize {
        let max_s = self.slice_count(geom.dims).saturating_sub(1);
        match self {
            Self::Axial => crosshair_ijk[2].min(max_s),
            Self::Coronal => crosshair_ijk[1].min(max_s),
            Self::Sagittal => crosshair_ijk[0].min(max_s),
        }
    }

    /// Physical `(width_mm, height_mm)` aspect ratio of the 2D slice plane.
    pub fn slice_physical_size_mm(self, geom: &VolumeGeometry) -> (f64, f64) {
        match self {
            Self::Axial => (
                geom.dims[0] as f64 * geom.spacing_mm[0],
                geom.dims[1] as f64 * geom.spacing_mm[1],
            ),
            Self::Coronal => (
                geom.dims[0] as f64 * geom.spacing_mm[0],
                geom.dims[2] as f64 * geom.spacing_mm[2],
            ),
            Self::Sagittal => (
                geom.dims[1] as f64 * geom.spacing_mm[1],
                geom.dims[2] as f64 * geom.spacing_mm[2],
            ),
        }
    }
}

/// CT/MR grayscale display window and level.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowLevel {
    pub center: f32,
    pub width: f32,
}

impl WindowLevel {
    pub const SOFT_TISSUE: Self = Self {
        center: 40.0,
        width: 400.0,
    };
    pub const LUNG: Self = Self {
        center: -600.0,
        width: 1500.0,
    };
    pub const BONE: Self = Self {
        center: 400.0,
        width: 1800.0,
    };
    pub const BRAIN: Self = Self {
        center: 40.0,
        width: 80.0,
    };

    /// Creates a validated window/level (clamping width to `>= 1.0`).
    pub fn new(center: f32, width: f32) -> Self {
        Self {
            center,
            width: width.max(1.0),
        }
    }

    /// Maps an intensity value (HU) to `[0.0, 1.0]`.
    #[inline]
    pub fn map_to_unit(self, value: f32) -> f32 {
        let half = self.width.max(1.0) * 0.5;
        ((value - (self.center - half)) / self.width.max(1.0)).clamp(0.0, 1.0)
    }
}

impl Default for WindowLevel {
    fn default() -> Self {
        Self::SOFT_TISSUE
    }
}
