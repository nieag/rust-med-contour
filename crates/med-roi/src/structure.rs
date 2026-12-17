use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use med_core::{MedError, PlaneFrame, Result, SlicePlane, VolumeGeometry};

use crate::contour::{ContourBrushStroke, ContourPolygon, ContourSet, ObliqueBrushStroke};
use crate::convert::{
    MeshSliceBvh, ObliqueSlabCsgInput, SdfDebugSnapshot, SdfGridCache, SlabShape2D,
    apply_oblique_slab_csg_cached, apply_oblique_slab_csg_from_contour, apply_sdf_boolean_op,
    apply_sdf_curvature_smooth, apply_sdf_margin_mm, apply_sdf_sphere_nudge_3d,
    build_mesh_slice_bvh, contour_to_mesh, contour_to_voxel, mesh_to_contour, mesh_to_voxel,
    slice_mesh_on_plane_frame_with_bvh, voxel_to_contour, voxel_to_mesh,
};
use crate::mesh::TriangleMesh;
use crate::spline::resolve_spline_edit_2d;
use crate::types::{
    BooleanOp, CacheStatus, ConversionEvent, RepresentationKind, RoiId, RoiMetadata, RoiMetrics,
};
use crate::voxel::VoxelMask;

/// Performance counters tracking incremental SDF cache reuse on an ROI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoiPerfStats {
    pub sdf_cache_hits: usize,
    pub sdf_cache_rebuilds: usize,
    #[serde(default)]
    pub sdf_active_bricks: usize,
    #[serde(default)]
    pub sdf_solid_bricks: usize,
}

#[derive(Debug, Clone)]
struct CachedRep<T> {
    generation: u64,
    data: Arc<T>,
}

impl<T: Serialize> Serialize for CachedRep<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a, U> {
            generation: u64,
            data: &'a U,
        }
        Wire {
            generation: self.generation,
            data: self.data.as_ref(),
        }
        .serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for CachedRep<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire<U> {
            generation: u64,
            data: U,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            generation: wire.generation,
            data: Arc::new(wire.data),
        })
    }
}

/// Multi-backend ROI structure maintaining one authoritative representation (`Voxel`, `Contour`,
/// or `Mesh`) and lazily derived caches for the other two backends.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoiStructure {
    pub id: RoiId,
    pub metadata: RoiMetadata,
    pub authoritative: RepresentationKind,
    pub generation: u64,
    voxel: Option<CachedRep<VoxelMask>>,
    contour: Option<CachedRep<ContourSet>>,
    mesh: Option<CachedRep<TriangleMesh>>,
    #[serde(skip)]
    sdf_cache: Option<CachedRep<SdfGridCache>>,
    #[serde(skip)]
    slice_bvh: Option<CachedRep<MeshSliceBvh>>,
    #[serde(skip)]
    cached_metrics: Option<(u64, u8, RoiMetrics)>,
    #[serde(skip)]
    sdf_cache_hits: usize,
    #[serde(skip)]
    sdf_cache_rebuilds: usize,
    pub conversion_log: Vec<ConversionEvent>,
}

impl RoiStructure {
    /// Creates an empty ROI with the chosen authoritative backend.
    pub fn new_empty(
        id: RoiId,
        metadata: RoiMetadata,
        authoritative: RepresentationKind,
        geom: &VolumeGeometry,
    ) -> Result<Self> {
        let mut s = Self {
            id,
            metadata,
            authoritative,
            generation: 1,
            voxel: None,
            contour: None,
            mesh: None,
            sdf_cache: None,
            slice_bvh: None,
            cached_metrics: None,
            sdf_cache_hits: 0,
            sdf_cache_rebuilds: 0,
            conversion_log: Vec::new(),
        };
        match authoritative {
            RepresentationKind::Voxel => {
                s.voxel = Some(CachedRep {
                    generation: 1,
                    data: Arc::new(VoxelMask::new_empty(geom.clone())?),
                });
            }
            RepresentationKind::Contour => {
                s.contour = Some(CachedRep {
                    generation: 1,
                    data: Arc::new(ContourSet::new()),
                });
            }
            RepresentationKind::Mesh => {
                s.mesh = Some(CachedRep {
                    generation: 1,
                    data: Arc::new(TriangleMesh::default()),
                });
            }
        }
        Ok(s)
    }

    pub fn from_voxel(id: RoiId, metadata: RoiMetadata, mask: VoxelMask) -> Self {
        Self {
            id,
            metadata,
            authoritative: RepresentationKind::Voxel,
            generation: 1,
            voxel: Some(CachedRep {
                generation: 1,
                data: Arc::new(mask),
            }),
            contour: None,
            mesh: None,
            sdf_cache: None,
            slice_bvh: None,
            cached_metrics: None,
            sdf_cache_hits: 0,
            sdf_cache_rebuilds: 0,
            conversion_log: Vec::new(),
        }
    }

