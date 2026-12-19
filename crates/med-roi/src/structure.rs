use std::sync::Arc;

use med_core::{ImageVolume, MedError, PlaneFrame, Result, SlicePlane, VolumeGeometry};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::contour::ContourSet;
use crate::convert::{
    MeshSliceBvh, ObliqueSlabCsgInput, SdfDebugSnapshot, SlabShape2D, SparseSdfGrid,
    build_mesh_slice_bvh, mesh_to_contour, mesh_to_voxel, slice_mesh_on_plane_frame_with_bvh,
};
use crate::mesh::TriangleMesh;
use crate::spline::resolve_spline_edit_2d;
use crate::types::{BooleanOp, RoiId, RoiKind, RoiMetadata, RoiMetrics};
use crate::voxel::VoxelMask;

mod arc_serde {
    use super::{Arc, Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer, T: Serialize>(
        val: &Arc<T>,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        val.as_ref().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
        deserializer: D,
    ) -> std::result::Result<Arc<T>, D::Error> {
        T::deserialize(deserializer).map(Arc::new)
    }
}

/// Performance counters tracking canonical SDF edits and lazy 3D mesh builds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoiPerfStats {
    pub sdf_edits: usize,
    pub mesh_rebuilds: usize,
    pub sdf_active_bricks: usize,
    pub sdf_solid_bricks: usize,
}

/// Authoritative geometry representation stored inside each `RoiStructure`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RoiGeometry {
    Sdf(#[serde(with = "arc_serde")] Arc<SparseSdfGrid>),
    MeshNative(#[serde(with = "arc_serde")] Arc<TriangleMesh>),
}

/// Single-master ROI storing either a canonical `SparseSdfGrid` or a `MeshNative` exception.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoiStructure {
    pub id: RoiId,
    pub metadata: RoiMetadata,
    pub generation: u64,
    geometry: RoiGeometry,
    #[serde(skip)]
    cached_mesh: Option<(u64, Arc<TriangleMesh>)>,
    #[serde(skip)]
    slice_bvh: Option<(u64, Arc<MeshSliceBvh>)>,
    #[serde(skip)]
    cached_metrics: Option<(u64, bool, RoiMetrics)>,
    #[serde(skip)]
    sdf_edits: usize,
    #[serde(skip)]
    mesh_rebuilds: usize,
}

impl RoiStructure {
    /// Creates an empty ROI with the requested `RoiKind`.
    pub fn new_empty(id: RoiId, metadata: RoiMetadata, kind: RoiKind) -> Self {
        let geometry = match kind {
            RoiKind::Sdf => RoiGeometry::Sdf(Arc::new(SparseSdfGrid::empty())),
            RoiKind::MeshNative => RoiGeometry::MeshNative(Arc::new(TriangleMesh::default())),
        };
        Self {
            id,
            metadata,
            generation: 1,
            geometry,
            cached_mesh: None,
            slice_bvh: None,
            cached_metrics: None,
            sdf_edits: 0,
            mesh_rebuilds: 0,
        }
    }

    /// Creates an SDF-master ROI directly from a `SparseSdfGrid`.
    pub fn from_sdf(id: RoiId, metadata: RoiMetadata, grid: SparseSdfGrid) -> Self {
        Self {
            id,
            metadata,
            generation: 1,
            geometry: RoiGeometry::Sdf(Arc::new(grid)),
            cached_mesh: None,
            slice_bvh: None,
            cached_metrics: None,
            sdf_edits: 0,
            mesh_rebuilds: 0,
        }
    }

    /// Creates a mesh-native ROI exception (for CAD implants or zero-thickness membranes).
    pub fn from_mesh_native(id: RoiId, metadata: RoiMetadata, mesh: TriangleMesh) -> Self {
        let bvh = Arc::new(build_mesh_slice_bvh(&mesh));
        let arc_mesh = Arc::new(mesh);
        Self {
            id,
            metadata,
            generation: 1,
            geometry: RoiGeometry::MeshNative(arc_mesh),
            cached_mesh: None,
            slice_bvh: Some((1, bvh)),
            cached_metrics: None,
            sdf_edits: 0,
            mesh_rebuilds: 0,
        }
    }

