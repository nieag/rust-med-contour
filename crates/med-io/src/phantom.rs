use serde::{Deserialize, Serialize};

use med_core::{ImageVolume, Result, VolumeGeometry};
use med_roi::{RoiMetadata, RoiSet, RtRoiType, VoxelMask, voxel_to_contour, voxel_to_mesh};

/// Built-in deterministic medical imaging phantoms for testing, demos, and QA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhantomKind {
    Pelvis,
    Thorax,
    Calibration,
}

impl PhantomKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pelvis => "pelvis",
            Self::Thorax => "thorax",
            Self::Calibration => "calibration",
        }
    }
}

/// Generates a synthetic CT `ImageVolume` and multi-backend `RoiSet` in LPS coordinates.
pub fn generate_phantom(kind: PhantomKind) -> Result<(ImageVolume, RoiSet)> {
    match kind {
        PhantomKind::Pelvis => generate_pelvis(),
        PhantomKind::Thorax => generate_thorax(),
        PhantomKind::Calibration => generate_calibration(),
    }
}

#[inline]
fn det_noise_hu(i: usize, j: usize, k: usize, amp: f32) -> f32 {
    let mut h = (i as u32).wrapping_mul(374_761_393)
        ^ (j as u32).wrapping_mul(668_265_263)
        ^ (k as u32).wrapping_mul(2_147_483_647);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    let unit = ((h >> 8) & 0xFFFF) as f32 / 65535.0;
    (unit - 0.5) * 2.0 * amp
}

fn generate_pelvis() -> Result<(ImageVolume, RoiSet)> {
    let dims = [128, 128, 64];
    let spacing = [2.0, 2.0, 2.5];
    let origin = [
        -((dims[0] - 1) as f64) * 0.5 * spacing[0],
        -((dims[1] - 1) as f64) * 0.5 * spacing[1],
        -((dims[2] - 1) as f64) * 0.5 * spacing[2],
    ];
    let geom = VolumeGeometry::axis_aligned(dims, origin, spacing)?;
    let mut vol = ImageVolume::filled(geom.clone(), -1000.0, "CT", "Synthetic Pelvis Phantom")?;

    let mut prostate_mask = VoxelMask::new_empty(geom.clone())?;
    let mut bladder_mask = VoxelMask::new_empty(geom.clone())?;
    let mut rectum_mask = VoxelMask::new_empty(geom.clone())?;
    let mut bone_mask = VoxelMask::new_empty(geom.clone())?;

    for k in 0..dims[2] {
        for j in 0..dims[1] {
            for i in 0..dims[0] {
                let [x, y, z] = geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                let body_r = (x / 108.0).powi(2) + (y / 78.0).powi(2);
                if body_r > 1.0 {
                    continue;
                }

                let mut hu = if body_r > 0.78 { -90.0_f32 } else { 28.0_f32 };

                let left_ilium = ((x - 56.0) / 16.0).powi(2) + ((y - 6.0) / 34.0).powi(2) <= 1.0
                    && z > -35.0
                    && z < 55.0;
                let right_ilium = ((x + 56.0) / 16.0).powi(2) + ((y - 6.0) / 34.0).powi(2) <= 1.0
                    && z > -35.0
                    && z < 55.0;
                let sacrum = (x / 24.0).powi(2) + ((y - 44.0) / 14.0).powi(2) <= 1.0
                    && z > -45.0
                    && z < 50.0;
                let femoral_l =
                    (x - 66.0).powi(2) + (y - 2.0).powi(2) + (z + 36.0).powi(2) <= 17.0_f64.powi(2);
                let femoral_r =
                    (x + 66.0).powi(2) + (y - 2.0).powi(2) + (z + 36.0).powi(2) <= 17.0_f64.powi(2);

                if left_ilium || right_ilium || sacrum || femoral_l || femoral_r {
                    hu = 720.0;
                    bone_mask.set(i, j, k, true);
                }

                let bladder_d =
                    (x / 26.0).powi(2) + ((y + 26.0) / 20.0).powi(2) + ((z - 16.0) / 22.0).powi(2);
                if bladder_d <= 1.0 {
                    hu = 12.0;
                    bladder_mask.set(i, j, k, true);
                }

                let prostate_d =
                    (x / 18.0).powi(2) + ((y + 4.0) / 15.0).powi(2) + ((z + 14.0) / 16.0).powi(2);
                if prostate_d <= 1.0 {
                    hu = 58.0;
                    prostate_mask.set(i, j, k, true);
                }

                let rect_y_center = 22.0 + 4.0 * (z * 0.04).sin();
                let rect_r2 = (x / 13.5).powi(2) + ((y - rect_y_center) / 13.5).powi(2);
                if rect_r2 <= 1.0 && z > -60.0 && z < 50.0 {
                    hu = if rect_r2 <= 0.30 { -220.0 } else { 42.0 };
                    rectum_mask.set(i, j, k, true);
                }

                hu += det_noise_hu(i, j, k, 5.0);
                vol.set(i, j, k, hu);
            }
        }
    }

    let mut rois = RoiSet::new();
    let prostate_contours = voxel_to_contour(&prostate_mask, &geom)?;
    rois.add_contour(
        RoiMetadata::new("Prostate_GTV", [245, 76, 76, 255], RtRoiType::Gtv),
        prostate_contours,
    );
    rois.add_voxel(
        RoiMetadata::new("Bladder_OAR", [245, 196, 54, 255], RtRoiType::Oar),
        bladder_mask,
    );
    let mut rectum_mesh = voxel_to_mesh(&rectum_mask)?;
    rectum_mesh.taubin_smooth(2, 0.5, -0.53);
    rois.add_mesh(
        RoiMetadata::new("Rectum_OAR", [48, 208, 200, 255], RtRoiType::Oar),
        rectum_mesh,
    );
    rois.add_voxel(
        RoiMetadata::new("PelvicBone", [168, 138, 255, 255], RtRoiType::Other),
        bone_mask,
    );

    Ok((vol, rois))
}

