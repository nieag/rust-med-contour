use serde::{Deserialize, Serialize};

use med_core::{MedError, PlaneFrame, Result, SlicePlane, VolumeGeometry};

use crate::contour::{
    ContourBrushStroke, ContourPolygon, ContourSet, ObliqueBrushStroke, build_capsule_xy,
    build_circle_xy,
};
use crate::convert::{
    ObliqueSlabCsgInput, apply_oblique_slab_csg, contour_to_mesh, contour_to_voxel,
    mesh_to_contour, mesh_to_voxel, voxel_to_contour, voxel_to_mesh,
};
use crate::mesh::TriangleMesh;
use crate::types::{
    CacheStatus, ConversionEvent, RepresentationKind, RoiId, RoiMetadata, RoiMetrics,
};
use crate::voxel::VoxelMask;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedRep<T> {
    generation: u64,
    data: T,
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
            conversion_log: Vec::new(),
        };
        match authoritative {
            RepresentationKind::Voxel => {
                s.voxel = Some(CachedRep {
                    generation: 1,
                    data: VoxelMask::new_empty(geom.clone())?,
                });
            }
            RepresentationKind::Contour => {
                s.contour = Some(CachedRep {
                    generation: 1,
                    data: ContourSet::new(),
                });
            }
            RepresentationKind::Mesh => {
                s.mesh = Some(CachedRep {
                    generation: 1,
                    data: TriangleMesh::default(),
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
                data: mask,
            }),
            contour: None,
            mesh: None,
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
                data: contours,
            }),
            mesh: None,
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
                data: mesh,
            }),
            conversion_log: Vec::new(),
        }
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
                .map(|r| &r.data)
                .ok_or_else(|| MedError::ConversionFailed("missing voxel cache".into()));
        }
        let converted = match self.authoritative {
            RepresentationKind::Voxel => VoxelMask::new_empty(geom.clone())?,
            RepresentationKind::Contour => {
                let c = self
                    .contour
                    .as_ref()
                    .map(|r| &r.data)
                    .cloned()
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
                    .map(|r| &r.data)
                    .cloned()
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
            data: converted,
        });
        Ok(&rep.data)
    }

    /// Ensures a fresh `ContourSet` is cached and returns a reference to it.
    pub fn ensure_contour(&mut self, geom: &VolumeGeometry) -> Result<&ContourSet> {
        if let Some(ref c) = self.contour
            && c.generation == self.generation
        {
            return self
                .contour
                .as_ref()
                .map(|r| &r.data)
                .ok_or_else(|| MedError::ConversionFailed("missing contour cache".into()));
        }
        let converted = match self.authoritative {
            RepresentationKind::Contour => ContourSet::new(),
            RepresentationKind::Voxel => {
                let v = self.ensure_voxel(geom)?.clone();
                voxel_to_contour(&v, geom)?
            }
            RepresentationKind::Mesh => {
                let m = self
                    .mesh
                    .as_ref()
                    .map(|r| &r.data)
                    .cloned()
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
            data: converted,
        });
        Ok(&rep.data)
    }

    /// Ensures a fresh `TriangleMesh` is cached and returns a reference to it.
    pub fn ensure_mesh(&mut self, geom: &VolumeGeometry) -> Result<&TriangleMesh> {
        if let Some(ref c) = self.mesh
            && c.generation == self.generation
        {
            return self
                .mesh
                .as_ref()
                .map(|r| &r.data)
                .ok_or_else(|| MedError::ConversionFailed("missing mesh cache".into()));
        }
        let converted = match self.authoritative {
            RepresentationKind::Mesh => TriangleMesh::default(),
            RepresentationKind::Voxel => {
                let v = self.ensure_voxel(geom)?.clone();
                voxel_to_mesh(&v)?
            }
            RepresentationKind::Contour => {
                let c = self
                    .contour
                    .as_ref()
                    .map(|r| &r.data)
                    .cloned()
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
            data: converted,
        });
        Ok(&rep.data)
    }

    /// Mutates the voxel backend, promoting it to authoritative and invalidating other caches.
    pub fn mutate_voxel<F, R>(&mut self, geom: &VolumeGeometry, f: F) -> Result<R>
    where
        F: FnOnce(&mut VoxelMask) -> Result<R>,
    {
        let _ = self.ensure_voxel(geom)?;
        let mut mask = self
            .voxel
            .take()
            .ok_or_else(|| MedError::ConversionFailed("voxel cache missing after ensure".into()))?
            .data;
        let res = f(&mut mask)?;
        self.generation += 1;
        self.authoritative = RepresentationKind::Voxel;
        self.voxel = Some(CachedRep {
            generation: self.generation,
            data: mask,
        });
        self.contour = None;
        self.mesh = None;
        Ok(res)
    }

    /// Mutates the contour backend, promoting it to authoritative and invalidating other caches.
    pub fn mutate_contour<F, R>(&mut self, geom: &VolumeGeometry, f: F) -> Result<R>
    where
        F: FnOnce(&mut ContourSet) -> Result<R>,
    {
        let _ = self.ensure_contour(geom)?;
        let mut contours = self
            .contour
            .take()
            .ok_or_else(|| MedError::ConversionFailed("contour cache missing after ensure".into()))?
            .data;
        let res = f(&mut contours)?;
        self.generation += 1;
        self.authoritative = RepresentationKind::Contour;
        self.contour = Some(CachedRep {
            generation: self.generation,
            data: contours,
        });
        self.voxel = None;
        self.mesh = None;
        Ok(res)
    }

    /// Mutates the mesh backend, promoting it to authoritative and invalidating other caches.
    pub fn mutate_mesh<F, R>(&mut self, geom: &VolumeGeometry, f: F) -> Result<R>
    where
        F: FnOnce(&mut TriangleMesh) -> Result<R>,
    {
        let _ = self.ensure_mesh(geom)?;
        let mut mesh = self
            .mesh
            .take()
            .ok_or_else(|| MedError::ConversionFailed("mesh cache missing after ensure".into()))?
            .data;
        let res = f(&mut mesh)?;
        self.generation += 1;
        self.authoritative = RepresentationKind::Mesh;
        self.mesh = Some(CachedRep {
            generation: self.generation,
            data: mesh,
        });
        self.voxel = None;
        self.contour = None;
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
                let mut contours = self
                    .contour
                    .take()
                    .ok_or_else(|| MedError::ConversionFailed("contour cache missing".into()))?
                    .data;
                if contours.brush_on_plane_frame(geom, stroke) {
                    self.generation += 1;
                    self.contour = Some(CachedRep {
                        generation: self.generation,
                        data: contours,
                    });
                    self.voxel = None;
                    self.mesh = None;
                    return Ok(());
                }
            }
        }

        let c_uv = stroke.frame.lps_to_uv_mm(stroke.center_lps);
        let clip_uv = match stroke.prev_lps {
            Some(prev) => build_capsule_xy(stroke.frame.lps_to_uv_mm(prev), c_uv, stroke.radius_mm),
            None => build_circle_xy(c_uv, stroke.radius_mm),
        };
        let half_t = (stroke.frame.slice_step_mm * 0.65).max(1.5);
        self.mutate_mesh(geom, |mesh| {
            *mesh = apply_oblique_slab_csg(
                mesh,
                &ObliqueSlabCsgInput {
                    frame: &stroke.frame,
                    clip_uv: &clip_uv,
                    half_thickness_mm: half_t,
                    erase: stroke.erase,
                },
            )?;
            Ok(())
        })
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
                let mut contours = self
                    .contour
                    .take()
                    .ok_or_else(|| MedError::ConversionFailed("contour cache missing".into()))?
                    .data;
                if contours.add_polygon_on_plane_frame(geom, frame, points_lps.clone()) {
                    self.generation += 1;
                    self.contour = Some(CachedRep {
                        generation: self.generation,
                        data: contours,
                    });
                    self.voxel = None;
                    self.mesh = None;
                    return Ok(());
                }
            }
        }

        let clip_uv: Vec<[f64; 2]> = points_lps.iter().map(|&p| frame.lps_to_uv_mm(p)).collect();
        let half_t = (frame.slice_step_mm * 0.65).max(1.5);
        self.mutate_mesh(geom, |mesh| {
            *mesh = apply_oblique_slab_csg(
                mesh,
                &ObliqueSlabCsgInput {
                    frame,
                    clip_uv: &clip_uv,
                    half_thickness_mm: half_t,
                    erase: false,
                },
            )?;
            Ok(())
        })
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
                let data = self.ensure_voxel(geom)?.clone();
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
                let data = self.ensure_contour(geom)?.clone();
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
                let data = self.ensure_mesh(geom)?.clone();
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
        Ok(())
    }

    /// Computes quantitative metrics from the authoritative backend and any fresh caches
    /// without triggering expensive cross-backend conversions on interactive frames.
    pub fn metrics(&mut self, geom: &VolumeGeometry) -> Result<RoiMetrics> {
        let volume_cc = match self.authoritative {
            RepresentationKind::Voxel => self.ensure_voxel(geom)?.volume_cc(),
            RepresentationKind::Contour => self.ensure_contour(geom)?.volume_cc(geom),
            RepresentationKind::Mesh => self.ensure_mesh(geom)?.signed_volume_cc().abs(),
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
        let (triangle_count, surface_area_cm2) = self
            .mesh
            .as_ref()
            .filter(|c| c.generation == self.generation)
            .map_or((0, 0.0), |c| {
                (c.data.triangle_count(), c.data.surface_area_cm2())
            });
        Ok(RoiMetrics {
            volume_cc,
            voxel_count,
            slice_count,
            contour_vertices,
            triangle_count,
            surface_area_cm2,
        })
    }
}