    /// Imports an external I/O `VoxelMask` into a canonical `SparseSdfGrid` ROI.
    pub fn from_voxel_mask(id: RoiId, metadata: RoiMetadata, mask: &VoxelMask) -> Result<Self> {
        let grid = SparseSdfGrid::from_voxel_mask(mask)?;
        Ok(Self::from_sdf(id, metadata, grid))
    }

    /// Imports external RTSTRUCT `ContourSet` loops into a canonical `SparseSdfGrid` ROI.
    pub fn from_contours(
        id: RoiId,
        metadata: RoiMetadata,
        contours: &ContourSet,
        geom: &VolumeGeometry,
    ) -> Result<Self> {
        let grid = SparseSdfGrid::from_contours(contours, geom)?;
        Ok(Self::from_sdf(id, metadata, grid))
    }

    /// Returns whether this ROI uses `Sdf` or `MeshNative`.
    pub fn kind(&self) -> RoiKind {
        match &self.geometry {
            RoiGeometry::Sdf(_) => RoiKind::Sdf,
            RoiGeometry::MeshNative(_) => RoiKind::MeshNative,
        }
    }

    /// Borrowed reference to the canonical `SparseSdfGrid` when `RoiKind::Sdf`.
    pub fn sdf(&self) -> Option<&SparseSdfGrid> {
        match &self.geometry {
            RoiGeometry::Sdf(grid) => Some(grid.as_ref()),
            RoiGeometry::MeshNative(_) => None,
        }
    }

    /// True if the derived 3D triangle mesh is synchronized with the canonical SDF (or mesh-native).
    pub fn is_mesh_fresh(&self) -> bool {
        match &self.geometry {
            RoiGeometry::Sdf(grid) => {
                grid.is_mesh_fresh()
                    && (grid.is_empty()
                        || self
                            .cached_mesh
                            .as_ref()
                            .is_some_and(|(cached_gen, _)| *cached_gen == self.generation))
            }
            RoiGeometry::MeshNative(_) => true,
        }
    }

    /// Returns performance telemetry for edits, lazy meshes, and octree brick allocation.
    pub fn perf_stats(&self) -> RoiPerfStats {
        let (sdf_active_bricks, sdf_solid_bricks) = match &self.geometry {
            RoiGeometry::Sdf(grid) => {
                let c = grid.brick_counts();
                (c.narrow_band_bricks, c.solid_inside_bricks)
            }
            RoiGeometry::MeshNative(_) => (0, 0),
        };
        RoiPerfStats {
            sdf_edits: self.sdf_edits,
            mesh_rebuilds: self.mesh_rebuilds,
            sdf_active_bricks,
            sdf_solid_bricks,
        }
    }

    /// Clears derived Dual Contouring caches and BVHs before storing compact undo snapshots.
    pub fn strip_transient_caches(&mut self) {
        self.cached_mesh = None;
        self.slice_bvh = None;
        self.cached_metrics = None;
        if let RoiGeometry::Sdf(ref mut arc_grid) = self.geometry
            && arc_grid.has_mesh_cache()
        {
            Arc::make_mut(arc_grid).strip_transient_caches();
        }
    }

    /// Lazily updates dirty Dual Contouring bricks if stale and returns the 3D surface mesh.
    pub fn ensure_mesh(&mut self) -> &TriangleMesh {
        if let RoiGeometry::Sdf(ref mut arc_grid) = self.geometry {
            let up_to_date = arc_grid.is_mesh_fresh()
                && self
                    .cached_mesh
                    .as_ref()
                    .is_some_and(|(cached_gen, _)| *cached_gen == self.generation);
            if !up_to_date {
                let mesh = Arc::make_mut(arc_grid).ensure_surface_mesh();
                self.mesh_rebuilds += 1;
                self.cached_mesh = Some((self.generation, Arc::new(mesh)));
                self.cached_metrics = None;
            }
        }
        static EMPTY: TriangleMesh = TriangleMesh {
            positions: Vec::new(),
            normals: Vec::new(),
            indices: Vec::new(),
        };
        match &self.geometry {
            RoiGeometry::MeshNative(mesh) => mesh.as_ref(),
            RoiGeometry::Sdf(_) => self
                .cached_mesh
                .as_ref()
                .map_or(&EMPTY, |(_, mesh)| mesh.as_ref()),
        }
    }

