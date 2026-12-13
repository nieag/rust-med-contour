use med_core::{Result, VolumeGeometry};

use crate::convert::sdf_mesh::{edt_3d_squared, smooth_sdf_3d, surface_nets_sdf};
use crate::mesh::TriangleMesh;
use crate::voxel::VoxelMask;

const INF_DIST_SQ: f32 = 1.0e20;

/// Extracts a smooth, watertight 3D triangle mesh from a `VoxelMask` on an ROI-local
/// isotropic continuous SDF grid using 3D Euclidean Distance Transform + Surface Nets.
pub fn voxel_to_mesh(mask: &VoxelMask) -> Result<TriangleMesh> {
    let Some((bmin, bmax)) = mask.bounding_box_ijk() else {
        return Ok(TriangleMesh::default());
    };

    let p0 = [
        bmin[0] as isize - 2,
        bmin[1] as isize - 2,
        bmin[2] as isize - 2,
    ];
    let p1 = [
        bmax[0] as isize + 2,
        bmax[1] as isize + 2,
        bmax[2] as isize + 2,
    ];
    let bx = (p1[0] - p0[0] + 1) as usize;
    let by = (p1[1] - p0[1] + 1) as usize;
    let bz = (p1[2] - p0[2] + 1) as usize;
    let box_total = bx * by * bz;

    let mut d_out = vec![INF_DIST_SQ; box_total];
    let mut d_in = vec![INF_DIST_SQ; box_total];

    for gz in 0..bz {
        let k = p0[2] + gz as isize;
        for gy in 0..by {
            let j = p0[1] + gy as isize;
            let row_base = gy * bx + gz * bx * by;
            for gx in 0..bx {
                let i = p0[0] + gx as isize;
                let inside =
                    i >= 0 && j >= 0 && k >= 0 && mask.get(i as usize, j as usize, k as usize);
                if inside {
                    d_out[row_base + gx] = 0.0;
                } else {
                    d_in[row_base + gx] = 0.0;
                }
            }
        }
    }

    let sp = mask.geometry.spacing_mm;
    edt_3d_squared(&mut d_out, [bx, by, bz], sp);
    edt_3d_squared(&mut d_in, [bx, by, bz], sp);

    let mut sdf_native = vec![0.0_f32; box_total];
    for idx in 0..box_total {
        sdf_native[idx] = d_out[idx].max(0.0).sqrt() - d_in[idx].max(0.0).sqrt();
    }

    let min_sp = sp[0].min(sp[1]).min(sp[2]);
    let desired_h = (min_sp * 0.5).clamp(0.5, 1.25);
    let phys_ext = [
        (bx - 1) as f64 * sp[0],
        (by - 1) as f64 * sp[1],
        (bz - 1) as f64 * sp[2],
    ];
    let max_ext = phys_ext[0].max(phys_ext[1]).max(phys_ext[2]).max(1.0);
    let h = desired_h.max(max_ext / 96.0);

    let lx = ((phys_ext[0] / h).ceil() as usize + 1).max(3);
    let ly = ((phys_ext[1] / h).ceil() as usize + 1).max(3);
    let lz = ((phys_ext[2] / h).ceil() as usize + 1).max(3);
    let local_dims = [lx, ly, lz];

    let local_origin = mask
        .geometry
        .ijk_to_lps([p0[0] as f64, p0[1] as f64, p0[2] as f64]);
    let local_geom = VolumeGeometry::with_direction(
        local_dims,
        local_origin,
        [h, h, h],
        mask.geometry.direction,
    )?;

    let mut local_sdf = resample_sdf_trilinear(&sdf_native, [bx, by, bz], sp, local_dims, h);
    smooth_sdf_3d(&mut local_sdf, local_dims);
    surface_nets_sdf(&local_sdf, &local_geom)
}

fn resample_sdf_trilinear(
    src: &[f32],
    src_dims: [usize; 3],
    src_sp: [f64; 3],
    dst_dims: [usize; 3],
    dst_h: f64,
) -> Vec<f32> {
    let [sx, sy, sz] = src_dims;
    let [dx, dy, dz] = dst_dims;
    let mut dst = vec![0.0_f32; dx * dy * dz];
    let s_xy = sx * sy;

    let sample = |i: usize, j: usize, k: usize| -> f32 { src[i + j * sx + k * s_xy] };

    for kz in 0..dz {
        let fz = ((kz as f64 * dst_h) / src_sp[2]).clamp(0.0, (sz - 1) as f64);
        let k0 = (fz.floor() as usize).min(sz - 1);
        let k1 = (k0 + 1).min(sz - 1);
        let tz = (fz - k0 as f64) as f32;

        for jy in 0..dy {
            let fy = ((jy as f64 * dst_h) / src_sp[1]).clamp(0.0, (sy - 1) as f64);
            let j0 = (fy.floor() as usize).min(sy - 1);
            let j1 = (j0 + 1).min(sy - 1);
            let ty = (fy - j0 as f64) as f32;
            let row_base = jy * dx + kz * dx * dy;

            for ix in 0..dx {
                let fx = ((ix as f64 * dst_h) / src_sp[0]).clamp(0.0, (sx - 1) as f64);
                let i0 = (fx.floor() as usize).min(sx - 1);
                let i1 = (i0 + 1).min(sx - 1);
                let tx = (fx - i0 as f64) as f32;

                let c000 = sample(i0, j0, k0);
                let c100 = sample(i1, j0, k0);
                let c010 = sample(i0, j1, k0);
                let c110 = sample(i1, j1, k0);
                let c001 = sample(i0, j0, k1);
                let c101 = sample(i1, j0, k1);
                let c011 = sample(i0, j1, k1);
                let c111 = sample(i1, j1, k1);

                let c00 = c000 + tx * (c100 - c000);
                let c10 = c010 + tx * (c110 - c010);
                let c01 = c001 + tx * (c101 - c001);
                let c11 = c011 + tx * (c111 - c011);

                let c0 = c00 + ty * (c10 - c00);
                let c1 = c01 + ty * (c11 - c01);

                dst[row_base + ix] = c0 + tz * (c1 - c0);
            }
        }
    }

    dst
}
