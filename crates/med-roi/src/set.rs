use serde::{Deserialize, Serialize};

use med_core::{MedError, Result, VolumeGeometry};

use crate::contour::ContourSet;
use crate::convert::SparseSdfGrid;
use crate::mesh::TriangleMesh;
use crate::structure::RoiStructure;
use crate::types::{BooleanOp, RoiId, RoiKind, RoiMetadata};
use crate::voxel::VoxelMask;

/// Collection of named ROIs centered on canonical sparse SDF storage.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoiSet {
    pub rois: Vec<RoiStructure>,
    next_id: u32,
}

impl RoiSet {
    pub fn new() -> Self {
        Self {
            rois: Vec::new(),
            next_id: 1,
        }
    }

    /// Reconstructs a `RoiSet` from persisted structures while preserving ID allocation state.
    pub fn from_parts(rois: Vec<RoiStructure>, next_id: u32) -> Self {
        let max_existing = rois.iter().map(|r| r.id.0).max().unwrap_or(0);
        Self {
            rois,
            next_id: next_id.max(max_existing + 1),
        }
    }

    pub fn next_id(&self) -> u32 {
        self.next_id
    }

    /// Strips transient 3D mesh caches from every ROI in this set (used for undo snapshots).
    pub fn strip_transient_caches(&mut self) {
        for roi in &mut self.rois {
            roi.strip_transient_caches();
        }
    }

    fn alloc_id(&mut self) -> RoiId {
        let id = RoiId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn create_empty(&mut self, metadata: RoiMetadata, kind: RoiKind) -> RoiId {
        let id = self.alloc_id();
        self.rois.push(RoiStructure::new_empty(id, metadata, kind));
        id
    }

    pub fn add_sdf(&mut self, metadata: RoiMetadata, grid: SparseSdfGrid) -> RoiId {
        let id = self.alloc_id();
        self.rois.push(RoiStructure::from_sdf(id, metadata, grid));
        id
    }

    pub fn add_mesh_native(&mut self, metadata: RoiMetadata, mesh: TriangleMesh) -> RoiId {
        let id = self.alloc_id();
        self.rois
            .push(RoiStructure::from_mesh_native(id, metadata, mesh));
        id
    }

    pub fn add_from_voxel_mask(
        &mut self,
        metadata: RoiMetadata,
        mask: &VoxelMask,
    ) -> Result<RoiId> {
        let id = self.alloc_id();
        self.rois
            .push(RoiStructure::from_voxel_mask(id, metadata, mask)?);
        Ok(id)
    }

    pub fn add_from_contours(
        &mut self,
        metadata: RoiMetadata,
        contours: &ContourSet,
        geom: &VolumeGeometry,
    ) -> Result<RoiId> {
        let id = self.alloc_id();
        self.rois
            .push(RoiStructure::from_contours(id, metadata, contours, geom)?);
        Ok(id)
    }

    pub fn get(&self, id: RoiId) -> Option<&RoiStructure> {
        self.rois.iter().find(|r| r.id == id)
    }

    pub fn get_mut(&mut self, id: RoiId) -> Option<&mut RoiStructure> {
        self.rois.iter_mut().find(|r| r.id == id)
    }

    pub fn get_mut_or_err(&mut self, id: RoiId) -> Result<&mut RoiStructure> {
        self.get_mut(id)
            .ok_or_else(|| MedError::InvalidRoi(format!("ROI {:?} not found", id)))
    }

    pub fn remove(&mut self, id: RoiId) -> Result<()> {
        let before = self.rois.len();
        self.rois.retain(|r| r.id != id);
        if self.rois.len() == before {
            return Err(MedError::InvalidRoi(format!("ROI {:?} not found", id)));
        }
        Ok(())
    }

    /// Applies `target = target <op> other` directly in continuous sparse-brick SDF space.
    pub fn boolean_op(&mut self, target_id: RoiId, other_id: RoiId, op: BooleanOp) -> Result<()> {
        if target_id == other_id {
            return Err(MedError::InvalidRoi(
                "boolean target and other ROI must be distinct".to_string(),
            ));
        }
        let other = self
            .get(other_id)
            .ok_or_else(|| MedError::InvalidRoi(format!("ROI {:?} not found", other_id)))?
            .clone();
        let target = self.get_mut_or_err(target_id)?;
        target.apply_boolean_with(&other, op)
    }
}