    /// Slices the ROI cleanly along any orthogonal or oblique `PlaneFrame` at `iso_mm` (`0.0` primary, `!= 0.0` live margin preview).
    pub fn slice_on_plane_frame(&self, frame: &PlaneFrame, iso_mm: f32) -> Vec<Vec<[f64; 3]>> {
        match &self.geometry {
            RoiGeometry::Sdf(grid) => grid.slice_contours_on_plane_frame(frame, iso_mm),
            RoiGeometry::MeshNative(mesh) => {
                if iso_mm.abs() > 1e-4 || mesh.is_empty() {
                    return Vec::new();
                }
                if let Some((_, ref bvh)) = self.slice_bvh {
                    slice_mesh_on_plane_frame_with_bvh(mesh, bvh, frame)
                } else {
                    let bvh = build_mesh_slice_bvh(mesh);
                    slice_mesh_on_plane_frame_with_bvh(mesh, &bvh, frame)
                }
            }
        }
    }

    /// Rasterizes transparent fill overlay on an orthogonal MPR slice directly from the canonical SDF.
    pub fn rasterize_orthogonal_fill_rgba(
        &self,
        geom: &VolumeGeometry,
        plane: SlicePlane,
        slice_index: usize,
        overlay_rgba: &mut [u8],
    ) {
        let alpha = self.metadata.opacity.clamp(0.05, 0.90);
        match &self.geometry {
            RoiGeometry::Sdf(grid) => grid.rasterize_orthogonal_fill_rgba(
                geom,
                plane,
                slice_index,
                self.metadata.color,
                alpha,
                overlay_rgba,
            ),
            RoiGeometry::MeshNative(mesh) => {
                if let Ok(mask) = mesh_to_voxel(mesh, geom) {
                    let (u_dim, v_dim) = plane.slice_dims(geom.dims);
                    if overlay_rgba.len() == u_dim * v_dim * 4 {
                        for v in 0..v_dim {
                            for u in 0..u_dim {
                                let [i, j, k] = plane.uv_to_ijk(geom.dims, slice_index, u, v);
                                if mask.get(i, j, k) {
                                    blend_px(
                                        overlay_rgba,
                                        v * u_dim + u,
                                        self.metadata.color,
                                        alpha,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Rasterizes transparent fill overlay on an oblique `PlaneFrame` directly from the canonical SDF.
    pub fn rasterize_oblique_fill_rgba(
        &self,
        frame: &PlaneFrame,
        u_dim: usize,
        v_dim: usize,
        overlay_rgba: &mut [u8],
    ) {
        let alpha = self.metadata.opacity.clamp(0.05, 0.90);
        if let RoiGeometry::Sdf(grid) = &self.geometry {
            grid.rasterize_plane_fill_rgba(
                frame,
                u_dim,
                v_dim,
                self.metadata.color,
                alpha,
                overlay_rgba,
            );
        }
    }

    fn bump(&mut self) {
        self.generation += 1;
        self.cached_mesh = None;
        self.slice_bvh = None;
        self.cached_metrics = None;
        self.sdf_edits += 1;
    }

    fn sdf_mut(&mut self) -> Result<&mut SparseSdfGrid> {
        match &mut self.geometry {
            RoiGeometry::Sdf(arc_grid) => Ok(Arc::make_mut(arc_grid)),
            RoiGeometry::MeshNative(_) => Err(MedError::InvalidRoi(format!(
                "ROI '{}' is MeshNative and cannot be sculpted as an SDF",
                self.metadata.name
            ))),
        }
    }

    /// Applies an oblique/orthogonal brush capsule in `slice_lock` (planar slab) or 3D Z-falloff (spherical capsule) mode.
    pub fn apply_brush_on_frame(
        &mut self,
        frame: &PlaneFrame,
        a_lps: [f64; 3],
        b_lps: [f64; 3],
        radius_mm: f64,
        erase: bool,
        slice_lock: bool,
    ) -> Result<()> {
        if radius_mm <= 0.1 {
            return Ok(());
        }
        let grid = self.sdf_mut()?;
        if slice_lock {
            let a_uv = frame.lps_to_uv_mm(a_lps);
            let b_uv = frame.lps_to_uv_mm(b_lps);
            let half_thickness_mm = (0.5 * frame.slice_step_mm).clamp(0.35, 3.0);
            let input = ObliqueSlabCsgInput {
                frame,
                shape: SlabShape2D::Capsule {
                    a_uv,
                    b_uv,
                    radius_mm,
                },
                half_thickness_mm,
                erase,
            };
            grid.apply_slab_csg(&input);
        } else {
            grid.apply_sphere_capsule_3d(a_lps, b_lps, radius_mm, erase);
        }
        self.bump();
        Ok(())
    }

    /// Extrudes a closed planar polygon on `frame` into the canonical SDF slab CSG.
    pub fn apply_polygon_on_frame(
        &mut self,
        frame: &PlaneFrame,
        points_lps: &[[f64; 3]],
        erase: bool,
    ) -> Result<()> {
        if points_lps.len() < 3 {
            return Err(MedError::InvalidRoi(
                "polygon requires at least 3 vertices".to_string(),
            ));
        }
        let pts_uv: Vec<[f64; 2]> = points_lps.iter().map(|&p| frame.lps_to_uv_mm(p)).collect();
        let half_thickness_mm = (0.5 * frame.slice_step_mm).clamp(0.35, 3.0);
        let grid = self.sdf_mut()?;
        let input = ObliqueSlabCsgInput {
            frame,
            shape: SlabShape2D::Polygon(&pts_uv),
            half_thickness_mm,
            erase,
        };
        grid.apply_slab_csg(&input);
        self.bump();
        Ok(())
    }

    /// Resolves and applies interactive open/closed Catmull-Rom spline editing directly against the sliced SDF contour.
    pub fn apply_spline_on_frame(
        &mut self,
        frame: &PlaneFrame,
        control_points_lps: &[[f64; 3]],
    ) -> Result<()> {
        if matches!(self.geometry, RoiGeometry::MeshNative(_)) {
            return Err(MedError::InvalidRoi(format!(
                "ROI '{}' is MeshNative and cannot apply SDF spline edit",
                self.metadata.name
            )));
        }
        let existing_loops_uv: Vec<Vec<[f64; 2]>> = self
            .slice_on_plane_frame(frame, 0.0)
            .into_iter()
            .filter(|pts| pts.len() >= 3)
            .map(|pts| pts.into_iter().map(|p| frame.lps_to_uv_mm(p)).collect())
            .collect();
        let ctrl_uv: Vec<[f64; 2]> = control_points_lps
            .iter()
            .map(|&p| frame.lps_to_uv_mm(p))
            .collect();
        let Some(edit_op) = resolve_spline_edit_2d(&existing_loops_uv, &ctrl_uv) else {
            return Ok(());
        };
        let half_thickness_mm = (0.5 * frame.slice_step_mm).clamp(0.35, 3.0);
        let grid = self.sdf_mut()?;
        let input = ObliqueSlabCsgInput {
            frame,
            shape: SlabShape2D::Polygon(&edit_op.polygon_uv),
            half_thickness_mm,
            erase: edit_op.erase,
        };
        grid.apply_slab_csg(&input);
        self.bump();
        Ok(())
    }

    /// Applies 3D spherical push/carve nudge directly in sparse SDF bricks.
    pub fn apply_nudge_3d(
        &mut self,
        a_lps: [f64; 3],
        b_lps: [f64; 3],
        radius_mm: f64,
        erase_override: Option<bool>,
    ) -> Result<()> {
        if radius_mm <= 0.1 {
            return Ok(());
        }
        let grid = self.sdf_mut()?;
        grid.apply_nudge_3d(a_lps, b_lps, radius_mm, erase_override);
        self.bump();
        Ok(())
    }

    /// Applies smooth directional 3D SDF warp/deformation around `center_lps` along `delta_lps`.
    pub fn apply_deform_3d(
        &mut self,
        center_lps: [f64; 3],
        radius_mm: f64,
        delta_lps: [f64; 3],
    ) -> Result<()> {
        let grid = self.sdf_mut()?;
        grid.apply_deform_3d(center_lps, radius_mm, delta_lps);
        self.bump();
        Ok(())
    }

    /// Applies radial cosine displacement directly to narrow-band SDF values in 3D LPS space.
    pub fn apply_sculpt_3d(
        &mut self,
        center_lps: [f64; 3],
        radius_mm: f64,
        displacement_mm: f64,
    ) -> Result<()> {
        let grid = self.sdf_mut()?;
        grid.apply_sculpt_3d(center_lps, radius_mm, displacement_mm);
        self.bump();
        Ok(())
    }

    /// Expands (`> 0`) or erodes (`< 0`) the ROI isotropically in millimeters.
    pub fn apply_margin_mm(&mut self, margin_mm: f64) -> Result<()> {
        let grid = self.sdf_mut()?;
        grid.apply_margin_mm(margin_mm);
        self.bump();
        Ok(())
    }

    /// Combines this ROI with `other` using continuous sparse octree CSG.
    pub fn apply_boolean_with(&mut self, other: &RoiStructure, op: BooleanOp) -> Result<()> {
        if matches!(self.geometry, RoiGeometry::MeshNative(_)) {
            return Err(MedError::InvalidRoi(format!(
                "ROI '{}' is MeshNative and cannot be boolean target",
                self.metadata.name
            )));
        }
        let other_sdf_owned: SparseSdfGrid;
        let other_sdf: &SparseSdfGrid = match &other.geometry {
            RoiGeometry::Sdf(g) => g.as_ref(),
            RoiGeometry::MeshNative(m) => {
                other_sdf_owned = SparseSdfGrid::from_mesh(m);
                &other_sdf_owned
            }
        };
        let next = match &self.geometry {
            RoiGeometry::Sdf(self_grid) => self_grid.boolean_with(other_sdf, op),
            RoiGeometry::MeshNative(_) => unreachable!(),
        };
        self.geometry = RoiGeometry::Sdf(Arc::new(next));
        self.bump();
        Ok(())
    }

    /// Applies volume-preserving mean-curvature flow smoothing directly to the canonical SDF.
    pub fn apply_curvature_smooth(&mut self, iterations: usize) -> Result<()> {
        let grid = self.sdf_mut()?;
        grid.apply_curvature_smooth(iterations);
        self.bump();
        Ok(())
    }

    /// Replaces the ROI's SDF directly from an HU interval threshold on `vol`.
    pub fn replace_with_threshold(
        &mut self,
        vol: &ImageVolume,
        min_hu: f32,
        max_hu: f32,
        bounds_lps: Option<([f64; 3], [f64; 3])>,
    ) -> Result<()> {
        let next = SparseSdfGrid::from_threshold(vol, min_hu, max_hu, bounds_lps)?;
        self.geometry = RoiGeometry::Sdf(Arc::new(next));
        self.bump();
        Ok(())
    }

    /// Finalizes a stroke on release by pruning far-field bricks and coarsening smooth walls.
    pub fn finish_stroke(&mut self) -> bool {
        let compacted = match &mut self.geometry {
            RoiGeometry::Sdf(arc_grid) => Arc::make_mut(arc_grid).prune_and_coarsen(),
            RoiGeometry::MeshNative(_) => false,
        };
        if compacted {
            self.cached_mesh = None;
            self.cached_metrics = None;
            self.generation += 1;
        }
        compacted
    }

    /// Returns a 2D/3D inspectable octree brick & normal debug snapshot when `RoiKind::Sdf`.
    pub fn sdf_debug_snapshot(&self) -> Option<SdfDebugSnapshot> {
        self.sdf().map(|g| g.debug_snapshot())
    }

    fn compute_metrics(&self) -> RoiMetrics {
        match &self.geometry {
            RoiGeometry::Sdf(grid) => {
                let counts = grid.brick_counts();
                let volume_cc = grid.volume_cc();
                let (triangle_count, surface_area_cm2) = if grid.is_mesh_fresh() {
                    let (_, tris, area) = grid.cached_metrics();
                    (tris, area)
                } else if let Some((_, ref mesh)) = self.cached_mesh {
                    (mesh.triangle_count(), mesh.surface_area_cm2())
                } else {
                    (0, 0.0)
                };
                RoiMetrics {
                    volume_cc,
                    surface_area_cm2,
                    triangle_count,
                    narrow_band_bricks: counts.narrow_band_bricks,
                    solid_inside_bricks: counts.solid_inside_bricks,
                }
            }
            RoiGeometry::MeshNative(mesh) => RoiMetrics {
                volume_cc: mesh.signed_volume_cc(),
                surface_area_cm2: mesh.surface_area_cm2(),
                triangle_count: mesh.triangle_count(),
                narrow_band_bricks: 0,
                solid_inside_bricks: 0,
            },
        }
    }

    /// Returns quantitative metrics directly from cache when fresh, otherwise computes from SDF bricks.
    pub fn metrics(&self) -> RoiMetrics {
        let fresh = self.is_mesh_fresh();
        if let Some((cached_gen, cached_fresh, m)) = self.cached_metrics
            && cached_gen == self.generation
            && cached_fresh == fresh
        {
            return m;
        }
        self.compute_metrics()
    }

    /// Computes and caches quantitative metrics keyed by `(generation, is_mesh_fresh)`.
    pub fn ensure_metrics(&mut self) -> RoiMetrics {
        let fresh = self.is_mesh_fresh();
        if let Some((cached_gen, cached_fresh, m)) = self.cached_metrics
            && cached_gen == self.generation
            && cached_fresh == fresh
        {
            return m;
        }
        let m = self.compute_metrics();
        self.cached_metrics = Some((self.generation, fresh, m));
        m
    }

    /// Exports this ROI to axial DICOM RTSTRUCT contours strictly at the I/O boundary.
    pub fn export_to_contours(&self, target_geom: &VolumeGeometry) -> Result<ContourSet> {
        match &self.geometry {
            RoiGeometry::Sdf(grid) => grid.to_contours(target_geom),
            RoiGeometry::MeshNative(mesh) => mesh_to_contour(mesh, target_geom),
        }
    }

    /// Exports this ROI onto a target DICOM/NIfTI voxel grid strictly at the I/O boundary.
    pub fn export_to_voxel_mask(&self, target_geom: &VolumeGeometry) -> Result<VoxelMask> {
        match &self.geometry {
            RoiGeometry::Sdf(grid) => grid.to_voxel_mask(target_geom),
            RoiGeometry::MeshNative(mesh) => mesh_to_voxel(mesh, target_geom),
        }
    }
}

#[inline]
fn blend_px(overlay_rgba: &mut [u8], px_idx: usize, color: [u8; 4], alpha: f32) {
    let base = px_idx * 4;
    let dst_a = overlay_rgba[base + 3] as f32 / 255.0;
    let out_a = alpha + dst_a * (1.0 - alpha);
    if out_a > 1e-4 {
        for c in 0..3 {
            let src_c = color[c] as f32 / 255.0;
            let dst_c = overlay_rgba[base + c] as f32 / 255.0;
            let blended = (src_c * alpha + dst_c * dst_a * (1.0 - alpha)) / out_a;
            overlay_rgba[base + c] = (blended * 255.0).round() as u8;
        }
        overlay_rgba[base + 3] = (out_a * 255.0).round() as u8;
    }
}
