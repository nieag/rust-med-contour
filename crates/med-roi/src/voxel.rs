use serde::{Deserialize, Serialize};

use med_core::{Result, VolumeGeometry};

/// Bit-packed 3D binary segmentation mask at the DICOM/NIfTI I/O boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoxelMask {
    pub geometry: VolumeGeometry,
    pub bits: Vec<u64>,
}

impl VoxelMask {
    /// Creates an empty mask for `geometry`.
    pub fn new_empty(geometry: VolumeGeometry) -> Result<Self> {
        geometry.validate()?;
        let total = geometry.voxel_count();
        let words = total.div_ceil(64);
        Ok(Self {
            geometry,
            bits: vec![0u64; words],
        })
    }

    /// Mask grid dimensions `[nx, ny, nz]`.
    #[inline]
    pub fn dims(&self) -> [usize; 3] {
        self.geometry.dims
    }

    /// Reference to this mask's physical `VolumeGeometry`.
    #[inline]
    pub fn geometry(&self) -> &VolumeGeometry {
        &self.geometry
    }

    #[inline]
    fn linear_index(&self, i: usize, j: usize, k: usize) -> usize {
        self.geometry.linear_index(i, j, k)
    }

    /// Reads voxel `(i, j, k)`. Returns `false` if out of bounds.
    #[inline]
    pub fn get(&self, i: usize, j: usize, k: usize) -> bool {
        let dims = self.geometry.dims;
        if i >= dims[0] || j >= dims[1] || k >= dims[2] {
            return false;
        }
        let idx = self.linear_index(i, j, k);
        (self.bits[idx >> 6] >> (idx & 63)) & 1 == 1
    }

    /// Sets voxel `(i, j, k)` if in bounds.
    #[inline]
    pub fn set(&mut self, i: usize, j: usize, k: usize, value: bool) {
        let dims = self.geometry.dims;
        if i >= dims[0] || j >= dims[1] || k >= dims[2] {
            return;
        }
        let idx = self.linear_index(i, j, k);
        let word = idx >> 6;
        let bit = 1u64 << (idx & 63);
        if value {
            self.bits[word] |= bit;
        } else {
            self.bits[word] &= !bit;
        }
    }

    fn sample_trilinear_lps(&self, lps: [f64; 3]) -> f64 {
        let [fx, fy, fz] = self.geometry.lps_to_ijk(lps);
        let [nx, ny, nz] = self.geometry.dims;
        if fx < -1.0
            || fy < -1.0
            || fz < -1.0
            || fx >= nx as f64
            || fy >= ny as f64
            || fz >= nz as f64
        {
            return 0.0;
        }
        let i0 = fx.floor() as isize;
        let j0 = fy.floor() as isize;
        let k0 = fz.floor() as isize;
        let tx = fx - i0 as f64;
        let ty = fy - j0 as f64;
        let tz = fz - k0 as f64;

        let sample_at = |ii: isize, jj: isize, kk: isize| -> f64 {
            if ii < 0 || jj < 0 || kk < 0 {
                0.0
            } else if self.get(ii as usize, jj as usize, kk as usize) {
                1.0
            } else {
                0.0
            }
        };

        let c000 = sample_at(i0, j0, k0);
        let c100 = sample_at(i0 + 1, j0, k0);
        let c010 = sample_at(i0, j0 + 1, k0);
        let c110 = sample_at(i0 + 1, j0 + 1, k0);
        let c001 = sample_at(i0, j0, k0 + 1);
        let c101 = sample_at(i0 + 1, j0, k0 + 1);
        let c011 = sample_at(i0, j0 + 1, k0 + 1);
        let c111 = sample_at(i0 + 1, j0 + 1, k0 + 1);

        let c00 = c000 * (1.0 - tx) + c100 * tx;
        let c10 = c010 * (1.0 - tx) + c110 * tx;
        let c01 = c001 * (1.0 - tx) + c101 * tx;
        let c11 = c011 * (1.0 - tx) + c111 * tx;

        let c0 = c00 * (1.0 - ty) + c10 * ty;
        let c1 = c01 * (1.0 - ty) + c11 * ty;

        c0 * (1.0 - tz) + c1 * tz
    }

