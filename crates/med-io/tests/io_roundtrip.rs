use med_io::{
    PhantomKind, generate_phantom, read_dicom_ct_slices_bytes, read_nifti_bytes,
    read_rtstruct_bytes, write_dicom_ct_series_bytes, write_nifti_gz_bytes, write_rtstruct_bytes,
};

#[test]
fn nifti_roundtrip_preserves_geometry_and_hu() {
    let (vol, _) = generate_phantom(PhantomKind::Calibration).expect("phantom");
    let gz = write_nifti_gz_bytes(&vol).expect("write nii.gz");
    let reloaded = read_nifti_bytes(&gz).expect("read nii.gz");

    assert_eq!(reloaded.geometry.dims, vol.geometry.dims);
    for axis in 0..3 {
        assert!((reloaded.geometry.spacing_mm[axis] - vol.geometry.spacing_mm[axis]).abs() < 1e-4);
        assert!((reloaded.geometry.origin_lps[axis] - vol.geometry.origin_lps[axis]).abs() < 1e-4);
    }
    let max_diff = vol
        .voxels
        .iter()
        .zip(reloaded.voxels.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 1e-4, "max HU diff {max_diff}");
}

#[test]
fn rtstruct_roundtrip_preserves_rois_and_contours() {
    let (vol, mut rois) = generate_phantom(PhantomKind::Pelvis).expect("phantom");
    let orig_count = rois.rois.len();
    let dcm = write_rtstruct_bytes(&vol, &mut rois).expect("write rtstruct");
    let mut reloaded = read_rtstruct_bytes(&dcm, &vol.geometry).expect("read rtstruct");

    assert_eq!(reloaded.rois.len(), orig_count);
    for (orig, back) in rois.rois.iter_mut().zip(reloaded.rois.iter_mut()) {
        assert_eq!(orig.metadata.name, back.metadata.name);
        assert_eq!(orig.metadata.color, back.metadata.color);
        assert_eq!(orig.metadata.rt_type, back.metadata.rt_type);
        let c1 = orig.ensure_contour(&vol.geometry).unwrap();
        let c2 = back.ensure_contour(&vol.geometry).unwrap();
        assert_eq!(c1.slice_count(), c2.slice_count());
    }
}

#[test]
fn dicom_ct_series_roundtrip() {
    let (vol, _) = generate_phantom(PhantomKind::Calibration).expect("phantom");
    let slices = write_dicom_ct_series_bytes(&vol).expect("write ct series");
    let refs: Vec<&[u8]> = slices.iter().map(|s| s.as_slice()).collect();
    let reloaded = read_dicom_ct_slices_bytes(&refs).expect("read ct series");

    assert_eq!(reloaded.geometry.dims, vol.geometry.dims);
    let max_diff = vol
        .voxels
        .iter()
        .zip(reloaded.voxels.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff <= 1.0, "DICOM int16 quantization diff {max_diff}");
}
