use std::io::{Read, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;

use med_core::{ImageVolume, MedError, Result, VolumeGeometry};
use med_roi::VoxelMask;

const NIFTI_HEADER_SIZE: usize = 348;

/// Reads a NIfTI-1 volume from `.nii` or gzipped `.nii.gz` bytes, converting RAS to LPS.
pub fn read_nifti_bytes(raw: &[u8]) -> Result<ImageVolume> {
    let bytes = decompress_if_gzip(raw)?;
    if bytes.len() < NIFTI_HEADER_SIZE {
        return Err(MedError::Format(format!(
            "NIfTI buffer too short: {} bytes",
            bytes.len()
        )));
    }

    let sizeof_hdr = read_i32_le(&bytes, 0);
    if sizeof_hdr != 348 {
        return Err(MedError::Format(format!(
            "unsupported NIfTI sizeof_hdr={sizeof_hdr} (expected 348 little-endian)"
        )));
    }

    let nx = read_i16_le(&bytes, 42).max(1) as usize;
    let ny = read_i16_le(&bytes, 44).max(1) as usize;
    let nz = read_i16_le(&bytes, 46).max(1) as usize;

    let datatype = read_i16_le(&bytes, 70);
    let pixdim_x = read_f32_le(&bytes, 80).abs().max(0.01) as f64;
    let pixdim_y = read_f32_le(&bytes, 84).abs().max(0.01) as f64;
    let pixdim_z = read_f32_le(&bytes, 88).abs().max(0.01) as f64;

    let vox_offset = (read_f32_le(&bytes, 108).round() as usize).max(352);
    let scl_slope = read_f32_le(&bytes, 112);
    let scl_inter = read_f32_le(&bytes, 116);
    let slope = if scl_slope.is_finite() && scl_slope.abs() > 1e-8 {
        scl_slope
    } else {
        1.0
    };
    let inter = if scl_inter.is_finite() {
        scl_inter
    } else {
        0.0
    };

    let sform_code = read_i16_le(&bytes, 254);
    let geom = if sform_code > 0 {
        let sx = [
            read_f32_le(&bytes, 280) as f64,
            read_f32_le(&bytes, 284) as f64,
            read_f32_le(&bytes, 288) as f64,
            read_f32_le(&bytes, 292) as f64,
        ];
        let sy = [
            read_f32_le(&bytes, 296) as f64,
            read_f32_le(&bytes, 300) as f64,
            read_f32_le(&bytes, 304) as f64,
            read_f32_le(&bytes, 308) as f64,
        ];
        let sz = [
            read_f32_le(&bytes, 312) as f64,
            read_f32_le(&bytes, 316) as f64,
            read_f32_le(&bytes, 320) as f64,
            read_f32_le(&bytes, 324) as f64,
        ];

        let col0 = [-sx[0], -sy[0], sz[0]];
        let col1 = [-sx[1], -sy[1], sz[1]];
        let col2 = [-sx[2], -sy[2], sz[2]];
        let sp0 = norm3(col0).max(1e-4);
        let sp1 = norm3(col1).max(1e-4);
        let sp2 = norm3(col2).max(1e-4);
        let dir = [
            [col0[0] / sp0, col0[1] / sp0, col0[2] / sp0],
            [col1[0] / sp1, col1[1] / sp1, col1[2] / sp1],
            [col2[0] / sp2, col2[1] / sp2, col2[2] / sp2],
        ];
        VolumeGeometry::with_direction([nx, ny, nz], [-sx[3], -sy[3], sz[3]], [sp0, sp1, sp2], dir)?
    } else {
        VolumeGeometry::axis_aligned(
            [nx, ny, nz],
            [0.0, 0.0, 0.0],
            [pixdim_x, pixdim_y, pixdim_z],
        )?
    };

    if bytes.len() < vox_offset {
        return Err(MedError::Format(
            "NIfTI file truncated before voxel payload".to_string(),
        ));
    }
    let payload = &bytes[vox_offset..];
    let count = nx * ny * nz;
    let voxels = decode_nifti_voxels(payload, datatype, count, slope, inter)?;

    ImageVolume::new(geom, voxels, "CT", "NIfTI-1 Volume")
}

/// Writes an `ImageVolume` as gzipped NIfTI-1 (`.nii.gz`) bytes with LPS->RAS sform.
pub fn write_nifti_gz_bytes(volume: &ImageVolume) -> Result<Vec<u8>> {
    let mut hdr = vec![0u8; 352];
    write_i32_le(&mut hdr, 0, 348);
    write_i16_le(&mut hdr, 40, 3);
    write_i16_le(&mut hdr, 42, volume.geometry.dims[0] as i16);
    write_i16_le(&mut hdr, 44, volume.geometry.dims[1] as i16);
    write_i16_le(&mut hdr, 46, volume.geometry.dims[2] as i16);
    write_i16_le(&mut hdr, 70, 16);
    write_i16_le(&mut hdr, 72, 32);

    write_f32_le(&mut hdr, 76, 1.0);
    write_f32_le(&mut hdr, 80, volume.geometry.spacing_mm[0] as f32);
    write_f32_le(&mut hdr, 84, volume.geometry.spacing_mm[1] as f32);
    write_f32_le(&mut hdr, 88, volume.geometry.spacing_mm[2] as f32);
    write_f32_le(&mut hdr, 108, 352.0);
    write_f32_le(&mut hdr, 112, 1.0);
    write_f32_le(&mut hdr, 116, 0.0);
    hdr[123] = 2;

    write_i16_le(&mut hdr, 254, 1);
    let sform = volume.geometry.to_ras_sform();
    for (c, off) in [0usize, 4, 8, 12].into_iter().enumerate() {
        write_f32_le(&mut hdr, 280 + off, sform[0][c]);
        write_f32_le(&mut hdr, 296 + off, sform[1][c]);
        write_f32_le(&mut hdr, 312 + off, sform[2][c]);
    }
    hdr[344..348].copy_from_slice(b"n+1\0");

    let mut raw = Vec::with_capacity(352 + volume.voxels.len() * 4);
    raw.extend_from_slice(&hdr);
    for &v in &volume.voxels {
        raw.extend_from_slice(&v.to_le_bytes());
    }

    let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw)
        .map_err(|e| MedError::Io(format!("gzip encode failed: {e}")))?;
    enc.finish()
        .map_err(|e| MedError::Io(format!("gzip finish failed: {e}")))
}