    /// Total number of active voxels.
    pub fn count_ones(&self) -> usize {
        self.bits.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// Volume in cubic centimeters (ml) using this mask's own voxel spacing.
    pub fn volume_cc(&self) -> f64 {
        self.count_ones() as f64 * self.geometry.voxel_volume_cc()
    }

    /// Tight IJK bounding box `(min_ijk, max_ijk)` inclusive, or `None` if empty.
    pub fn bounding_box_ijk(&self) -> Option<([usize; 3], [usize; 3])> {
        let [nx, ny, nz] = self.geometry.dims;
        let mut min_pt = [usize::MAX; 3];
        let mut max_pt = [0usize; 3];
        let mut found = false;
        for k in 0..nz {
            for j in 0..ny {
                for i in 0..nx {
                    if self.get(i, j, k) {
                        found = true;
                        min_pt[0] = min_pt[0].min(i);
                        min_pt[1] = min_pt[1].min(j);
                        min_pt[2] = min_pt[2].min(k);
                        max_pt[0] = max_pt[0].max(i);
                        max_pt[1] = max_pt[1].max(j);
                        max_pt[2] = max_pt[2].max(k);
                    }
                }
            }
        }
        if found { Some((min_pt, max_pt)) } else { None }
    }

    /// Resamples this mask into `target` geometry using trilinear occupancy interpolation.
    pub fn resample_to(&self, target: &VolumeGeometry) -> Result<Self> {
        if self.geometry == *target {
            return Ok(self.clone());
        }
        let mut out = Self::new_empty(target.clone())?;
        let Some((bmin, bmax)) = self.bounding_box_ijk() else {
            return Ok(out);
        };

        let lo_ijk = [
            bmin[0] as f64 - 1.0,
            bmin[1] as f64 - 1.0,
            bmin[2] as f64 - 1.0,
        ];
        let hi_ijk = [
            bmax[0] as f64 + 1.0,
            bmax[1] as f64 + 1.0,
            bmax[2] as f64 + 1.0,
        ];

        let mut t_min = [f64::INFINITY; 3];
        let mut t_max = [f64::NEG_INFINITY; 3];
        for &ci in &[lo_ijk[0], hi_ijk[0]] {
            for &cj in &[lo_ijk[1], hi_ijk[1]] {
                for &ck in &[lo_ijk[2], hi_ijk[2]] {
                    let lps = self.geometry.ijk_to_lps([ci, cj, ck]);
                    let t_ijk = target.lps_to_ijk(lps);
                    for axis in 0..3 {
                        t_min[axis] = t_min[axis].min(t_ijk[axis]);
                        t_max[axis] = t_max[axis].max(t_ijk[axis]);
                    }
                }
            }
        }

        let [tnx, tny, tnz] = target.dims;
        let i_lo = (t_min[0].floor() as isize).max(0) as usize;
        let i_hi = (t_max[0].ceil() as isize).min(tnx as isize - 1);
        let j_lo = (t_min[1].floor() as isize).max(0) as usize;
        let j_hi = (t_max[1].ceil() as isize).min(tny as isize - 1);
        let k_lo = (t_min[2].floor() as isize).max(0) as usize;
        let k_hi = (t_max[2].ceil() as isize).min(tnz as isize - 1);
        if i_hi < i_lo as isize || j_hi < j_lo as isize || k_hi < k_lo as isize {
            return Ok(out);
        }

        for k in k_lo..=(k_hi as usize) {
            for j in j_lo..=(j_hi as usize) {
                for i in i_lo..=(i_hi as usize) {
                    let lps = target.ijk_to_lps([i as f64, j as f64, k as f64]);
                    if self.sample_trilinear_lps(lps) >= 0.5 {
                        out.set(i, j, k, true);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Dice similarity coefficient `2 |A ∩ B| / (|A| + |B|)`. Returns `1.0` if both masks are empty.
    pub fn dice(&self, other: &Self) -> f64 {
        if self.geometry != other.geometry {
            return match other.resample_to(&self.geometry) {
                Ok(aligned) => self.dice(&aligned),
                Err(_) => 0.0,
            };
        }
        let a_count = self.count_ones();
        let b_count = other.count_ones();
        if a_count + b_count == 0 {
            return 1.0;
        }
        let inter: usize = self
            .bits
            .iter()
            .zip(other.bits.iter())
            .map(|(&a, &b)| (a & b).count_ones() as usize)
            .sum();
        (2.0 * inter as f64) / ((a_count + b_count) as f64)
    }
}
