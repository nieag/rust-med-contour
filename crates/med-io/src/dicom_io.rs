use std::collections::HashMap;
use std::io::Cursor;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

use dicom_core::value::{DataSetSequence, PrimitiveValue};
use dicom_core::{DataElement, VR};
use dicom_dictionary_std::{tags, uids};
use dicom_object::{FileMetaTableBuilder, InMemDicomObject, from_reader};
use glam::DVec3;

use med_core::{ImageVolume, MedError, Result, VolumeGeometry};
use med_roi::{
    ContourPolygon, ContourSet, RepresentationKind, RoiMetadata, RoiSet, RtRoiType, mesh_to_contour,
};

const RT_STRUCTURE_SET_STORAGE_UID: &str = "1.2.840.10008.5.1.4.1.1.481.3";
const CT_IMAGE_STORAGE_UID: &str = "1.2.840.10008.5.1.4.1.1.2";

/// Encodes all ROIs in `rois` into a DICOM Part 10 RTSTRUCT file buffer.
pub fn write_rtstruct_bytes(volume: &ImageVolume, rois: &mut RoiSet) -> Result<Vec<u8>> {
    let mut ss_items = Vec::with_capacity(rois.rois.len());
    let mut rc_items = Vec::with_capacity(rois.rois.len());
    let mut obs_items = Vec::with_capacity(rois.rois.len());

    let frame_uid = "1.2.826.0.1.3680043.8.498.1001";

    for (idx, roi) in rois.rois.iter_mut().enumerate() {
        let roi_num = (idx + 1) as i32;
        let roi_num_str = roi_num.to_string();
        let meta = roi.metadata.clone();
        let is_oblique_contour = roi.authoritative == RepresentationKind::Contour
            && roi.ensure_contour(&volume.geometry)?.basis.is_some();
        let resliced;
        let contours = if is_oblique_contour {
            let mesh = roi.ensure_mesh(&volume.geometry)?.clone();
            resliced = mesh_to_contour(&mesh, &volume.geometry)?;
            &resliced
        } else {
            roi.ensure_contour(&volume.geometry)?
        };

        ss_items.push(InMemDicomObject::from_element_iter([
            DataElement::new(tags::ROI_NUMBER, VR::IS, roi_num_str.as_str()),
            DataElement::new(tags::REFERENCED_FRAME_OF_REFERENCE_UID, VR::UI, frame_uid),
            DataElement::new(tags::ROI_NAME, VR::LO, meta.name.as_str()),
            DataElement::new(tags::ROI_GENERATION_ALGORITHM, VR::CS, "SEMIAUTOMATIC"),
        ]));

        let mut contour_seq_items = Vec::new();
        let mut c_num = 1i32;
        for polys in contours.slices.values() {
            for poly in polys {
                if poly.points_lps.len() < 3 {
                    continue;
                }
                let coords: String = poly
                    .points_lps
                    .iter()
                    .map(|p| format!("{:.4}\\{:.4}\\{:.4}", p[0], p[1], p[2]))
                    .collect::<Vec<_>>()
                    .join("\\");
                contour_seq_items.push(InMemDicomObject::from_element_iter([
                    DataElement::new(tags::CONTOUR_NUMBER, VR::IS, c_num.to_string()),
                    DataElement::new(tags::CONTOUR_GEOMETRIC_TYPE, VR::CS, "CLOSED_PLANAR"),
                    DataElement::new(
                        tags::NUMBER_OF_CONTOUR_POINTS,
                        VR::IS,
                        poly.points_lps.len().to_string(),
                    ),
                    DataElement::new(tags::CONTOUR_DATA, VR::DS, coords),
                ]));
                c_num += 1;
            }
        }

        let color_str = format!("{}\\{}\\{}", meta.color[0], meta.color[1], meta.color[2]);
        rc_items.push(InMemDicomObject::from_element_iter([
            DataElement::new(tags::ROI_DISPLAY_COLOR, VR::IS, color_str),
            DataElement::new(
                tags::CONTOUR_SEQUENCE,
                VR::SQ,
                DataSetSequence::from(contour_seq_items),
            ),
            DataElement::new(tags::REFERENCED_ROI_NUMBER, VR::IS, roi_num_str.as_str()),
        ]));

        obs_items.push(InMemDicomObject::from_element_iter([
            DataElement::new(tags::OBSERVATION_NUMBER, VR::IS, roi_num_str.as_str()),
            DataElement::new(tags::REFERENCED_ROI_NUMBER, VR::IS, roi_num_str.as_str()),
            DataElement::new(
                tags::RTROI_INTERPRETED_TYPE,
                VR::CS,
                meta.rt_type.as_dicom_str(),
            ),
        ]));
    }

    let obj = InMemDicomObject::from_element_iter([
        DataElement::new(tags::SOP_CLASS_UID, VR::UI, RT_STRUCTURE_SET_STORAGE_UID),
        DataElement::new(
            tags::SOP_INSTANCE_UID,
            VR::UI,
            "1.2.826.0.1.3680043.8.498.2001",
        ),
        DataElement::new(tags::MODALITY, VR::CS, "RTSTRUCT"),
        DataElement::new(
            tags::SERIES_DESCRIPTION,
            VR::LO,
            volume.series_description.as_str(),
        ),
        DataElement::new(tags::STRUCTURE_SET_LABEL, VR::SH, "MEDCONTOUR"),
        DataElement::new(tags::STRUCTURE_SET_NAME, VR::LO, "rust-med-contour"),
        DataElement::new(
            tags::STRUCTURE_SET_ROI_SEQUENCE,
            VR::SQ,
            DataSetSequence::from(ss_items),
        ),
        DataElement::new(
            tags::ROI_CONTOUR_SEQUENCE,
            VR::SQ,
            DataSetSequence::from(rc_items),
        ),
        DataElement::new(
            tags::RTROI_OBSERVATIONS_SEQUENCE,
            VR::SQ,
            DataSetSequence::from(obs_items),
        ),
    ]);

    let file_obj = obj
        .with_meta(
            FileMetaTableBuilder::new()
                .transfer_syntax(uids::EXPLICIT_VR_LITTLE_ENDIAN)
                .media_storage_sop_class_uid(RT_STRUCTURE_SET_STORAGE_UID)
                .media_storage_sop_instance_uid("1.2.826.0.1.3680043.8.498.2001"),
        )
        .map_err(|e| MedError::Format(format!("RTSTRUCT meta build failed: {e}")))?;

    let mut buf = Vec::new();
    file_obj
        .write_all(&mut buf)
        .map_err(|e| MedError::Format(format!("RTSTRUCT write failed: {e}")))?;
    Ok(buf)
}

