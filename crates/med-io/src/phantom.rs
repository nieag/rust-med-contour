use serde::{Deserialize, Serialize};

use med_core::{ImageVolume, Result, VolumeGeometry};
use med_roi::{RoiMetadata, RoiSet, RtRoiType, SparseSdfGrid};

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

/// Generates a synthetic CT `ImageVolume` and SDF-canonical `RoiSet` in LPS coordinates.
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

#[inline]
fn sphere_sdf(p: [f64; 3], center: [f64; 3], radius: f64) -> f32 {
    let dx = p[0] - center[0];
    let dy = p[1] - center[1];
    let dz = p[2] - center[2];
    ((dx * dx + dy * dy + dz * dz).sqrt() - radius) as f32
}

#[inline]
fn ellipsoid_sdf(p: [f64; 3], center: [f64; 3], radii: [f64; 3]) -> f32 {
    let dx = p[0] - center[0];
    let dy = p[1] - center[1];
    let dz = p[2] - center[2];
    let k0 = ((dx / radii[0]).powi(2) + (dy / radii[1]).powi(2) + (dz / radii[2]).powi(2)).sqrt();
    let k1 = ((dx / (radii[0] * radii[0])).powi(2)
        + (dy / (radii[1] * radii[1])).powi(2)
        + (dz / (radii[2] * radii[2])).powi(2))
    .sqrt();
    if k1 < 1e-9 {
        -radii[0].min(radii[1]).min(radii[2]) as f32
    } else {
        (k0 * (k0 - 1.0) / k1) as f32
    }
}

#[inline]
fn combine_capped_z(rad_sdf: f32, z: f64, z_min: f64, z_max: f64) -> f32 {
    let z_mid = 0.5 * (z_min + z_max);
    let half_h = 0.5 * (z_max - z_min);
    let dz = ((z - z_mid).abs() - half_h) as f32;
    rad_sdf.max(dz).min(0.0) + (rad_sdf.max(0.0).powi(2) + dz.max(0.0).powi(2)).sqrt()
}

#[inline]
fn pelvis_prostate_sdf(p: [f64; 3]) -> f32 {
    ellipsoid_sdf(p, [0.0, -4.0, -14.0], [18.0, 15.0, 16.0])
}

#[inline]
fn pelvis_bladder_sdf(p: [f64; 3]) -> f32 {
    ellipsoid_sdf(p, [0.0, -26.0, 16.0], [26.0, 20.0, 22.0])
}

#[inline]
fn pelvis_rectum_sdf(p: [f64; 3]) -> f32 {
    let yc = 22.0 + 4.0 * (p[2] * 0.04).sin();
    let dx = p[0];
    let dy = p[1] - yc;
    let k0 = ((dx / 13.5).powi(2) + (dy / 13.5).powi(2)).sqrt();
    let rad = ((k0 - 1.0) * 13.5) as f32;
    combine_capped_z(rad, p[2], -60.0, 50.0)
}