fn generate_thorax() -> Result<(ImageVolume, RoiSet)> {
    let dims = [128, 128, 64];
    let spacing = [2.5, 2.5, 2.5];
    let origin = [
        -((dims[0] - 1) as f64) * 0.5 * spacing[0],
        -((dims[1] - 1) as f64) * 0.5 * spacing[1],
        -((dims[2] - 1) as f64) * 0.5 * spacing[2],
    ];
    let geom = VolumeGeometry::axis_aligned(dims, origin, spacing)?;
    let mut vol = ImageVolume::filled(geom.clone(), -1000.0, "CT", "Synthetic Thorax Phantom")?;

    let mut tumor_mask = VoxelMask::new_empty(geom.clone())?;
    let mut lung_mask = VoxelMask::new_empty(geom.clone())?;
    let mut heart_mask = VoxelMask::new_empty(geom.clone())?;

    for k in 0..dims[2] {
        for j in 0..dims[1] {
            for i in 0..dims[0] {
                let [x, y, z] = geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                let body_r = (x / 138.0).powi(2) + (y / 96.0).powi(2);
                if body_r > 1.0 {
                    continue;
                }

                let mut hu = if body_r > 0.80 { -90.0_f32 } else { 32.0_f32 };

                let left_lung =
                    ((x - 60.0) / 42.0).powi(2) + ((y - 2.0) / 56.0).powi(2) + (z / 68.0).powi(2)
                        <= 1.0;
                let right_lung =
                    ((x + 60.0) / 42.0).powi(2) + ((y - 2.0) / 56.0).powi(2) + (z / 68.0).powi(2)
                        <= 1.0;
                if left_lung || right_lung {
                    hu = -760.0;
                    if left_lung {
                        lung_mask.set(i, j, k, true);
                    }
                }

                let heart_d = ((x - 14.0) / 34.0).powi(2)
                    + ((y + 22.0) / 30.0).powi(2)
                    + ((z + 10.0) / 36.0).powi(2);
                if heart_d <= 1.0 {
                    hu = 48.0;
                    heart_mask.set(i, j, k, true);
                }

                let spine_d = (x / 16.0).powi(2) + ((y - 54.0) / 16.0).powi(2);
                if spine_d <= 1.0 {
                    hu = 680.0;
                }

                let tumor_d = (x - 66.0).powi(2) + (y + 6.0).powi(2) + (z - 8.0).powi(2);
                if tumor_d <= 16.0_f64.powi(2) {
                    hu = 44.0;
                    tumor_mask.set(i, j, k, true);
                }

                hu += det_noise_hu(i, j, k, 6.0);
                vol.set(i, j, k, hu);
            }
        }
    }

    let mut rois = RoiSet::new();
    let tumor_contours = voxel_to_contour(&tumor_mask, &geom)?;
    rois.add_contour(
        RoiMetadata::new("Lung_GTV", [245, 76, 76, 255], RtRoiType::Gtv),
        tumor_contours,
    );
    let mut heart_mesh = voxel_to_mesh(&heart_mask)?;
    heart_mesh.taubin_smooth(2, 0.5, -0.53);
    rois.add_mesh(
        RoiMetadata::new("Heart_OAR", [245, 196, 54, 255], RtRoiType::Oar),
        heart_mesh,
    );
    rois.add_voxel(
        RoiMetadata::new("LeftLung_OAR", [48, 208, 200, 255], RtRoiType::Oar),
        lung_mask,
    );

    Ok((vol, rois))
}

fn generate_calibration() -> Result<(ImageVolume, RoiSet)> {
    let dims = [96, 96, 96];
    let spacing = [2.0, 2.0, 2.0];
    let origin = [
        -((dims[0] - 1) as f64) * 0.5 * spacing[0],
        -((dims[1] - 1) as f64) * 0.5 * spacing[1],
        -((dims[2] - 1) as f64) * 0.5 * spacing[2],
    ];
    let geom = VolumeGeometry::axis_aligned(dims, origin, spacing)?;
    let mut vol = ImageVolume::filled(geom.clone(), -1000.0, "CT", "Analytic Calibration Phantom")?;
    let mut sphere_mask = VoxelMask::new_empty(geom.clone())?;
    let mut cyl_mask = VoxelMask::new_empty(geom.clone())?;

    for k in 0..dims[2] {
        for j in 0..dims[1] {
            for i in 0..dims[0] {
                let [x, y, z] = geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                let body_r2 = x * x + y * y;
                if body_r2 > 76.0_f64.powi(2) {
                    continue;
                }
                let mut hu = 20.0_f32;
                if x * x + y * y + z * z <= 24.0_f64.powi(2) {
                    hu = 140.0;
                    sphere_mask.set(i, j, k, true);
                }
                if (x - 36.0).powi(2) + (y - 10.0).powi(2) <= 12.0_f64.powi(2) && z.abs() <= 30.0 {
                    hu = 95.0;
                    cyl_mask.set(i, j, k, true);
                }
                vol.set(i, j, k, hu);
            }
        }
    }

    let mut rois = RoiSet::new();
    rois.add_voxel(
        RoiMetadata::new("CalSphere_24mm", [245, 76, 76, 255], RtRoiType::Gtv),
        sphere_mask,
    );
    let cyl_contours = voxel_to_contour(&cyl_mask, &geom)?;
    rois.add_contour(
        RoiMetadata::new("CalCylinder", [48, 208, 200, 255], RtRoiType::Oar),
        cyl_contours,
    );
    Ok((vol, rois))
}