/// Parses a DICOM RTSTRUCT file into a `RoiSet` mapped to `geom` axial slices.
pub fn read_rtstruct_bytes(bytes: &[u8], geom: &VolumeGeometry) -> Result<RoiSet> {
    let obj = from_reader(Cursor::new(bytes))
        .map_err(|e| MedError::Format(format!("DICOM RTSTRUCT parse failed: {e}")))?;

    let mut names: HashMap<i32, String> = HashMap::new();
    if let Ok(elem) = obj.element(tags::STRUCTURE_SET_ROI_SEQUENCE)
        && let Some(items) = elem.items()
    {
        for item in items {
            let num = item
                .element(tags::ROI_NUMBER)
                .ok()
                .and_then(|e| e.to_str().ok())
                .and_then(|s| s.trim().parse::<i32>().ok());
            let name = item
                .element(tags::ROI_NAME)
                .ok()
                .and_then(|e| e.to_str().ok())
                .map(|s| s.trim().to_string());
            if let (Some(n), Some(nm)) = (num, name) {
                names.insert(n, nm);
            }
        }
    }

    let mut types: HashMap<i32, RtRoiType> = HashMap::new();
    if let Ok(elem) = obj.element(tags::RTROI_OBSERVATIONS_SEQUENCE)
        && let Some(items) = elem.items()
    {
        for item in items {
            let num = item
                .element(tags::REFERENCED_ROI_NUMBER)
                .ok()
                .and_then(|e| e.to_str().ok())
                .and_then(|s| s.trim().parse::<i32>().ok());
            let rtype = item
                .element(tags::RTROI_INTERPRETED_TYPE)
                .ok()
                .and_then(|e| e.to_str().ok())
                .map(|s| RtRoiType::from_dicom_str(&s));
            if let (Some(n), Some(rt)) = (num, rtype) {
                types.insert(n, rt);
            }
        }
    }

    let mut rois = RoiSet::new();
    let rc_elem = obj
        .element(tags::ROI_CONTOUR_SEQUENCE)
        .map_err(|e| MedError::Format(format!("missing ROIContourSequence: {e}")))?;
    let rc_items = rc_elem
        .items()
        .ok_or_else(|| MedError::Format("invalid ROIContourSequence: not a sequence".into()))?;

    for rc in rc_items {
        let num = rc
            .element(tags::REFERENCED_ROI_NUMBER)
            .ok()
            .and_then(|e| e.to_str().ok())
            .and_then(|s| s.trim().parse::<i32>().ok())
            .unwrap_or(0);
        let name = names
            .get(&num)
            .cloned()
            .unwrap_or_else(|| format!("ROI_{num}"));
        let rt_type = types.get(&num).copied().unwrap_or(RtRoiType::Other);
        let color = parse_display_color(rc).unwrap_or([245, 76, 76, 255]);

        let mut contours = ContourSet::new();
        if let Ok(cseq_elem) = rc.element(tags::CONTOUR_SEQUENCE)
            && let Some(citems) = cseq_elem.items()
        {
            for citem in citems {
                if let Ok(cdata_elem) = citem.element(tags::CONTOUR_DATA)
                    && let Ok(vals) = cdata_elem.to_multi_float64()
                {
                    let mut pts = Vec::with_capacity(vals.len() / 3);
                    for triple in vals.chunks_exact(3) {
                        pts.push([triple[0], triple[1], triple[2]]);
                    }
                    if pts.len() >= 3 {
                        let k = geom.lps_to_ijk(pts[0])[2].round() as i32;
                        contours.add_polygon(k, ContourPolygon::new(pts));
                    }
                }
            }
        }
        rois.add_contour(RoiMetadata::new(name, color, rt_type), contours);
    }

    Ok(rois)
}