    pub fn from_contour(id: RoiId, metadata: RoiMetadata, contours: ContourSet) -> Self {
        Self {
            id,
            metadata,
            authoritative: RepresentationKind::Contour,
            generation: 1,
            voxel: None,
            contour: Some(CachedRep {
                generation: 1,
                data: Arc::new(contours),
            }),
            mesh: None,
            sdf_cache: None,
            slice_bvh: None,
            cached_metrics: None,
            sdf_cache_hits: 0,
            sdf_cache_rebuilds: 0,
            conversion_log: Vec::new(),
        }
    }

    pub fn from_mesh(id: RoiId, metadata: RoiMetadata, mesh: TriangleMesh) -> Self {
        Self {
            id,
            metadata,
            authoritative: RepresentationKind::Mesh,
            generation: 1,
            voxel: None,
            contour: None,
            mesh: Some(CachedRep {
                generation: 1,
                data: Arc::new(mesh),
            }),
            sdf_cache: None,
            slice_bvh: None,
            cached_metrics: None,
            sdf_cache_hits: 0,
            sdf_cache_rebuilds: 0,
            conversion_log: Vec::new(),
        }
    }

    /// Returns SDF incremental cache statistics accumulated on this ROI.
    pub fn perf_stats(&self) -> RoiPerfStats {
        let counts = self.sdf_cache.as_ref().map(|c| c.data.brick_counts());
        RoiPerfStats {
            sdf_cache_hits: self.sdf_cache_hits,
            sdf_cache_rebuilds: self.sdf_cache_rebuilds,
            sdf_active_bricks: counts.map_or(0, |c| c.narrow_band_bricks),
            sdf_solid_bricks: counts.map_or(0, |c| c.solid_inside_bricks),
        }
    }

    /// Drops transient editing caches so undo snapshots do not alias live buffers.
    pub fn strip_transient_caches(&mut self) {
        self.sdf_cache = None;
        self.slice_bvh = None;
    }

    /// Returns freshness of each backend cache relative to `self.generation`.
    pub fn cache_status(&self) -> CacheStatus {
        CacheStatus {
            authoritative: self.authoritative,
            generation: self.generation,
            voxel_fresh: self
                .voxel
                .as_ref()
                .is_some_and(|c| c.generation == self.generation),
            contour_fresh: self
                .contour
                .as_ref()
                .is_some_and(|c| c.generation == self.generation),
            mesh_fresh: self
                .mesh
                .as_ref()
                .is_some_and(|c| c.generation == self.generation),
        }
    }

    /// Ensures a fresh `VoxelMask` is cached and returns a reference to it.
    pub fn ensure_voxel(&mut self, geom: &VolumeGeometry) -> Result<&VoxelMask> {
        if let Some(ref c) = self.voxel
            && c.generation == self.generation
        {
            return self
                .voxel
                .as_ref()
                .map(|r| r.data.as_ref())
                .ok_or_else(|| MedError::ConversionFailed("missing voxel cache".into()));
        }
        let converted = match self.authoritative {
            RepresentationKind::Voxel => VoxelMask::new_empty(geom.clone())?,
            RepresentationKind::Contour => {
                let c = self
                    .contour
                    .as_ref()
                    .map(|r| Arc::clone(&r.data))
                    .unwrap_or_default();
                if c.basis.is_some() {
                    let mesh = contour_to_mesh(&c, geom)?;
                    mesh_to_voxel(&mesh, geom)?
                } else {
                    contour_to_voxel(&c, geom)?
                }
            }
            RepresentationKind::Mesh => {
                let m = self
                    .mesh
                    .as_ref()
                    .map(|r| Arc::clone(&r.data))
                    .unwrap_or_default();
                mesh_to_voxel(&m, geom)?
            }
        };
        if self.authoritative != RepresentationKind::Voxel {
            self.conversion_log.push(ConversionEvent {
                from: self.authoritative,
                to: RepresentationKind::Voxel,
                generation: self.generation,
            });
        }
        let rep = self.voxel.insert(CachedRep {
            generation: self.generation,
            data: Arc::new(converted),
        });
        Ok(rep.data.as_ref())
    }

    /// Ensures a fresh `ContourSet` is cached and returns a reference to it.
    pub fn ensure_contour(&mut self, geom: &VolumeGeometry) -> Result<&ContourSet> {
        if let Some(ref c) = self.contour
            && c.generation == self.generation
        {
            return self
                .contour
                .as_ref()
                .map(|r| r.data.as_ref())
                .ok_or_else(|| MedError::ConversionFailed("missing contour cache".into()));
        }
        let converted = match self.authoritative {
            RepresentationKind::Contour => ContourSet::new(),
            RepresentationKind::Voxel => {
                let _ = self.ensure_voxel(geom)?;
                let v = self
                    .voxel
                    .as_ref()
                    .map(|r| Arc::clone(&r.data))
                    .ok_or_else(|| MedError::ConversionFailed("missing voxel cache".into()))?;
                voxel_to_contour(&v, geom)?
            }
            RepresentationKind::Mesh => {
                let m = self
                    .mesh
                    .as_ref()
                    .map(|r| Arc::clone(&r.data))
                    .unwrap_or_default();
                mesh_to_contour(&m, geom)?
            }
        };
        if self.authoritative != RepresentationKind::Contour {
            self.conversion_log.push(ConversionEvent {
                from: self.authoritative,
                to: RepresentationKind::Contour,
                generation: self.generation,
            });
        }
        let rep = self.contour.insert(CachedRep {
            generation: self.generation,
            data: Arc::new(converted),
        });
        Ok(rep.data.as_ref())
    }