/// Writes a `VoxelMask` as a binary 0/1 `.nii.gz` segmentation volume aligned to `geom`.
pub fn write_nifti_mask_gz_bytes(mask: &VoxelMask, geom: &VolumeGeometry) -> Result<Vec<u8>> {
    let aligned;
    let src = if mask.geometry != *geom {
        aligned = mask.resample_to(geom)?;
        &aligned
    } else {
        mask
    };
    let [nx, ny, nz] = geom.dims;
    let mut voxels = Vec::with_capacity(nx * ny * nz);
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                voxels.push(if src.get(i, j, k) { 1.0 } else { 0.0 });
            }
        }
    }
    let vol = ImageVolume::new(geom.clone(), voxels, "SEG", "ROI Mask")?;
    write_nifti_gz_bytes(&vol)
}

/// Reads a binary mask `.nii` / `.nii.gz` into a `VoxelMask`.
pub fn read_nifti_mask_bytes(raw: &[u8]) -> Result<(VoxelMask, VolumeGeometry)> {
    let vol = read_nifti_bytes(raw)?;
    let [nx, ny, nz] = vol.geometry.dims;
    let mut mask = VoxelMask::new_empty(vol.geometry.clone())?;
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                if vol.get(i, j, k).unwrap_or(0.0) >= 0.5 {
                    mask.set(i, j, k, true);
                }
            }
        }
    }
    Ok((mask, vol.geometry))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_nifti_file(path: &Path) -> Result<ImageVolume> {
    let bytes = std::fs::read(path)
        .map_err(|e| MedError::Io(format!("failed reading {}: {e}", path.display())))?;
    read_nifti_bytes(&bytes)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn write_nifti_file(path: &Path, volume: &ImageVolume) -> Result<()> {
    let gz = write_nifti_gz_bytes(volume)?;
    std::fs::write(path, gz)
        .map_err(|e| MedError::Io(format!("failed writing {}: {e}", path.display())))
}

fn decompress_if_gzip(raw: &[u8]) -> Result<Vec<u8>> {
    if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        let mut dec = GzDecoder::new(raw);
        let mut out = Vec::new();
        dec.read_to_end(&mut out)
            .map_err(|e| MedError::Format(format!("gzip decode failed: {e}")))?;
        Ok(out)
    } else {
        Ok(raw.to_vec())
    }
}

fn decode_nifti_voxels(
    payload: &[u8],
    datatype: i16,
    count: usize,
    slope: f32,
    inter: f32,
) -> Result<Vec<f32>> {
    let mut out = Vec::with_capacity(count);
    match datatype {
        2 => {
            if payload.len() < count {
                return Err(MedError::Format("truncated uint8 NIfTI payload".into()));
            }
            for &b in &payload[..count] {
                out.push(b as f32 * slope + inter);
            }
        }
        4 => {
            if payload.len() < count * 2 {
                return Err(MedError::Format("truncated int16 NIfTI payload".into()));
            }
            for ch in payload[..count * 2].chunks_exact(2) {
                let v = i16::from_le_bytes([ch[0], ch[1]]) as f32;
                out.push(v * slope + inter);
            }
        }
        512 => {
            if payload.len() < count * 2 {
                return Err(MedError::Format("truncated uint16 NIfTI payload".into()));
            }
            for ch in payload[..count * 2].chunks_exact(2) {
                let v = u16::from_le_bytes([ch[0], ch[1]]) as f32;
                out.push(v * slope + inter);
            }
        }
        8 => {
            if payload.len() < count * 4 {
                return Err(MedError::Format("truncated int32 NIfTI payload".into()));
            }
            for ch in payload[..count * 4].chunks_exact(4) {
                let v = i32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) as f32;
                out.push(v * slope + inter);
            }
        }
        16 => {
            if payload.len() < count * 4 {
                return Err(MedError::Format("truncated float32 NIfTI payload".into()));
            }
            for ch in payload[..count * 4].chunks_exact(4) {
                let v = f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
                out.push(v * slope + inter);
            }
        }
        64 => {
            if payload.len() < count * 8 {
                return Err(MedError::Format("truncated float64 NIfTI payload".into()));
            }
            for ch in payload[..count * 8].chunks_exact(8) {
                let v = f64::from_le_bytes([ch[0], ch[1], ch[2], ch[3], ch[4], ch[5], ch[6], ch[7]])
                    as f32;
                out.push(v * slope + inter);
            }
        }
        other => {
            return Err(MedError::Format(format!(
                "unsupported NIfTI datatype code {other}"
            )));
        }
    }
    Ok(out)
}

#[inline]
fn norm3(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

#[inline]
fn read_i16_le(b: &[u8], off: usize) -> i16 {
    i16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn read_i32_le(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn read_f32_le(b: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn write_i16_le(b: &mut [u8], off: usize, v: i16) {
    b[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn write_i32_le(b: &mut [u8], off: usize, v: i32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn write_f32_le(b: &mut [u8], off: usize, v: f32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
