use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Closed planar polygon defined in DICOM Patient LPS coordinates (mm).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContourPolygon {
    pub points_lps: Vec<[f64; 3]>,
}

impl ContourPolygon {
    pub fn new(points_lps: Vec<[f64; 3]>) -> Self {
        Self { points_lps }
    }

    /// Signed planar polygon area in square millimeters using XY projection (positive = CCW).
    pub fn signed_area_mm2_axial(&self) -> f64 {
        if self.points_lps.len() < 3 {
            return 0.0;
        }
        let mut sum = 0.0;
        let n = self.points_lps.len();
        for i in 0..n {
            let p0 = self.points_lps[i];
            let p1 = self.points_lps[(i + 1) % n];
            sum += p0[0] * p1[1] - p1[0] * p0[1];
        }
        sum * 0.5
    }

    /// Unsigned planar polygon area in square millimeters using XY projection (axial plane).
    pub fn area_mm2_axial(&self) -> f64 {
        self.signed_area_mm2_axial().abs()
    }

    /// Ensures counter-clockwise winding in the axial XY plane.
    pub fn ensure_ccw(&mut self) {
        if self.signed_area_mm2_axial() < 0.0 {
            self.points_lps.reverse();
        }
    }
}

/// Slice-indexed collection of axial closed planar contour loops at the DICOM I/O boundary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContourSet {
    pub slices: BTreeMap<i32, Vec<ContourPolygon>>,
}

impl ContourSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a closed polygon to axial slice `slice_k` (requires at least 3 vertices).
    pub fn add_polygon(&mut self, slice_k: i32, mut polygon: ContourPolygon) {
        if polygon.points_lps.len() >= 3 {
            polygon.ensure_ccw();
            self.slices.entry(slice_k).or_default().push(polygon);
        }
    }

    /// Number of populated slices.
    pub fn slice_count(&self) -> usize {
        self.slices.values().filter(|v| !v.is_empty()).count()
    }

    /// Total vertices across all slices and polygons.
    pub fn total_vertices(&self) -> usize {
        self.slices
            .values()
            .flat_map(|v| v.iter())
            .map(|p| p.points_lps.len())
            .sum()
    }
}