    /// Ensures a fresh `TriangleMesh` is cached and returns a reference to it.
    pub fn ensure_mesh(&mut self, geom: &VolumeGeometry) -> Result<&TriangleMesh> {
        if let Some(ref c) = self.mesh
            && c.generation == self.generation
        {
            return self
                .mesh
                .as_ref()
                .map(|r| r.data.as_ref())
                .ok_or_else(|| MedError::ConversionFailed("missing mesh cache".into()));
        }
        let converted = match self.authoritative {
            RepresentationKind::Mesh => TriangleMesh::default(),
            RepresentationKind::Voxel => {
                let _ = self.ensure_voxel(geom)?;
                let v = self
                    .voxel
                    .as_ref()
                    .map(|r| Arc::clone(&r.data))
                    .ok_or_else(|| MedError::ConversionFailed("missing voxel cache".into()))?;
                voxel_to_mesh(&v)?
            }
            RepresentationKind::Contour => {
                let c = self
                    .contour
                    .as_ref()
                    .map(|r| Arc::clone(&r.data))
                    .unwrap_or_default();
                contour_to_mesh(&c, geom)?
            }
        };
        if self.authoritative != RepresentationKind::Mesh {
            self.conversion_log.push(ConversionEvent {
                from: self.authoritative,
                to: RepresentationKind::Mesh,
                generation: self.generation,
            });
        }
        let rep = self.mesh.insert(CachedRep {
            generation: self.generation,
            data: Arc::new(converted),
        });
        Ok(rep.data.as_ref())
    }

    /// Mutates the voxel backend, promoting it to authoritative and invalidating other caches.
    pub fn mutate_voxel<F, R>(&mut self, geom: &VolumeGeometry, f: F) -> Result<R>
    where
        F: FnOnce(&mut VoxelMask) -> Result<R>,
    {
        let _ = self.ensure_voxel(geom)?;
        let mut rep = self
            .voxel
            .take()
            .ok_or_else(|| MedError::ConversionFailed("voxel cache missing after ensure".into()))?;
        let res = f(Arc::make_mut(&mut rep.data))?;
        self.generation += 1;
        self.authoritative = RepresentationKind::Voxel;
        rep.generation = self.generation;
        self.voxel = Some(rep);
        self.contour = None;
        self.mesh = None;
        self.sdf_cache = None;
        self.cached_metrics = None;
        Ok(res)
    }

    /// Mutates the contour backend, promoting it to authoritative and invalidating other caches.
    pub fn mutate_contour<F, R>(&mut self, geom: &VolumeGeometry, f: F) -> Result<R>
    where
        F: FnOnce(&mut ContourSet) -> Result<R>,
    {
        let _ = self.ensure_contour(geom)?;
        let mut rep = self.contour.take().ok_or_else(|| {
            MedError::ConversionFailed("contour cache missing after ensure".into())
        })?;
        let res = f(Arc::make_mut(&mut rep.data))?;
        self.generation += 1;
        self.authoritative = RepresentationKind::Contour;
        rep.generation = self.generation;
        self.contour = Some(rep);
        self.voxel = None;
        self.mesh = None;
        self.sdf_cache = None;
        self.cached_metrics = None;
        Ok(res)
    }

    /// Mutates the mesh backend, promoting it to authoritative and invalidating other caches.
    pub fn mutate_mesh<F, R>(&mut self, geom: &VolumeGeometry, f: F) -> Result<R>
    where
        F: FnOnce(&mut TriangleMesh) -> Result<R>,
    {
        let _ = self.ensure_mesh(geom)?;
        let mut rep = self
            .mesh
            .take()
            .ok_or_else(|| MedError::ConversionFailed("mesh cache missing after ensure".into()))?;
        let res = f(Arc::make_mut(&mut rep.data))?;
        self.generation += 1;
        self.authoritative = RepresentationKind::Mesh;
        rep.generation = self.generation;
        self.mesh = Some(rep);
        self.voxel = None;
        self.contour = None;
        self.sdf_cache = None;
        self.cached_metrics = None;
        Ok(res)
    }

    /// Returns `true` when this ROI is contour-authoritative on a non-axial oblique basis.
    pub fn has_oblique_contour_basis(&self) -> bool {
        self.authoritative == RepresentationKind::Contour
            && self
                .contour
                .as_ref()
                .is_some_and(|c| c.data.basis.is_some())
    }

