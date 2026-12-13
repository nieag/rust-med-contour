use glam::{DMat3, DVec3};
use serde::{Deserialize, Serialize};

use crate::error::{MedError, Result};

/// Point in DICOM Patient LPS coordinates (Left = +X, Posterior = +Y, Superior = +Z) in mm.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LpsPoint(pub [f64; 3]);

/// Continuous index in voxel grid coordinates `(i, j, k)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct IjkPoint(pub [f64; 3]);

/// Discrete voxel index `[i, j, k]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VoxelIndex(pub [usize; 3]);

/// Affine geometry of a 3D medical volume in LPS millimeters.
///
/// `direction` stores the three orthonormal basis column vectors `[axis_i, axis_j, axis_k]`
/// in LPS space:
/// `lps = origin_lps + direction[0] * (i * spacing_mm[0]) + direction[1] * (j * spacing_mm[1]) + direction[2] * (k * spacing_mm[2])`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeGeometry {
    pub dims: [usize; 3],
    pub origin_lps: [f64; 3],
    pub spacing_mm: [f64; 3],
    pub direction: [[f64; 3]; 3],
}

impl VolumeGeometry {
    /// Creates an axis-aligned LPS geometry after validating dimensions and spacing.
    pub fn axis_aligned(
        dims: [usize; 3],
        origin_lps: [f64; 3],
        spacing_mm: [f64; 3],
    ) -> Result<Self> {
        let geom = Self {
            dims,
            origin_lps,
            spacing_mm,
            direction: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        };
        geom.validate()?;
        Ok(geom)
    }

    /// Creates a geometry with custom orientation basis vectors `[axis_i, axis_j, axis_k]`.
    pub fn with_direction(
        dims: [usize; 3],
        origin_lps: [f64; 3],
        spacing_mm: [f64; 3],
        direction: [[f64; 3]; 3],
    ) -> Result<Self> {
        let geom = Self {
            dims,
            origin_lps,
            spacing_mm,
            direction,
        };
        geom.validate()?;
        Ok(geom)
    }

    /// Validates that dimensions are non-zero, spacing is positive, and basis matrix is invertible.
    pub fn validate(&self) -> Result<()> {
        if self.dims.contains(&0) {
            return Err(MedError::InvalidGeometry(format!(
                "dimensions must be non-zero, got {:?}",
                self.dims
            )));
        }
        if self.spacing_mm.iter().any(|&s| !s.is_finite() || s <= 0.0) {
            return Err(MedError::InvalidGeometry(format!(
                "spacing must be positive and finite, got {:?}",
                self.spacing_mm
            )));
        }
        let mat = self.ijk_to_lps_matrix();
        if mat.determinant().abs() < 1e-12 {
            return Err(MedError::InvalidGeometry(
                "direction basis matrix is singular".to_string(),
            ));
        }
        Ok(())
    }

    /// Total number of voxels in the grid.
    pub fn voxel_count(&self) -> usize {
        self.dims[0] * self.dims[1] * self.dims[2]
    }

    /// Volume of a single voxel in cubic millimeters.
    pub fn voxel_volume_mm3(&self) -> f64 {
        let mat = self.ijk_to_lps_matrix();
        mat.determinant().abs()
    }

    /// Volume of a single voxel in cubic centimeters (milliliters).
    pub fn voxel_volume_cc(&self) -> f64 {
        self.voxel_volume_mm3() / 1000.0
    }

    /// Returns true if `(i, j, k)` lies within `[0..nx, 0..ny, 0..nz)`.
    #[inline]
    pub fn in_bounds(&self, i: usize, j: usize, k: usize) -> bool {
        i < self.dims[0] && j < self.dims[1] && k < self.dims[2]
    }

    /// Linear array index `i + j * nx + k * nx * ny`.
    #[inline]
    pub fn linear_index(&self, i: usize, j: usize, k: usize) -> usize {
        i + j * self.dims[0] + k * self.dims[0] * self.dims[1]
    }

    /// 3x3 linear transform mapping `(i, j, k)` delta to LPS mm delta.
    #[inline]
    pub fn ijk_to_lps_matrix(&self) -> DMat3 {
        DMat3::from_cols(
            DVec3::from(self.direction[0]) * self.spacing_mm[0],
            DVec3::from(self.direction[1]) * self.spacing_mm[1],
            DVec3::from(self.direction[2]) * self.spacing_mm[2],
        )
    }

