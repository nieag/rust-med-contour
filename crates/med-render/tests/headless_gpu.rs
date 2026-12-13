use med_core::ImageVolume;
use med_core::VolumeGeometry;
use med_render::{ViewState, ViewportRenderer, ViewportTarget};
use med_roi::{RoiMetadata, RoiSet, RtRoiType, VoxelMask};

#[test]
fn headless_wgpu_renders_non_empty_quad_png() {
    let geom = VolumeGeometry::axis_aligned([32, 32, 16], [-31.0, -31.0, -15.0], [2.0, 2.0, 2.0])
        .expect("geom");
    let mut vol = ImageVolume::filled(geom.clone(), -1000.0, "CT", "GPU Test").expect("vol");
    let mut mask = VoxelMask::new_empty(geom.clone()).expect("mask");
    for k in 4..12 {
        for j in 8..24 {
            for i in 8..24 {
                vol.set(i, j, k, 60.0);
                mask.set(i, j, k, true);
            }
        }
    }
    let mut rois = RoiSet::new();
    rois.add_voxel(
        RoiMetadata::new("TestROI", [245, 76, 76, 255], RtRoiType::Gtv),
        mask,
    );

    let mut renderer = ViewportRenderer::new_headless().expect("headless wgpu");
    let state = ViewState::for_volume(&vol);
    let png = renderer
        .render_to_png(512, 512, ViewportTarget::Quad, &vol, &mut rois, &state)
        .expect("render png");

    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(png.len() > 2000);
}
