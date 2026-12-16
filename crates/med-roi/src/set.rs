use serde::{Deserialize, Serialize};

use med_core::{MedError, Result, VolumeGeometry};

use crate::contour::ContourSet;
use crate::mesh::TriangleMesh;
use crate::structure::RoiStructure;
use crate::types::{BooleanOp, RepresentationKind, RoiId, RoiMetadata};
use crate::voxel::VoxelMask;

/// Collection of named ROIs sharing a common `VolumeGeometry`.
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

    /// Strips transient editing caches from every ROI in this set (used for undo snapshots).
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

    pub fn create_empty(
        &mut self,
        metadata: RoiMetadata,
        backend: RepresentationKind,
        geom: &VolumeGeometry,
    ) -> Result<RoiId> {
        let id = self.alloc_id();
        let roi = RoiStructure::new_empty(id, metadata, backend, geom)?;
        self.rois.push(roi);
        Ok(id)
    }

    pub fn add_voxel(&mut self, metadata: RoiMetadata, mask: VoxelMask) -> RoiId {
        let id = self.alloc_id();
        self.rois.push(RoiStructure::from_voxel(id, metadata, mask));
        id
    }

    pub fn add_contour(&mut self, metadata: RoiMetadata, contours: ContourSet) -> RoiId {
        let id = self.alloc_id();
        self.rois
            .push(RoiStructure::from_contour(id, metadata, contours));
        id
    }

    pub fn add_mesh(&mut self, metadata: RoiMetadata, mesh: TriangleMesh) -> RoiId {
        let id = self.alloc_id();
        self.rois.push(RoiStructure::from_mesh(id, metadata, mesh));
        id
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

    /// Applies `target = target <op> other` in voxel space when both ROIs are voxel-authoritative,
    /// or via continuous sparse-brick SDF in mesh space otherwise.
    pub fn boolean_op(
        &mut self,
        geom: &VolumeGeometry,
        target_id: RoiId,
        other_id: RoiId,
        op: BooleanOp,
    ) -> Result<()> {
        if target_id == other_id {
            return Err(MedError::InvalidRoi(
                "boolean target and other ROI must be distinct".to_string(),
            ));
        }
        let both_voxel = self
            .get(target_id)
            .is_some_and(|r| r.authoritative == RepresentationKind::Voxel)
            && self
                .get(other_id)
                .is_some_and(|r| r.authoritative == RepresentationKind::Voxel);
        if both_voxel {
            let other_mask = {
                let other = self.get_mut_or_err(other_id)?;
                other.ensure_voxel(geom)?.clone()
            };
            let target = self.get_mut_or_err(target_id)?;
            return target.mutate_voxel(geom, |mask| {
                let next = mask.boolean_op(&other_mask, op)?;
                *mask = next;
                Ok(())
            });
        }
        let other_mesh = {
            let other = self.get_mut_or_err(other_id)?;
            other.ensure_mesh(geom)?.clone()
        };
        let target = self.get_mut_or_err(target_id)?;
        target.apply_boolean_with_mesh(geom, &other_mesh, op)
    }
}
