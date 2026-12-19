const INF_DIST_SQ: f32 = 1.0e20;

/// Exact linear-time O(N) anisotropic 3D squared Euclidean distance transform.
///
/// Seeds must be initialized to `0.0` and non-seeds to a large sentinel `>= 1.0e19`.
pub fn edt_3d_squared(field: &mut [f32], dims: [usize; 3], spacing_mm: [f64; 3]) {
    let [nx, ny, nz] = dims;
    if nx == 0 || ny == 0 || nz == 0 || field.len() != nx * ny * nz {
        return;
    }

    let max_dim = nx.max(ny).max(nz);
    let mut line_in = vec![0.0_f32; max_dim];
    let mut line_out = vec![0.0_f32; max_dim];
    let mut v = vec![0usize; max_dim];
    let mut z = vec![0.0_f32; max_dim + 1];

    let sx = spacing_mm[0] as f32;
    let sy = spacing_mm[1] as f32;
    let sz = spacing_mm[2] as f32;

    for kz in 0..nz {
        for jy in 0..ny {
            let base = jy * nx + kz * nx * ny;
            line_in[..nx].copy_from_slice(&field[base..(base + nx)]);
            edt_1d(&line_in[..nx], &mut line_out[..nx], sx, &mut v, &mut z);
            field[base..(base + nx)].copy_from_slice(&line_out[..nx]);
        }
    }

    for kz in 0..nz {
        for ix in 0..nx {
            let slice_base = ix + kz * nx * ny;
            for jy in 0..ny {
                line_in[jy] = field[slice_base + jy * nx];
            }
            edt_1d(&line_in[..ny], &mut line_out[..ny], sy, &mut v, &mut z);
            for jy in 0..ny {
                field[slice_base + jy * nx] = line_out[jy];
            }
        }
    }

    let xy = nx * ny;
    for jy in 0..ny {
        for ix in 0..nx {
            let col_base = ix + jy * nx;
            for kz in 0..nz {
                line_in[kz] = field[col_base + kz * xy];
            }
            edt_1d(&line_in[..nz], &mut line_out[..nz], sz, &mut v, &mut z);
            for kz in 0..nz {
                field[col_base + kz * xy] = line_out[kz];
            }
        }
    }
}

fn edt_1d(input: &[f32], output: &mut [f32], spacing: f32, v: &mut [usize], z: &mut [f32]) {
    let n = input.len();
    if n == 0 {
        return;
    }
    let s2 = spacing * spacing;
    let mut k = 0usize;
    let mut seeded = false;

    for (q, &fq) in input.iter().enumerate() {
        if fq >= INF_DIST_SQ * 0.5 {
            continue;
        }
        if !seeded {
            v[0] = q;
            z[0] = f32::NEG_INFINITY;
            z[1] = f32::INFINITY;
            seeded = true;
            continue;
        }
        loop {
            let r = v[k];
            let fr = input[r];
            let qf = q as f32;
            let rf = r as f32;
            let num = (fq - fr) / s2 + qf * qf - rf * rf;
            let denom = 2.0 * (qf - rf);
            let s = num / denom;
            if s <= z[k] {
                if k == 0 {
                    v[0] = q;
                    z[0] = f32::NEG_INFINITY;
                    z[1] = f32::INFINITY;
                    break;
                }
                k -= 1;
            } else {
                k += 1;
                v[k] = q;
                z[k] = s;
                z[k + 1] = f32::INFINITY;
                break;
            }
        }
    }

    if !seeded {
        output.fill(INF_DIST_SQ);
        return;
    }

    let mut cur = 0usize;
    for (q, out) in output.iter_mut().enumerate() {
        let qf = q as f32;
        while z[cur + 1] < qf {
            cur += 1;
        }
        let r = v[cur];
        let d = qf - r as f32;
        *out = input[r] + s2 * d * d;
    }
}

/// Applies one separable 3-tap binomial smoothing pass (`[0.25, 0.5, 0.25]`) to interior samples.
pub fn smooth_sdf_3d(sdf: &mut [f32], dims: [usize; 3]) {
    let [nx, ny, nz] = dims;
    if nx < 3 || ny < 3 || nz < 3 || sdf.len() != nx * ny * nz {
        return;
    }
    let mut tmp = sdf.to_vec();

    for kz in 1..(nz - 1) {
        for jy in 1..(ny - 1) {
            let base = jy * nx + kz * nx * ny;
            for ix in 1..(nx - 1) {
                tmp[base + ix] =
                    0.25 * sdf[base + ix - 1] + 0.5 * sdf[base + ix] + 0.25 * sdf[base + ix + 1];
            }
        }
    }
    sdf.copy_from_slice(&tmp);

    for kz in 1..(nz - 1) {
        for jy in 1..(ny - 1) {
            let base = jy * nx + kz * nx * ny;
            for ix in 1..(nx - 1) {
                tmp[base + ix] =
                    0.25 * sdf[base + ix - nx] + 0.5 * sdf[base + ix] + 0.25 * sdf[base + ix + nx];
            }
        }
    }
    sdf.copy_from_slice(&tmp);

    let xy = nx * ny;
    for kz in 1..(nz - 1) {
        for jy in 1..(ny - 1) {
            let base = jy * nx + kz * xy;
            for ix in 1..(nx - 1) {
                tmp[base + ix] =
                    0.25 * sdf[base + ix - xy] + 0.5 * sdf[base + ix] + 0.25 * sdf[base + ix + xy];
            }
        }
    }
    sdf.copy_from_slice(&tmp);
}