    /// Converts continuous `(i, j, k)` voxel coordinates to LPS mm.
    #[inline]
    pub fn ijk_to_lps(&self, ijk: [f64; 3]) -> [f64; 3] {
        let offset = self.ijk_to_lps_matrix() * DVec3::from(ijk);
        (DVec3::from(self.origin_lps) + offset).to_array()
    }

    /// Converts LPS mm coordinates to continuous `(i, j, k)` voxel coordinates.
    #[inline]
    pub fn lps_to_ijk(&self, lps: [f64; 3]) -> [f64; 3] {
        let inv = self.ijk_to_lps_matrix().inverse();
        let rel = DVec3::from(lps) - DVec3::from(self.origin_lps);
        (inv * rel).to_array()
    }

    /// Center of the volume in LPS mm.
    pub fn center_lps(&self) -> [f64; 3] {
        self.ijk_to_lps([
            (self.dims[0] as f64 - 1.0) * 0.5,
            (self.dims[1] as f64 - 1.0) * 0.5,
            (self.dims[2] as f64 - 1.0) * 0.5,
        ])
    }

    /// Default center voxel index `[nx/2, ny/2, nz/2]`.
    pub fn center_ijk(&self) -> [usize; 3] {
        [self.dims[0] / 2, self.dims[1] / 2, self.dims[2] / 2]
    }

    /// Axis-aligned LPS bounding box `(min_lps, max_lps)` spanning voxel centers `[0..dims-1]`.
    pub fn bounding_box_lps(&self) -> ([f64; 3], [f64; 3]) {
        let mut min_pt = [f64::INFINITY; 3];
        let mut max_pt = [f64::NEG_INFINITY; 3];
        let max_i = (self.dims[0].saturating_sub(1)) as f64;
        let max_j = (self.dims[1].saturating_sub(1)) as f64;
        let max_k = (self.dims[2].saturating_sub(1)) as f64;

        for &ci in &[0.0, max_i] {
            for &cj in &[0.0, max_j] {
                for &ck in &[0.0, max_k] {
                    let p = self.ijk_to_lps([ci, cj, ck]);
                    for axis in 0..3 {
                        min_pt[axis] = min_pt[axis].min(p[axis]);
                        max_pt[axis] = max_pt[axis].max(p[axis]);
                    }
                }
            }
        }
        (min_pt, max_pt)
    }

    /// Builds a 4x4 column-major NIfTI `sform` matrix in RAS mm (negating LPS X and Y).
    pub fn to_ras_sform(&self) -> [[f32; 4]; 3] {
        let m = self.ijk_to_lps_matrix();
        let x = m.x_axis;
        let y = m.y_axis;
        let z = m.z_axis;
        let o = self.origin_lps;
        [
            [-x.x as f32, -y.x as f32, -z.x as f32, -o[0] as f32],
            [-x.y as f32, -y.y as f32, -z.y as f32, -o[1] as f32],
            [x.z as f32, y.z as f32, z.z as f32, o[2] as f32],
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::VolumeGeometry;

    #[test]
    fn ijk_lps_roundtrip_axis_aligned() {
        let geom =
            VolumeGeometry::axis_aligned([64, 64, 32], [-64.0, -64.0, -40.0], [2.0, 2.0, 2.5])
                .expect("valid geometry");
        let p = [13.25, 41.5, 9.75];
        let lps = geom.ijk_to_lps(p);
        let back = geom.lps_to_ijk(lps);
        for axis in 0..3 {
            assert!((p[axis] - back[axis]).abs() < 1e-9);
        }
    }

    #[test]
    fn ijk_lps_roundtrip_oblique() {
        let angle = 0.35_f64;
        let c = angle.cos();
        let s = angle.sin();
        let dir = [[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]];
        let geom =
            VolumeGeometry::with_direction([32, 32, 16], [10.0, -20.0, 5.0], [1.5, 1.5, 3.0], dir)
                .expect("valid oblique geometry");
        let p = [7.1, 18.4, 4.2];
        let back = geom.lps_to_ijk(geom.ijk_to_lps(p));
        for axis in 0..3 {
            assert!((p[axis] - back[axis]).abs() < 1e-9);
        }
    }
}
