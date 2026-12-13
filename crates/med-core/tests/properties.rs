use glam::DMat3;
use med_core::{VolumeGeometry, WindowLevel};
use proptest::prelude::*;

proptest! {
    #[test]
    fn affine_ijk_lps_roundtrip(
        ox in -200.0f64..200.0,
        oy in -200.0f64..200.0,
        oz in -200.0f64..200.0,
        sx in 0.4f64..5.0,
        sy in 0.4f64..5.0,
        sz in 0.4f64..6.0,
        yaw in -std::f64::consts::PI..std::f64::consts::PI,
        pitch in -1.4f64..1.4,
        roll in -std::f64::consts::PI..std::f64::consts::PI,
        pi in -30.0f64..60.0,
        pj in -30.0f64..60.0,
        pk in -30.0f64..60.0,
    ) {
        let rot = DMat3::from_euler(glam::EulerRot::ZYX, yaw, pitch, roll);
        let dir = [
            rot.x_axis.to_array(),
            rot.y_axis.to_array(),
            rot.z_axis.to_array(),
        ];
        if let Ok(geom) = VolumeGeometry::with_direction([64, 64, 48], [ox, oy, oz], [sx, sy, sz], dir) {
            let ijk = [pi, pj, pk];
            let lps = geom.ijk_to_lps(ijk);
            let back = geom.lps_to_ijk(lps);
            for axis in 0..3 {
                prop_assert!((ijk[axis] - back[axis]).abs() < 1e-7);
            }
        }
    }

    #[test]
    fn window_level_monotonic_and_unit_bounded(
        center in -1000.0f32..2000.0,
        width in 1.0f32..4000.0,
        a in -2000.0f32..3000.0,
        b in -2000.0f32..3000.0,
    ) {
        let wl = WindowLevel::new(center, width);
        let ua = wl.map_to_unit(a);
        let ub = wl.map_to_unit(b);
        prop_assert!((0.0..=1.0).contains(&ua));
        prop_assert!((0.0..=1.0).contains(&ub));
        if a <= b {
            prop_assert!(ua <= ub + 1e-6);
        } else {
            prop_assert!(ua >= ub - 1e-6);
        }
    }
}