    /// Applies a 2D contour brush/eraser stroke from an orthogonal plane (`Axial`, `Coronal`,
    /// or `Sagittal`), staying axial-contour-native only when on an axial contour/voxel ROI
    /// and bridging through `TriangleMesh` whenever cross-plane editing occurs.
    pub fn apply_orthogonal_brush(
        &mut self,
        geom: &VolumeGeometry,
        stroke: ContourBrushStroke,
    ) -> Result<()> {
        let stay_axial_contour = stroke.plane == SlicePlane::Axial
            && (self.authoritative == RepresentationKind::Voxel
                || (self.authoritative == RepresentationKind::Contour
                    && !self.has_oblique_contour_basis()));
        if stay_axial_contour {
            return self.mutate_contour(geom, |contours| {
                contours.brush_2d(geom, stroke);
                Ok(())
            });
        }
        let frame = PlaneFrame::from_orthogonal(geom, stroke.plane, stroke.slice_index);
        self.apply_oblique_brush(
            geom,
            ObliqueBrushStroke {
                frame,
                center_lps: stroke.center_lps,
                prev_lps: stroke.prev_lps,
                radius_mm: stroke.radius_mm,
                erase: stroke.erase,
            },
        )
    }

    /// Adds a closed polygon drawn on an axial CT slice, bridging through `TriangleMesh` if
    /// the ROI already holds a 3D `Mesh` or an oblique `ContourSet`.
    pub fn apply_orthogonal_polygon(
        &mut self,
        geom: &VolumeGeometry,
        slice_index: i32,
        points_lps: Vec<[f64; 3]>,
    ) -> Result<()> {
        if points_lps.len() < 3 {
            return Ok(());
        }
        let stay_axial_contour = self.authoritative == RepresentationKind::Voxel
            || (self.authoritative == RepresentationKind::Contour
                && !self.has_oblique_contour_basis());
        if stay_axial_contour {
            return self.mutate_contour(geom, |contours| {
                contours.add_polygon(slice_index, ContourPolygon::new(points_lps));
                Ok(())
            });
        }
        let idx = slice_index.max(0) as usize;
        let frame = PlaneFrame::from_orthogonal(geom, SlicePlane::Axial, idx);
        self.apply_oblique_polygon(geom, &frame, points_lps)
    }

    /// Applies a 2D brush/eraser stroke on an arbitrary `PlaneFrame`, keeping a parallel
    /// `ContourSet` native and automatically bridging through `TriangleMesh` on axis change.
    pub fn apply_oblique_brush(
        &mut self,
        geom: &VolumeGeometry,
        stroke: ObliqueBrushStroke,
    ) -> Result<()> {
        if stroke.radius_mm <= 0.1 {
            return Ok(());
        }
        if self.authoritative == RepresentationKind::Contour {
            let _ = self.ensure_contour(geom)?;
            let can_keep_contour = self.contour.as_ref().is_some_and(|c| {
                c.data.slices.is_empty()
                    || c.data.effective_basis(geom).is_parallel_to(&stroke.frame)
            });
            if can_keep_contour {
                let mut rep = self
                    .contour
                    .take()
                    .ok_or_else(|| MedError::ConversionFailed("contour cache missing".into()))?;
                if Arc::make_mut(&mut rep.data).brush_on_plane_frame(geom, stroke) {
                    self.generation += 1;
                    rep.generation = self.generation;
                    self.contour = Some(rep);
                    self.voxel = None;
                    self.mesh = None;
                    self.sdf_cache = None;
                    self.cached_metrics = None;
                    return Ok(());
                }
                self.contour = Some(rep);
            }
        }

        let c_uv = stroke.frame.lps_to_uv_mm(stroke.center_lps);
        let a_uv = stroke
            .prev_lps
            .map_or(c_uv, |prev| stroke.frame.lps_to_uv_mm(prev));
        let half_t = (stroke.frame.slice_step_mm * 0.65).max(0.75);
        self.apply_slab_csg(
            geom,
            &ObliqueSlabCsgInput {
                frame: &stroke.frame,
                shape: SlabShape2D::Capsule {
                    a_uv,
                    b_uv: c_uv,
                    radius_mm: stroke.radius_mm,
                },
                half_thickness_mm: half_t,
                erase: stroke.erase,
            },
        )
    }

    /// Adds a closed polygon drawn on an arbitrary `PlaneFrame`, staying native `Contour` while
    /// parallel and bridging through `TriangleMesh` if the plane axis was re-aligned.
    pub fn apply_oblique_polygon(
        &mut self,
        geom: &VolumeGeometry,
        frame: &PlaneFrame,
        points_lps: Vec<[f64; 3]>,
    ) -> Result<()> {
        if points_lps.len() < 3 {
            return Ok(());
        }
        if self.authoritative == RepresentationKind::Contour {
            let _ = self.ensure_contour(geom)?;
            let can_keep_contour = self.contour.as_ref().is_some_and(|c| {
                c.data.slices.is_empty() || c.data.effective_basis(geom).is_parallel_to(frame)
            });
            if can_keep_contour {
                let mut rep = self
                    .contour
                    .take()
                    .ok_or_else(|| MedError::ConversionFailed("contour cache missing".into()))?;
                if Arc::make_mut(&mut rep.data).add_polygon_on_plane_frame(
                    geom,
                    frame,
                    points_lps.clone(),
                ) {
                    self.generation += 1;
                    rep.generation = self.generation;
                    self.contour = Some(rep);
                    self.voxel = None;
                    self.mesh = None;
                    self.sdf_cache = None;
                    self.cached_metrics = None;
                    return Ok(());
                }
                self.contour = Some(rep);
            }
        }

        let clip_uv: Vec<[f64; 2]> = points_lps.iter().map(|&p| frame.lps_to_uv_mm(p)).collect();
        let half_t = (frame.slice_step_mm * 0.65).max(0.75);
        self.apply_slab_csg(
            geom,
            &ObliqueSlabCsgInput {
                frame,
                shape: SlabShape2D::Polygon(&clip_uv),
                half_thickness_mm: half_t,
                erase: false,
            },
        )
    }