/// Encodes an `ImageVolume` as a series of DICOM Part 10 CT Image Storage slices.
pub fn write_dicom_ct_series_bytes(volume: &ImageVolume) -> Result<Vec<Vec<u8>>> {
    let [nx, ny, nz] = volume.geometry.dims;
    let [dx, dy, dz] = volume.geometry.spacing_mm;
    let d = &volume.geometry.direction;
    let iop = format!(
        "{:.6}\\{:.6}\\{:.6}\\{:.6}\\{:.6}\\{:.6}",
        d[0][0], d[0][1], d[0][2], d[1][0], d[1][1], d[1][2]
    );
    let ps = format!("{dy:.6}\\{dx:.6}");
    let series_uid = "1.2.826.0.1.3680043.8.498.3001";
    let intercept = -1024.0_f64;
    let slope = 1.0_f64;

    let mut out = Vec::with_capacity(nz);
    for k in 0..nz {
        let ipp = volume.geometry.ijk_to_lps([0.0, 0.0, k as f64]);
        let ipp_str = format!("{:.4}\\{:.4}\\{:.4}", ipp[0], ipp[1], ipp[2]);
        let sop_uid = format!("1.2.826.0.1.3680043.8.498.3001.{}", k + 1);

        let mut pixel_bytes = Vec::with_capacity(nx * ny * 2);
        for j in 0..ny {
            for i in 0..nx {
                let hu = volume.get(i, j, k).unwrap_or(-1000.0) as f64;
                let stored = ((hu - intercept) / slope).round().clamp(-32768.0, 32767.0) as i16;
                pixel_bytes.extend_from_slice(&stored.to_le_bytes());
            }
        }

        let obj = InMemDicomObject::from_element_iter([
            DataElement::new(tags::SOP_CLASS_UID, VR::UI, CT_IMAGE_STORAGE_UID),
            DataElement::new(tags::SOP_INSTANCE_UID, VR::UI, sop_uid.as_str()),
            DataElement::new(tags::MODALITY, VR::CS, volume.modality.as_str()),
            DataElement::new(tags::SERIES_INSTANCE_UID, VR::UI, series_uid),
            DataElement::new(
                tags::SERIES_DESCRIPTION,
                VR::LO,
                volume.series_description.as_str(),
            ),
            DataElement::new(tags::INSTANCE_NUMBER, VR::IS, (k + 1).to_string()),
            DataElement::new(tags::SLICE_THICKNESS, VR::DS, format!("{dz:.4}")),
            DataElement::new(tags::IMAGE_POSITION_PATIENT, VR::DS, ipp_str),
            DataElement::new(tags::IMAGE_ORIENTATION_PATIENT, VR::DS, iop.as_str()),
            DataElement::new(tags::ROWS, VR::US, PrimitiveValue::from(ny as u16)),
            DataElement::new(tags::COLUMNS, VR::US, PrimitiveValue::from(nx as u16)),
            DataElement::new(tags::PIXEL_SPACING, VR::DS, ps.as_str()),
            DataElement::new(tags::BITS_ALLOCATED, VR::US, PrimitiveValue::from(16u16)),
            DataElement::new(tags::BITS_STORED, VR::US, PrimitiveValue::from(16u16)),
            DataElement::new(tags::HIGH_BIT, VR::US, PrimitiveValue::from(15u16)),
            DataElement::new(
                tags::PIXEL_REPRESENTATION,
                VR::US,
                PrimitiveValue::from(1u16),
            ),
            DataElement::new(tags::RESCALE_INTERCEPT, VR::DS, format!("{intercept:.1}")),
            DataElement::new(tags::RESCALE_SLOPE, VR::DS, format!("{slope:.1}")),
            DataElement::new(tags::PIXEL_DATA, VR::OW, PrimitiveValue::from(pixel_bytes)),
        ]);

        let file_obj = obj
            .with_meta(
                FileMetaTableBuilder::new()
                    .transfer_syntax(uids::EXPLICIT_VR_LITTLE_ENDIAN)
                    .media_storage_sop_class_uid(CT_IMAGE_STORAGE_UID)
                    .media_storage_sop_instance_uid(sop_uid),
            )
            .map_err(|e| MedError::Format(format!("DICOM CT meta failed: {e}")))?;

        let mut buf = Vec::new();
        file_obj
            .write_all(&mut buf)
            .map_err(|e| MedError::Format(format!("DICOM CT write failed: {e}")))?;
        out.push(buf);
    }

    Ok(out)
}

