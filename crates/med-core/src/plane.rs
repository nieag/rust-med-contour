use glam::{DQuat, DVec3, EulerRot};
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

/// Arbitrary oriented 2D slice plane in DICOM Patient LPS coordinates (mm).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlaneFrame {
    pub origin_lps: [f64; 3],
    pub u_axis: [f64; 3],
    pub v_axis: [f64; 3],
    pub normal: [f64; 3],
    pub width_mm: f64,
    pub height_mm: f64,
    pub slice_step_mm: f64,
}

impl PlaneFrame {
    /// Builds an oblique plane centered at `center_lps` with Euler tilts in degrees.
    ///
    /// `(0, 0, 0)` aligns with Axial (`u = +X`, `v = +Y`, `normal = +Z`).
    pub fn from_euler_deg(
        geom: &VolumeGeometry,
        center_lps: [f64; 3],
        tilt_x_deg: f64,
        tilt_y_deg: f64,
        spin_z_deg: f64,
    ) -> Self {
        let q = DQuat::from_euler(
            EulerRot::YXZ,
            tilt_y_deg.to_radians(),
            tilt_x_deg.to_radians(),
            spin_z_deg.to_radians(),
        );
        let u_axis = (q * DVec3::X).normalize();
        let v_axis = (q * DVec3::Y).normalize();
        let normal = u_axis.cross(v_axis).normalize();

        let (bmin, bmax) = geom.bounding_box_lps();
        let ext = [bmax[0] - bmin[0], bmax[1] - bmin[1], bmax[2] - bmin[2]];
        let span = ext[0].max(ext[1]).max(ext[2]).max(10.0) * 1.15;
        let slice_step_mm = geom.spacing_mm[0]
            .min(geom.spacing_mm[1])
            .min(geom.spacing_mm[2])
            .max(0.5);

        Self {
            origin_lps: center_lps,
            u_axis: u_axis.to_array(),
            v_axis: v_axis.to_array(),
            normal: normal.to_array(),
            width_mm: span,
            height_mm: span,
            slice_step_mm,
        }
    }

    /// Builds an orthogonal `PlaneFrame` aligned to slice `slice_index` of `plane` in `geom`.
    pub fn from_orthogonal(geom: &VolumeGeometry, plane: SlicePlane, slice_index: usize) -> Self {
        let clamped_idx = slice_index.min(plane.slice_count(geom.dims).saturating_sub(1));
        let center_ijk = plane.norm_uv_to_ijk_f64(geom.dims, clamped_idx, 0.5, 0.5);
        let origin_lps = geom.ijk_to_lps(center_ijk);
        let d0 = DVec3::from(geom.direction[0]).normalize();
        let d1 = DVec3::from(geom.direction[1]).normalize();
        let d2 = DVec3::from(geom.direction[2]).normalize();
        let (u_axis, v_axis, normal, slice_step_mm) = match plane {
            SlicePlane::Axial => (d0, d1, d2, geom.spacing_mm[2]),
            SlicePlane::Coronal => (d0, -d2, d1, geom.spacing_mm[1]),
            SlicePlane::Sagittal => (d1, -d2, d0, geom.spacing_mm[0]),
        };
        let (width_mm, height_mm) = plane.slice_physical_size_mm(geom);
        Self {
            origin_lps,
            u_axis: u_axis.to_array(),
            v_axis: v_axis.to_array(),
            normal: normal.to_array(),
            width_mm,
            height_mm,
            slice_step_mm: slice_step_mm.max(0.25),
        }
    }

    /// Returns a copy translated along its unit normal by `delta_mm`.
    pub fn offset_along_normal(mut self, delta_mm: f64) -> Self {
        let o = DVec3::from(self.origin_lps) + DVec3::from(self.normal) * delta_mm;
        self.origin_lps = o.to_array();
        self
    }

    /// Maps normalized 2D viewport coordinates `(u_norm, v_norm)` in `[0, 1]` to 3D LPS mm.
    #[inline]
    pub fn norm_uv_to_lps(&self, u_norm: f64, v_norm: f64) -> [f64; 3] {
        let o = DVec3::from(self.origin_lps);
        let u = DVec3::from(self.u_axis) * ((u_norm - 0.5) * self.width_mm);
        let v = DVec3::from(self.v_axis) * ((v_norm - 0.5) * self.height_mm);
        (o + u + v).to_array()
    }

    /// Projects a 3D LPS point onto in-plane millimeter coordinates `(u_mm, v_mm)`.
    #[inline]
    pub fn lps_to_uv_mm(&self, lps: [f64; 3]) -> [f64; 2] {
        let rel = DVec3::from(lps) - DVec3::from(self.origin_lps);
        [
            rel.dot(DVec3::from(self.u_axis)),
            rel.dot(DVec3::from(self.v_axis)),
        ]
    }

    /// Projects a 3D LPS point onto normalized viewport coordinates `(u_norm, v_norm)` in `[0, 1]`.
    #[inline]
    pub fn lps_to_norm_uv(&self, lps: [f64; 3]) -> (f64, f64) {
        let [u_mm, v_mm] = self.lps_to_uv_mm(lps);
        (
            u_mm / self.width_mm.max(1e-6) + 0.5,
            v_mm / self.height_mm.max(1e-6) + 0.5,
        )
    }

    /// Signed perpendicular distance from this plane in millimeters.
    #[inline]
    pub fn signed_distance_mm(&self, lps: [f64; 3]) -> f64 {
        let rel = DVec3::from(lps) - DVec3::from(self.origin_lps);
        rel.dot(DVec3::from(self.normal))
    }

    /// True if `other_normal` is parallel or anti-parallel to this plane's normal.
    #[inline]
    pub fn is_parallel_to_normal(&self, other_normal: [f64; 3]) -> bool {
        DVec3::from(self.normal)
            .dot(DVec3::from(other_normal))
            .abs()
            >= 0.9995
    }

    /// True if this frame matches standard axis-aligned Axial orientation.
    #[inline]
    pub fn is_axis_aligned_axial(&self) -> bool {
        self.normal[2].abs() >= 0.9999 && self.u_axis[0] >= 0.9999 && self.v_axis[1] >= 0.9999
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

#[cfg(test)]
mod tests {
    use super::PlaneFrame;
    use crate::coord::VolumeGeometry;

    #[test]
    fn plane_frame_orthonormal_and_roundtrip() {
        let geom =
            VolumeGeometry::axis_aligned([64, 64, 32], [-63.0, -63.0, -31.0], [2.0, 2.0, 2.0])
                .expect("geom");
        let frame = PlaneFrame::from_euler_deg(&geom, [4.0, -6.0, 2.0], 35.0, -20.0, 15.0)
            .offset_along_normal(10.0);
        let dot_uv = frame.u_axis[0] * frame.v_axis[0]
            + frame.u_axis[1] * frame.v_axis[1]
            + frame.u_axis[2] * frame.v_axis[2];
        assert!(dot_uv.abs() < 1e-12);

        let lps = frame.norm_uv_to_lps(0.32, 0.71);
        assert!(frame.signed_distance_mm(lps).abs() < 1e-10);
        let (un, vn) = frame.lps_to_norm_uv(lps);
        assert!((un - 0.32).abs() < 1e-10);
        assert!((vn - 0.71).abs() < 1e-10);
    }
}