    /// Resolves a smooth Catmull-Rom spline drawn on `frame` into a create, add,
    /// slice-through removal, or interior-hole edit on the ROI.
    pub fn apply_spline_edit(
        &mut self,
        geom: &VolumeGeometry,
        frame: &PlaneFrame,
        control_points_lps: &[[f64; 3]],
    ) -> Result<()> {
        if control_points_lps.len() < 2 {
            return Ok(());
        }
        let ctrl_uv: Vec<[f64; 2]> = control_points_lps
            .iter()
            .map(|&p| frame.lps_to_uv_mm(p))
            .collect();

        if self.authoritative == RepresentationKind::Contour {
            let _ = self.ensure_contour(geom)?;
            let can_keep_contour = self.contour.as_ref().is_some_and(|c| {
                c.data.slices.is_empty() || c.data.effective_basis(geom).is_parallel_to(frame)
            });
            if can_keep_contour {
                let mut rep = self
                    .contour
                    .take()
                    .ok_or_else(|| MedError::ConversionFailed("contour cache missing".into()))?;
                let existing_uv: Vec<Vec<[f64; 2]>> = {
                    let basis = rep.data.effective_basis(geom);
                    let slice_k = basis.slice_index_for(frame.origin_lps);
                    rep.data
                        .slices
                        .get(&slice_k)
                        .map(|polys| {
                            polys
                                .iter()
                                .filter(|p| p.points_lps.len() >= 3)
                                .map(|p| {
                                    p.points_lps
                                        .iter()
                                        .map(|&pt| frame.lps_to_uv_mm(pt))
                                        .collect()
                                })
                                .collect()
                        })
                        .unwrap_or_default()
                };
                if let Some(op) = resolve_spline_edit_2d(&existing_uv, &ctrl_uv) {
                    if Arc::make_mut(&mut rep.data).apply_polygon_boolean_on_plane_frame(
                        geom,
                        frame,
                        &op.polygon_uv,
                        op.erase,
                    ) {
                        self.generation += 1;
                        rep.generation = self.generation;
                        self.contour = Some(rep);
                        self.voxel = None;
                        self.mesh = None;
                        self.sdf_cache = None;
                        self.cached_metrics = None;
                        return Ok(());
                    }
                    self.contour = Some(rep);
                } else {
                    self.contour = Some(rep);
                    return Ok(());
                }
            }
        }

        let existing_loops_lps = self.slice_mesh_on_plane_frame_cached(geom, frame)?;
        let existing_uv: Vec<Vec<[f64; 2]>> = existing_loops_lps
            .iter()
            .map(|lp| lp.iter().map(|&p| frame.lps_to_uv_mm(p)).collect())
            .collect();
        let Some(op) = resolve_spline_edit_2d(&existing_uv, &ctrl_uv) else {
            return Ok(());
        };
        let half_t = (frame.slice_step_mm * 0.65).max(0.75);
        self.apply_slab_csg(
            geom,
            &ObliqueSlabCsgInput {
                frame,
                shape: SlabShape2D::Polygon(&op.polygon_uv),
                half_thickness_mm: half_t,
                erase: op.erase,
            },
        )
    }

    fn apply_slab_csg(
        &mut self,
        geom: &VolumeGeometry,
        input: &ObliqueSlabCsgInput<'_>,
    ) -> Result<()> {
        let current_gen = self.generation;
        let has_fresh_cache = self
            .sdf_cache
            .as_ref()
            .is_some_and(|c| c.generation == current_gen);

        if !has_fresh_cache && self.authoritative == RepresentationKind::Contour {
            let contours = self
                .contour
                .as_ref()
                .filter(|c| c.generation == current_gen)
                .map(|c| Arc::clone(&c.data))
                .unwrap_or_default();
            let (next_mesh, grid) = apply_oblique_slab_csg_from_contour(&contours, geom, input)?;
            self.conversion_log.push(ConversionEvent {
                from: RepresentationKind::Contour,
                to: RepresentationKind::Mesh,
                generation: self.generation,
            });
            self.sdf_cache_rebuilds += 1;
            self.generation += 1;
            self.authoritative = RepresentationKind::Mesh;
            self.mesh = Some(CachedRep {
                generation: self.generation,
                data: Arc::new(next_mesh),
            });
            self.sdf_cache = Some(CachedRep {
                generation: self.generation,
                data: Arc::new(grid),
            });
            self.voxel = None;
            self.contour = None;
            self.cached_metrics = None;
            return Ok(());
        }

        let _ = self.ensure_mesh(geom)?;
        let mesh_rep = self
            .mesh
            .as_ref()
            .ok_or_else(|| MedError::ConversionFailed("mesh cache missing after ensure".into()))?;
        let mut cache_opt = self
            .sdf_cache
            .take()
            .filter(|c| c.generation == current_gen)
            .map(|c| Arc::unwrap_or_clone(c.data));
        let (next_mesh, hit) =
            apply_oblique_slab_csg_cached(&mut cache_opt, &mesh_rep.data, input)?;
        if hit {
            self.sdf_cache_hits += 1;
        } else {
            self.sdf_cache_rebuilds += 1;
        }
        self.generation += 1;
        self.authoritative = RepresentationKind::Mesh;
        self.mesh = Some(CachedRep {
            generation: self.generation,
            data: Arc::new(next_mesh),
        });
        self.sdf_cache = cache_opt.map(|data| CachedRep {
            generation: self.generation,
            data: Arc::new(data),
        });
        self.voxel = None;
        self.contour = None;
        self.cached_metrics = None;
        Ok(())
    }