/// Reads a stack of DICOM CT/MR slice byte buffers into a 3D `ImageVolume` in LPS coordinates.
pub fn read_dicom_ct_slices_bytes(slices: &[&[u8]]) -> Result<ImageVolume> {
    if slices.is_empty() {
        return Err(MedError::Format("no DICOM slices provided".to_string()));
    }

    struct ParsedSlice {
        ipp: [f64; 3],
        row_dir: DVec3,
        col_dir: DVec3,
        rows: usize,
        cols: usize,
        spacing_xy: [f64; 2],
        hu_pixels: Vec<f32>,
        modality: String,
        desc: String,
    }

    let mut parsed = Vec::with_capacity(slices.len());
    for raw in slices {
        let obj = from_reader(Cursor::new(raw))
            .map_err(|e| MedError::Format(format!("DICOM slice parse failed: {e}")))?;
        let modality = obj
            .element(tags::MODALITY)
            .ok()
            .and_then(|e| e.to_str().ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| "CT".to_string());
        if modality == "RTSTRUCT" {
            continue;
        }
        let desc = obj
            .element(tags::SERIES_DESCRIPTION)
            .ok()
            .and_then(|e| e.to_str().ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| "DICOM Series".to_string());

        let rows =
            obj.element(tags::ROWS)
                .map_err(|e| MedError::Format(format!("missing Rows: {e}")))?
                .to_int::<u16>()
                .map_err(|e| MedError::Format(format!("invalid Rows: {e}")))? as usize;
        let cols = obj
            .element(tags::COLUMNS)
            .map_err(|e| MedError::Format(format!("missing Columns: {e}")))?
            .to_int::<u16>()
            .map_err(|e| MedError::Format(format!("invalid Columns: {e}")))?
            as usize;

        let ps = obj
            .element(tags::PIXEL_SPACING)
            .ok()
            .and_then(|e| e.to_multi_float64().ok())
            .unwrap_or_else(|| vec![1.0, 1.0]);
        let spacing_xy = [
            ps.get(1).copied().unwrap_or(1.0),
            ps.first().copied().unwrap_or(1.0),
        ];

        let ipp_v = obj
            .element(tags::IMAGE_POSITION_PATIENT)
            .ok()
            .and_then(|e| e.to_multi_float64().ok())
            .unwrap_or_else(|| vec![0.0, 0.0, 0.0]);
        let ipp = [
            ipp_v.first().copied().unwrap_or(0.0),
            ipp_v.get(1).copied().unwrap_or(0.0),
            ipp_v.get(2).copied().unwrap_or(0.0),
        ];

        let iop = obj
            .element(tags::IMAGE_ORIENTATION_PATIENT)
            .ok()
            .and_then(|e| e.to_multi_float64().ok())
            .unwrap_or_else(|| vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let row_dir = DVec3::new(
            iop.first().copied().unwrap_or(1.0),
            iop.get(1).copied().unwrap_or(0.0),
            iop.get(2).copied().unwrap_or(0.0),
        )
        .normalize_or_zero();
        let col_dir = DVec3::new(
            iop.get(3).copied().unwrap_or(0.0),
            iop.get(4).copied().unwrap_or(1.0),
            iop.get(5).copied().unwrap_or(0.0),
        )
        .normalize_or_zero();

        let intercept = obj
            .element(tags::RESCALE_INTERCEPT)
            .ok()
            .and_then(|e| e.to_float64().ok())
            .unwrap_or(0.0);
        let slope = obj
            .element(tags::RESCALE_SLOPE)
            .ok()
            .and_then(|e| e.to_float64().ok())
            .unwrap_or(1.0);
        let pixel_rep = obj
            .element(tags::PIXEL_REPRESENTATION)
            .ok()
            .and_then(|e| e.to_int::<u16>().ok())
            .unwrap_or(0);

        let raw_px = obj
            .element(tags::PIXEL_DATA)
            .map_err(|e| MedError::Format(format!("missing PixelData: {e}")))?
            .to_bytes()
            .map_err(|e| MedError::Format(format!("PixelData read failed: {e}")))?;
        let count = rows * cols;
        if raw_px.len() < count * 2 {
            return Err(MedError::Format(
                "DICOM PixelData shorter than Rows*Columns".into(),
            ));
        }
        let mut hu_pixels = Vec::with_capacity(count);
        for ch in raw_px[..count * 2].chunks_exact(2) {
            let stored = if pixel_rep == 1 {
                i16::from_le_bytes([ch[0], ch[1]]) as f64
            } else {
                u16::from_le_bytes([ch[0], ch[1]]) as f64
            };
            hu_pixels.push((stored * slope + intercept) as f32);
        }

        parsed.push(ParsedSlice {
            ipp,
            row_dir,
            col_dir,
            rows,
            cols,
            spacing_xy,
            hu_pixels,
            modality,
            desc,
        });
    }

    if parsed.is_empty() {
        return Err(MedError::Format("no CT/MR image slices found".to_string()));
    }

    let normal = parsed[0]
        .row_dir
        .cross(parsed[0].col_dir)
        .normalize_or_zero();
    parsed.sort_by(|a, b| {
        let pa = DVec3::from(a.ipp).dot(normal);
        let pb = DVec3::from(b.ipp).dot(normal);
        pa.total_cmp(&pb)
    });

    let nx = parsed[0].cols;
    let ny = parsed[0].rows;
    let nz = parsed.len();
    let dz = if nz >= 2 {
        let p0 = DVec3::from(parsed[0].ipp).dot(normal);
        let p1 = DVec3::from(parsed[1].ipp).dot(normal);
        (p1 - p0).abs().max(0.1)
    } else {
        1.0
    };

    let direction = [
        parsed[0].row_dir.to_array(),
        parsed[0].col_dir.to_array(),
        normal.to_array(),
    ];
    let geom = VolumeGeometry::with_direction(
        [nx, ny, nz],
        parsed[0].ipp,
        [parsed[0].spacing_xy[0], parsed[0].spacing_xy[1], dz],
        direction,
    )?;

    let mut voxels = Vec::with_capacity(nx * ny * nz);
    for slice in &parsed {
        if slice.cols != nx || slice.rows != ny {
            return Err(MedError::Format(
                "inconsistent DICOM slice dimensions".into(),
            ));
        }
        voxels.extend_from_slice(&slice.hu_pixels);
    }

    ImageVolume::new(
        geom,
        voxels,
        parsed[0].modality.clone(),
        parsed[0].desc.clone(),
    )
}

/// Reads all `.dcm` files in a directory into an `ImageVolume`.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_dicom_ct_dir(dir: &Path) -> Result<ImageVolume> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| MedError::Io(format!("failed reading dir {}: {e}", dir.display())))?;
    let mut buffers = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| MedError::Io(format!("dir entry error: {e}")))?;
        let path = entry.path();
        if path.is_file() {
            let bytes = std::fs::read(&path)
                .map_err(|e| MedError::Io(format!("read {}: {e}", path.display())))?;
            buffers.push(bytes);
        }
    }
    let refs: Vec<&[u8]> = buffers.iter().map(|b| b.as_slice()).collect();
    read_dicom_ct_slices_bytes(&refs)
}

fn parse_display_color(rc: &InMemDicomObject) -> Option<[u8; 4]> {
    let vals = rc
        .element(tags::ROI_DISPLAY_COLOR)
        .ok()?
        .to_multi_int::<i32>()
        .ok()?;
    if vals.len() >= 3 {
        Some([
            vals[0].clamp(0, 255) as u8,
            vals[1].clamp(0, 255) as u8,
            vals[2].clamp(0, 255) as u8,
            255,
        ])
    } else {
        None
    }
}
