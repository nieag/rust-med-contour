use serde::{Deserialize, Serialize};

use crate::coord::VolumeGeometry;
use crate::error::{MedError, Result};
use crate::plane::{PlaneFrame, SlicePlane};

/// 3D scalar medical image volume stored in linear `i + j * nx + k * nx * ny` order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageVolume {
    pub geometry: VolumeGeometry,
    pub voxels: Vec<f32>,
    pub modality: String,
    pub series_description: String,
}

impl ImageVolume {
    /// Creates a zero-filled `ImageVolume` or validates an explicit buffer.
    pub fn new(
        geometry: VolumeGeometry,
        voxels: Vec<f32>,
        modality: impl Into<String>,
        series_description: impl Into<String>,
    ) -> Result<Self> {
        geometry.validate()?;
        if voxels.len() != geometry.voxel_count() {
            return Err(MedError::InvalidGeometry(format!(
                "voxel buffer length {} does not match grid count {}",
                voxels.len(),
                geometry.voxel_count()
            )));
        }
        Ok(Self {
            geometry,
            voxels,
            modality: modality.into(),
            series_description: series_description.into(),
        })
    }

    /// Creates a constant-filled volume (e.g. `-1000.0` HU air background).
    pub fn filled(
        geometry: VolumeGeometry,
        fill_value: f32,
        modality: impl Into<String>,
        series_description: impl Into<String>,
    ) -> Result<Self> {
        geometry.validate()?;
        let voxels = vec![fill_value; geometry.voxel_count()];
        Ok(Self {
            geometry,
            voxels,
            modality: modality.into(),
            series_description: series_description.into(),
        })
    }

    /// Reads voxel `(i, j, k)` if in bounds.
    #[inline]
    pub fn get(&self, i: usize, j: usize, k: usize) -> Option<f32> {
        if self.geometry.in_bounds(i, j, k) {
            Some(self.voxels[self.geometry.linear_index(i, j, k)])
        } else {
            None
        }
    }

    /// Writes voxel `(i, j, k)` if in bounds.
    #[inline]
    pub fn set(&mut self, i: usize, j: usize, k: usize, value: f32) -> bool {
        if self.geometry.in_bounds(i, j, k) {
            let idx = self.geometry.linear_index(i, j, k);
            self.voxels[idx] = value;
            true
        } else {
            false
        }
    }

    /// Samples volume intensity at an LPS mm point using trilinear interpolation.
    pub fn sample_trilinear_lps(&self, lps: [f64; 3]) -> Option<f32> {
        let ijk = self.geometry.lps_to_ijk(lps);
        let [nx, ny, nz] = self.geometry.dims;
        if ijk[0] < 0.0
            || ijk[1] < 0.0
            || ijk[2] < 0.0
            || ijk[0] > (nx - 1) as f64
            || ijk[1] > (ny - 1) as f64
            || ijk[2] > (nz - 1) as f64
        {
            return None;
        }
        let i0 = (ijk[0].floor() as usize).min(nx - 1);
        let j0 = (ijk[1].floor() as usize).min(ny - 1);
        let k0 = (ijk[2].floor() as usize).min(nz - 1);
        let i1 = (i0 + 1).min(nx - 1);
        let j1 = (j0 + 1).min(ny - 1);
        let k1 = (k0 + 1).min(nz - 1);

        let fx = (ijk[0] - i0 as f64) as f32;
        let fy = (ijk[1] - j0 as f64) as f32;
        let fz = (ijk[2] - k0 as f64) as f32;

        let c000 = self.get(i0, j0, k0)?;
        let c100 = self.get(i1, j0, k0)?;
        let c010 = self.get(i0, j1, k0)?;
        let c110 = self.get(i1, j1, k0)?;
        let c001 = self.get(i0, j0, k1)?;
        let c101 = self.get(i1, j0, k1)?;
        let c011 = self.get(i0, j1, k1)?;
        let c111 = self.get(i1, j1, k1)?;

        let c00 = c000 * (1.0 - fx) + c100 * fx;
        let c10 = c010 * (1.0 - fx) + c110 * fx;
        let c01 = c001 * (1.0 - fx) + c101 * fx;
        let c11 = c011 * (1.0 - fx) + c111 * fx;

        let c0 = c00 * (1.0 - fy) + c10 * fy;
        let c1 = c01 * (1.0 - fy) + c11 * fy;

        Some(c0 * (1.0 - fz) + c1 * fz)
    }