    /// Applies an isotropic margin in mm using voxel EDT when `Voxel`-authoritative or
    /// continuous sparse-brick SDF otherwise, preserving `Mesh` fidelity.
    pub fn apply_margin_mm(&mut self, geom: &VolumeGeometry, margin_mm: f64) -> Result<()> {
        if self.authoritative == RepresentationKind::Voxel {
            return self.mutate_voxel(geom, |mask| {
                *mask = mask.apply_margin_mm(margin_mm)?;
                Ok(())
            });
        }
        let src_mesh = self.ensure_mesh(geom)?.clone();
        let (next_mesh, grid) = apply_sdf_margin_mm(&src_mesh, margin_mm)?;
        self.generation += 1;
        self.authoritative = RepresentationKind::Mesh;
        self.mesh = Some(CachedRep {
            generation: self.generation,
            data: Arc::new(next_mesh),
        });
        self.sdf_cache = Some(CachedRep {
            generation: self.generation,
            data: Arc::new(grid),
        });
        self.sdf_cache_rebuilds += 1;
        self.voxel = None;
        self.contour = None;
        self.cached_metrics = None;
        Ok(())
    }

    /// Applies a continuous sparse-brick SDF boolean against `other_mesh`, keeping `self` as `Mesh`.
    pub fn apply_boolean_with_mesh(
        &mut self,
        geom: &VolumeGeometry,
        other_mesh: &TriangleMesh,
        op: BooleanOp,
    ) -> Result<()> {
        let self_mesh = self.ensure_mesh(geom)?.clone();
        let (next_mesh, grid) = apply_sdf_boolean_op(&self_mesh, other_mesh, op)?;
        self.generation += 1;
        self.authoritative = RepresentationKind::Mesh;
        self.mesh = Some(CachedRep {
            generation: self.generation,
            data: Arc::new(next_mesh),
        });
        self.sdf_cache = Some(CachedRep {
            generation: self.generation,
            data: Arc::new(grid),
        });
        self.sdf_cache_rebuilds += 1;
        self.voxel = None;
        self.contour = None;
        self.cached_metrics = None;
        Ok(())
    }

    /// Explicitly converts and promotes `target` as the authoritative backend.
    pub fn convert_authoritative(
        &mut self,
        geom: &VolumeGeometry,
        target: RepresentationKind,
    ) -> Result<()> {
        if self.authoritative == target {
            return Ok(());
        }
        match target {
            RepresentationKind::Voxel => {
                let _ = self.ensure_voxel(geom)?;
                let data = self
                    .voxel
                    .as_ref()
                    .map(|r| Arc::clone(&r.data))
                    .ok_or_else(|| MedError::ConversionFailed("missing voxel cache".into()))?;
                self.generation += 1;
                self.authoritative = RepresentationKind::Voxel;
                self.voxel = Some(CachedRep {
                    generation: self.generation,
                    data,
                });
                self.contour = None;
                self.mesh = None;
            }
            RepresentationKind::Contour => {
                let _ = self.ensure_contour(geom)?;
                let data = self
                    .contour
                    .as_ref()
                    .map(|r| Arc::clone(&r.data))
                    .ok_or_else(|| MedError::ConversionFailed("missing contour cache".into()))?;
                self.generation += 1;
                self.authoritative = RepresentationKind::Contour;
                self.contour = Some(CachedRep {
                    generation: self.generation,
                    data,
                });
                self.voxel = None;
                self.mesh = None;
            }
            RepresentationKind::Mesh => {
                let _ = self.ensure_mesh(geom)?;
                let data = self
                    .mesh
                    .as_ref()
                    .map(|r| Arc::clone(&r.data))
                    .ok_or_else(|| MedError::ConversionFailed("missing mesh cache".into()))?;
                self.generation += 1;
                self.authoritative = RepresentationKind::Mesh;
                self.mesh = Some(CachedRep {
                    generation: self.generation,
                    data,
                });
                self.voxel = None;
                self.contour = None;
            }
        }
        self.sdf_cache = None;
        self.cached_metrics = None;
        Ok(())
    }

