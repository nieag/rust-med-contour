use med_core::{ImageVolume, VolumeGeometry};
use med_render::{ViewState, ViewportRenderer, ViewportTarget};
use med_roi::{RoiMetadata, RoiSet, RtRoiType, SparseSdfGrid};

#[test]
fn headless_wgpu_renders_non_empty_quad_png() {
    let geom = VolumeGeometry::axis_aligned([32, 32, 16], [-31.0, -31.0, -15.0], [2.0, 2.0, 2.0])
        .expect("geom");
    let mut vol = ImageVolume::filled(geom.clone(), -1000.0, "CT", "GPU Test").expect("vol");
    for k in 4..12 {
        for j in 8..24 {
            for i in 8..24 {
                vol.set(i, j, k, 60.0);
            }
        }
    }
    let grid = SparseSdfGrid::from_analytic_sdf([-16.0, -16.0, -8.0], [16.0, 16.0, 8.0], |p| {
        (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() as f32 - 12.0
    });
    let mut rois = RoiSet::new();
    rois.add_sdf(
        RoiMetadata::new("TestROI", [245, 76, 76, 255], RtRoiType::Gtv),
        grid,
    );

    let mut renderer = ViewportRenderer::new_headless().expect("headless wgpu");
    let state = ViewState::for_volume(&vol);
    let png = renderer
        .render_to_png(512, 512, ViewportTarget::Quad, &vol, &mut rois, &state)
        .expect("render png");

    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(png.len() > 2000);
}