#[inline]
fn ellipse_z_sdf(p: [f64; 3], cx: f64, cy: f64, rx: f64, ry: f64, z0: f64, z1: f64) -> f32 {
    let dx = p[0] - cx;
    let dy = p[1] - cy;
    let k0 = ((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt();
    let k1 = ((dx / (rx * rx)).powi(2) + (dy / (ry * ry)).powi(2)).sqrt();
    let rad = if k1 < 1e-9 {
        -rx.min(ry) as f32
    } else {
        (k0 * (k0 - 1.0) / k1) as f32
    };
    combine_capped_z(rad, p[2], z0, z1)
}

#[inline]
fn pelvis_bone_sdf(p: [f64; 3]) -> f32 {
    let left_ilium = ellipse_z_sdf(p, 56.0, 6.0, 16.0, 34.0, -35.0, 55.0);
    let right_ilium = ellipse_z_sdf(p, -56.0, 6.0, 16.0, 34.0, -35.0, 55.0);
    let sacrum = ellipse_z_sdf(p, 0.0, 44.0, 24.0, 14.0, -45.0, 50.0);
    let femoral_l = sphere_sdf(p, [66.0, 2.0, -36.0], 17.0);
    let femoral_r = sphere_sdf(p, [-66.0, 2.0, -36.0], 17.0);
    left_ilium
        .min(right_ilium)
        .min(sacrum)
        .min(femoral_l)
        .min(femoral_r)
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

    for k in 0..dims[2] {
        for j in 0..dims[1] {
            for i in 0..dims[0] {
                let p = geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                let body_r = (p[0] / 108.0).powi(2) + (p[1] / 78.0).powi(2);
                if body_r > 1.0 {
                    continue;
                }

                let mut hu = if body_r > 0.78 { -90.0_f32 } else { 28.0_f32 };

                if pelvis_bone_sdf(p) <= 0.0 {
                    hu = 720.0;
                }
                if pelvis_bladder_sdf(p) <= 0.0 {
                    hu = 12.0;
                }
                if pelvis_prostate_sdf(p) <= 0.0 {
                    hu = 58.0;
                }
                if pelvis_rectum_sdf(p) <= 0.0 {
                    let yc = 22.0 + 4.0 * (p[2] * 0.04).sin();
                    let inner = (p[0] / 13.5).powi(2) + ((p[1] - yc) / 13.5).powi(2) <= 0.30;
                    hu = if inner { -220.0 } else { 42.0 };
                }

                hu += det_noise_hu(i, j, k, 5.0);
                vol.set(i, j, k, hu);
            }
        }
    }

    let mut rois = RoiSet::new();
    rois.add_sdf(
        RoiMetadata::new("Prostate_GTV", [245, 76, 76, 255], RtRoiType::Gtv),
        SparseSdfGrid::from_analytic_sdf(
            [-20.0, -21.0, -32.0],
            [20.0, 13.0, 4.0],
            pelvis_prostate_sdf,
        ),
    );
    rois.add_sdf(
        RoiMetadata::new("Bladder_OAR", [245, 196, 54, 255], RtRoiType::Oar),
        SparseSdfGrid::from_analytic_sdf(
            [-28.0, -48.0, -8.0],
            [28.0, -4.0, 40.0],
            pelvis_bladder_sdf,
        ),
    );
    rois.add_sdf(
        RoiMetadata::new("Rectum_OAR", [48, 208, 200, 255], RtRoiType::Oar),
        SparseSdfGrid::from_analytic_sdf(
            [-16.0, 3.0, -62.0],
            [16.0, 41.0, 52.0],
            pelvis_rectum_sdf,
        ),
    );
    rois.add_sdf(
        RoiMetadata::new("PelvicBone", [168, 138, 255, 255], RtRoiType::Other),
        SparseSdfGrid::from_analytic_sdf(
            [-86.0, -30.0, -56.0],
            [86.0, 62.0, 58.0],
            pelvis_bone_sdf,
        ),
    );

    Ok((vol, rois))
}

#[inline]
fn thorax_lung_left_sdf(p: [f64; 3]) -> f32 {
    ellipsoid_sdf(p, [60.0, 2.0, 0.0], [42.0, 56.0, 68.0])
}

#[inline]
fn thorax_lung_right_sdf(p: [f64; 3]) -> f32 {
    ellipsoid_sdf(p, [-60.0, 2.0, 0.0], [42.0, 56.0, 68.0])
}

#[inline]
fn thorax_heart_sdf(p: [f64; 3]) -> f32 {
    ellipsoid_sdf(p, [14.0, -22.0, -10.0], [34.0, 30.0, 36.0])
}

#[inline]
fn thorax_tumor_sdf(p: [f64; 3]) -> f32 {
    sphere_sdf(p, [66.0, -6.0, 8.0], 16.0)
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

    for k in 0..dims[2] {
        for j in 0..dims[1] {
            for i in 0..dims[0] {
                let p = geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                let body_r = (p[0] / 138.0).powi(2) + (p[1] / 96.0).powi(2);
                if body_r > 1.0 {
                    continue;
                }

                let mut hu = if body_r > 0.80 { -90.0_f32 } else { 32.0_f32 };

                if thorax_lung_left_sdf(p) <= 0.0 || thorax_lung_right_sdf(p) <= 0.0 {
                    hu = -760.0;
                }
                if thorax_heart_sdf(p) <= 0.0 {
                    hu = 48.0;
                }
                if (p[0] / 16.0).powi(2) + ((p[1] - 54.0) / 16.0).powi(2) <= 1.0 {
                    hu = 680.0;
                }
                if thorax_tumor_sdf(p) <= 0.0 {
                    hu = 44.0;
                }

                hu += det_noise_hu(i, j, k, 6.0);
                vol.set(i, j, k, hu);
            }
        }
    }

    let mut rois = RoiSet::new();
    rois.add_sdf(
        RoiMetadata::new("Lung_GTV", [245, 76, 76, 255], RtRoiType::Gtv),
        SparseSdfGrid::from_analytic_sdf(
            [48.0, -24.0, -10.0],
            [84.0, 12.0, 26.0],
            thorax_tumor_sdf,
        ),
    );
    rois.add_sdf(
        RoiMetadata::new("Heart_OAR", [245, 196, 54, 255], RtRoiType::Oar),
        SparseSdfGrid::from_analytic_sdf(
            [-22.0, -54.0, -48.0],
            [50.0, 10.0, 28.0],
            thorax_heart_sdf,
        ),
    );
    rois.add_sdf(
        RoiMetadata::new("LeftLung_OAR", [48, 208, 200, 255], RtRoiType::Oar),
        SparseSdfGrid::from_analytic_sdf(
            [16.0, -56.0, -70.0],
            [104.0, 60.0, 70.0],
            thorax_lung_left_sdf,
        ),
    );

    Ok((vol, rois))
}

#[inline]
fn cal_sphere_sdf(p: [f64; 3]) -> f32 {
    sphere_sdf(p, [0.0, 0.0, 0.0], 24.0)
}

#[inline]
fn cal_cyl_sdf(p: [f64; 3]) -> f32 {
    let rad = (((p[0] - 36.0).powi(2) + (p[1] - 10.0).powi(2)).sqrt() - 12.0) as f32;
    combine_capped_z(rad, p[2], -30.0, 30.0)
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

    for k in 0..dims[2] {
        for j in 0..dims[1] {
            for i in 0..dims[0] {
                let p = geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                if p[0] * p[0] + p[1] * p[1] > 76.0_f64.powi(2) {
                    continue;
                }
                let mut hu = 20.0_f32;
                if cal_sphere_sdf(p) <= 0.0 {
                    hu = 140.0;
                }
                if cal_cyl_sdf(p) <= 0.0 {
                    hu = 95.0;
                }
                vol.set(i, j, k, hu);
            }
        }
    }

    let mut rois = RoiSet::new();
    rois.add_sdf(
        RoiMetadata::new("CalSphere_24mm", [245, 76, 76, 255], RtRoiType::Gtv),
        SparseSdfGrid::from_analytic_sdf([-26.0, -26.0, -26.0], [26.0, 26.0, 26.0], cal_sphere_sdf),
    );
    rois.add_sdf(
        RoiMetadata::new("CalCylinder", [48, 208, 200, 255], RtRoiType::Oar),
        SparseSdfGrid::from_analytic_sdf([22.0, -4.0, -32.0], [50.0, 24.0, 32.0], cal_cyl_sdf),
    );
    Ok((vol, rois))
}