    /// Computes quantitative metrics from the authoritative backend and any fresh caches
    /// without triggering expensive cross-backend conversions on interactive frames.
    pub fn metrics(&mut self, geom: &VolumeGeometry) -> Result<RoiMetrics> {
        let mut flags = 0u8;
        if self
            .voxel
            .as_ref()
            .is_some_and(|c| c.generation == self.generation)
        {
            flags |= 1;
        }
        if self
            .contour
            .as_ref()
            .is_some_and(|c| c.generation == self.generation)
        {
            flags |= 2;
        }
        if self
            .mesh
            .as_ref()
            .is_some_and(|c| c.generation == self.generation)
        {
            flags |= 4;
        }
        if let Some((cached_gen, cached_flags, ref metrics)) = self.cached_metrics
            && cached_gen == self.generation
            && cached_flags == flags
        {
            return Ok(*metrics);
        }

        let fast_mesh_metrics = if self.authoritative == RepresentationKind::Mesh
            && let Some(ref sc) = self.sdf_cache
            && sc.generation == self.generation
        {
            Some(sc.data.cached_metrics())
        } else {
            None
        };

        let volume_cc = match (self.authoritative, fast_mesh_metrics) {
            (RepresentationKind::Voxel, _) => self.ensure_voxel(geom)?.volume_cc(),
            (RepresentationKind::Contour, _) => self.ensure_contour(geom)?.volume_cc(geom),
            (RepresentationKind::Mesh, Some((vol_cc, _, _))) => vol_cc,
            (RepresentationKind::Mesh, None) => self.ensure_mesh(geom)?.signed_volume_cc().abs(),
        };
        let voxel_count = self
            .voxel
            .as_ref()
            .filter(|c| c.generation == self.generation)
            .map_or(0, |c| c.data.count_ones());
        let (slice_count, contour_vertices) = self
            .contour
            .as_ref()
            .filter(|c| c.generation == self.generation)
            .map_or((0, 0), |c| (c.data.slice_count(), c.data.total_vertices()));
        let (triangle_count, surface_area_cm2) =
            if let Some((_, tri_cnt, area_cm2)) = fast_mesh_metrics {
                (tri_cnt, area_cm2)
            } else {
                self.mesh
                    .as_ref()
                    .filter(|c| c.generation == self.generation)
                    .map_or((0, 0.0), |c| {
                        (c.data.triangle_count(), c.data.surface_area_cm2())
                    })
            };
        let metrics = RoiMetrics {
            volume_cc,
            voxel_count,
            slice_count,
            contour_vertices,
            triangle_count,
            surface_area_cm2,
        };
        let mut final_flags = 0u8;
        if self
            .voxel
            .as_ref()
            .is_some_and(|c| c.generation == self.generation)
        {
            final_flags |= 1;
        }
        if self
            .contour
            .as_ref()
            .is_some_and(|c| c.generation == self.generation)
        {
            final_flags |= 2;
        }
        if self
            .mesh
            .as_ref()
            .is_some_and(|c| c.generation == self.generation)
        {
            final_flags |= 4;
        }
        self.cached_metrics = Some((self.generation, final_flags, metrics));
        Ok(metrics)
    }

    /// Applies OpenVDB-style volume-preserving mean-curvature smoothing in sparse SDF space.
    pub fn apply_curvature_smooth(
        &mut self,
        geom: &VolumeGeometry,
        iterations: usize,
    ) -> Result<()> {
        let current_gen = self.generation;
        let cached_grid = self
            .sdf_cache
            .as_ref()
            .filter(|c| c.generation == current_gen)
            .map(|c| c.data.as_ref().clone());
        let (next_mesh, next_grid) = if let Some(mut grid) = cached_grid {
            self.sdf_cache_hits += 1;
            grid.apply_curvature_smooth(iterations);
            (grid.extract_mesh(), grid)
        } else {
            let src_mesh = self.ensure_mesh(geom)?.clone();
            self.sdf_cache_rebuilds += 1;
            apply_sdf_curvature_smooth(&src_mesh, iterations)?
        };
        self.generation += 1;
        self.authoritative = RepresentationKind::Mesh;
        self.mesh = Some(CachedRep {
            generation: self.generation,
            data: Arc::new(next_mesh),
        });
        self.sdf_cache = Some(CachedRep {
            generation: self.generation,
            data: Arc::new(next_grid),
        });
        self.slice_bvh = None;
        self.voxel = None;
        self.contour = None;
        self.cached_metrics = None;
        Ok(())
    }

    /// Slices the authoritative/derived `TriangleMesh` on an orthogonal slice using a cached AABB BVH.
    pub fn slice_mesh_on_plane_cached(
        &mut self,
        geom: &VolumeGeometry,
        plane: SlicePlane,
        slice_index: usize,
    ) -> Result<Vec<Vec<[f64; 3]>>> {
        if slice_index >= plane.slice_count(geom.dims) {
            return Ok(Vec::new());
        }
        let frame = PlaneFrame::from_orthogonal(geom, plane, slice_index);
        self.slice_mesh_on_plane_frame_cached(geom, &frame)
    }