    /// Extracts a 2D slice `(u_dim, v_dim, row_major_values)` on the given orthogonal plane.
    pub fn extract_slice(
        &self,
        plane: SlicePlane,
        slice_index: usize,
    ) -> Result<(usize, usize, Vec<f32>)> {
        let slice_count = plane.slice_count(self.geometry.dims);
        if slice_index >= slice_count {
            return Err(MedError::OutOfBounds(format!(
                "slice index {slice_index} >= slice count {slice_count} for {plane:?}"
            )));
        }
        let (u_dim, v_dim) = plane.slice_dims(self.geometry.dims);
        let mut out = Vec::with_capacity(u_dim * v_dim);
        for v in 0..v_dim {
            for u in 0..u_dim {
                let [i, j, k] = plane.uv_to_ijk(self.geometry.dims, slice_index, u, v);
                out.push(self.voxels[self.geometry.linear_index(i, j, k)]);
            }
        }
        Ok((u_dim, v_dim, out))
    }

    /// Resamples a 2D slice `(out_w, out_h, row_major_hu)` along an arbitrary `PlaneFrame`.
    pub fn extract_oblique_slice(
        &self,
        frame: &PlaneFrame,
        out_w: usize,
        out_h: usize,
    ) -> Result<(usize, usize, Vec<f32>)> {
        if out_w < 2 || out_h < 2 {
            return Err(MedError::InvalidGeometry(format!(
                "oblique slice size must be >= 2x2, got {out_w}x{out_h}"
            )));
        }
        let tl = self.geometry.lps_to_ijk(frame.norm_uv_to_lps(0.0, 0.0));
        let tr = self.geometry.lps_to_ijk(frame.norm_uv_to_lps(1.0, 0.0));
        let bl = self.geometry.lps_to_ijk(frame.norm_uv_to_lps(0.0, 1.0));

        let inv_w = 1.0 / ((out_w - 1) as f64);
        let inv_h = 1.0 / ((out_h - 1) as f64);
        let du = [
            (tr[0] - tl[0]) * inv_w,
            (tr[1] - tl[1]) * inv_w,
            (tr[2] - tl[2]) * inv_w,
        ];
        let dv = [
            (bl[0] - tl[0]) * inv_h,
            (bl[1] - tl[1]) * inv_h,
            (bl[2] - tl[2]) * inv_h,
        ];

        let [nx, ny, nz] = self.geometry.dims;
        let max_i = (nx - 1) as f64;
        let max_j = (ny - 1) as f64;
        let max_k = (nz - 1) as f64;
        let xy = nx * ny;
        let vox = &self.voxels;

        let mut out = Vec::with_capacity(out_w * out_h);
        for row in 0..out_h {
            let rf = row as f64;
            let row_x = tl[0] + dv[0] * rf;
            let row_y = tl[1] + dv[1] * rf;
            let row_z = tl[2] + dv[2] * rf;
            for col in 0..out_w {
                let cf = col as f64;
                let fx = row_x + du[0] * cf;
                let fy = row_y + du[1] * cf;
                let fz = row_z + du[2] * cf;

                if fx < 0.0 || fy < 0.0 || fz < 0.0 || fx > max_i || fy > max_j || fz > max_k {
                    out.push(-1000.0);
                    continue;
                }

                let i0 = (fx.floor() as usize).min(nx - 1);
                let j0 = (fy.floor() as usize).min(ny - 1);
                let k0 = (fz.floor() as usize).min(nz - 1);
                let i1 = (i0 + 1).min(nx - 1);
                let j1 = (j0 + 1).min(ny - 1);
                let k1 = (k0 + 1).min(nz - 1);

                let tx = (fx - i0 as f64) as f32;
                let ty = (fy - j0 as f64) as f32;
                let tz = (fz - k0 as f64) as f32;

                let base0 = j0 * nx + k0 * xy;
                let base1 = j1 * nx + k0 * xy;
                let base2 = j0 * nx + k1 * xy;
                let base3 = j1 * nx + k1 * xy;

                let c000 = vox[base0 + i0];
                let c100 = vox[base0 + i1];
                let c010 = vox[base1 + i0];
                let c110 = vox[base1 + i1];
                let c001 = vox[base2 + i0];
                let c101 = vox[base2 + i1];
                let c011 = vox[base3 + i0];
                let c111 = vox[base3 + i1];

                let c00 = c000 + (c100 - c000) * tx;
                let c10 = c010 + (c110 - c010) * tx;
                let c01 = c001 + (c101 - c001) * tx;
                let c11 = c011 + (c111 - c011) * tx;

                let c0 = c00 + (c10 - c00) * ty;
                let c1 = c01 + (c11 - c01) * ty;

                out.push(c0 + (c1 - c0) * tz);
            }
        }
        Ok((out_w, out_h, out))
    }

    /// Returns `(min_hu, max_hu)` across all finite voxels.
    pub fn min_max_hu(&self) -> (f32, f32) {
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for &v in &self.voxels {
            if v.is_finite() {
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
        }
        if min_v.is_infinite() {
            (0.0, 0.0)
        } else {
            (min_v, max_v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ImageVolume;
    use crate::coord::VolumeGeometry;
    use crate::plane::{PlaneFrame, SlicePlane};

    #[test]
    fn extract_oblique_slice_samples_tilted_plane() {
        let geom =
            VolumeGeometry::axis_aligned([32, 32, 32], [-31.0, -31.0, -31.0], [2.0, 2.0, 2.0])
                .expect("geom");
        let mut vol = ImageVolume::filled(geom.clone(), -1000.0, "CT", "oblique").expect("vol");
        for k in 0..32 {
            for j in 0..32 {
                for i in 0..32 {
                    let [x, y, z] = geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                    if x * x + y * y + z * z <= 14.0_f64.powi(2) {
                        vol.set(i, j, k, 200.0);
                    }
                }
            }
        }
        let frame = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 35.0, -25.0, 10.0);
        let (w, h, slice) = vol
            .extract_oblique_slice(&frame, 64, 64)
            .expect("oblique slice");
        assert_eq!((w, h), (64, 64));
        let center_val = slice[32 * 64 + 32];
        assert!(
            center_val > 150.0,
            "expected sphere interior > 150 HU, got {center_val}"
        );
        assert!(slice[0] < -900.0);
    }

    #[test]
    fn extract_slice_orientations() {
        let geom = VolumeGeometry::axis_aligned([4, 5, 6], [0.0, 0.0, 0.0], [1.0, 1.0, 1.0])
            .expect("valid geom");
        let mut vol = ImageVolume::filled(geom, 0.0, "CT", "test").expect("vol");
        vol.set(1, 2, 5, 123.0);

        let (ax_w, ax_h, ax) = vol.extract_slice(SlicePlane::Axial, 5).expect("axial");
        assert_eq!((ax_w, ax_h), (4, 5));
        assert_eq!(ax[2 * ax_w + 1], 123.0);

        let (cor_w, cor_h, cor) = vol.extract_slice(SlicePlane::Coronal, 2).expect("coronal");
        assert_eq!((cor_w, cor_h), (4, 6));
        assert_eq!(cor[1], 123.0);

        let (sag_w, sag_h, sag) = vol
            .extract_slice(SlicePlane::Sagittal, 1)
            .expect("sagittal");
        assert_eq!((sag_w, sag_h), (5, 6));
        assert_eq!(sag[2], 123.0);
    }
}