    /// Slices the authoritative/derived `TriangleMesh` on any oriented `PlaneFrame` using a cached AABB BVH.
    pub fn slice_mesh_on_plane_frame_cached(
        &mut self,
        geom: &VolumeGeometry,
        frame: &PlaneFrame,
    ) -> Result<Vec<Vec<[f64; 3]>>> {
        let _ = self.ensure_mesh(geom)?;
        let current_gen = self.generation;
        let mesh = self
            .mesh
            .as_ref()
            .filter(|c| c.generation == current_gen)
            .map(|c| Arc::clone(&c.data))
            .ok_or_else(|| MedError::ConversionFailed("mesh cache missing".into()))?;
        if mesh.is_empty() {
            return Ok(Vec::new());
        }
        let bvh_fresh = self
            .slice_bvh
            .as_ref()
            .is_some_and(|c| c.generation == current_gen);
        if !bvh_fresh {
            let bvh = build_mesh_slice_bvh(&mesh);
            self.slice_bvh = Some(CachedRep {
                generation: current_gen,
                data: Arc::new(bvh),
            });
        }
        let bvh = self
            .slice_bvh
            .as_ref()
            .ok_or_else(|| MedError::ConversionFailed("slice BVH missing".into()))?;
        Ok(slice_mesh_on_plane_frame_with_bvh(&mesh, &bvh.data, frame))
    }

    /// Applies Clinical 3D Push/Nudge along `(center_lps, center_lps + delta_lps)` in sparse SDF space,
    /// keeping the surface watertight and fold-free across any drag distance.
    pub fn apply_nudge_3d(
        &mut self,
        geom: &VolumeGeometry,
        center_lps: [f32; 3],
        radius_mm: f32,
        delta_lps: [f32; 3],
    ) -> Result<()> {
        let a = [
            center_lps[0] as f64,
            center_lps[1] as f64,
            center_lps[2] as f64,
        ];
        let b = [
            center_lps[0] as f64 + delta_lps[0] as f64,
            center_lps[1] as f64 + delta_lps[1] as f64,
            center_lps[2] as f64 + delta_lps[2] as f64,
        ];
        self.apply_sphere_nudge_inner(geom, a, b, radius_mm as f64, None)
    }

    /// Applies a 3D spherical push-out or pull-in sculpt impulse through the sparse SDF engine.
    pub fn apply_sculpt_3d(
        &mut self,
        geom: &VolumeGeometry,
        center_lps: [f32; 3],
        radius_mm: f32,
        push_out: bool,
    ) -> Result<()> {
        let c = [
            center_lps[0] as f64,
            center_lps[1] as f64,
            center_lps[2] as f64,
        ];
        self.apply_sphere_nudge_inner(geom, c, c, radius_mm as f64, Some(!push_out))
    }

    fn apply_sphere_nudge_inner(
        &mut self,
        geom: &VolumeGeometry,
        a_lps: [f64; 3],
        b_lps: [f64; 3],
        radius_mm: f64,
        erase_override: Option<bool>,
    ) -> Result<()> {
        let current_gen = self.generation;
        let _ = self.ensure_mesh(geom)?;
        let mesh_rep = self
            .mesh
            .as_ref()
            .ok_or_else(|| MedError::ConversionFailed("mesh cache missing after ensure".into()))?;
        let mut cache_opt = self
            .sdf_cache
            .take()
            .filter(|c| c.generation == current_gen)
            .map(|c| Arc::unwrap_or_clone(c.data));
        let (next_mesh, hit) = apply_sdf_sphere_nudge_3d(
            &mesh_rep.data,
            &mut cache_opt,
            a_lps,
            b_lps,
            radius_mm,
            erase_override,
        )?;
        if hit {
            self.sdf_cache_hits += 1;
        } else {
            self.sdf_cache_rebuilds += 1;
        }
        self.generation += 1;
        self.authoritative = RepresentationKind::Mesh;
        self.mesh = Some(CachedRep {
            generation: self.generation,
            data: Arc::new(next_mesh),
        });
        self.sdf_cache = cache_opt.map(|data| CachedRep {
            generation: self.generation,
            data: Arc::new(data),
        });
        self.slice_bvh = None;
        self.voxel = None;
        self.contour = None;
        self.cached_metrics = None;
        Ok(())
    }

    /// Returns a 3D/2D sparse SDF debug snapshot, lazily populating `sdf_cache` if needed.
    pub fn ensure_sdf_debug_snapshot(&mut self, geom: &VolumeGeometry) -> Result<SdfDebugSnapshot> {
        let current_gen = self.generation;
        if let Some(ref c) = self.sdf_cache
            && c.generation == current_gen
        {
            return Ok(c.data.debug_snapshot());
        }
        let mesh = self.ensure_mesh(geom)?.clone();
        if mesh.is_empty() {
            return Ok(SdfDebugSnapshot::default());
        }
        let grid = SdfGridCache::from_mesh(&mesh);
        let snapshot = grid.debug_snapshot();
        self.sdf_cache_rebuilds += 1;
        self.sdf_cache = Some(CachedRep {
            generation: current_gen,
            data: Arc::new(grid),
        });
        Ok(snapshot)
    }
}
