import assert from "node:assert/strict";
import test from "node:test";
import {
  ijkToLpsAxisAligned,
  lpsToIjkAxisAligned,
  projectPeerToQuad,
  type ViewState,
  type VolumeSummary,
} from "./index.ts";

const VOL: VolumeSummary = {
  modality: "CT",
  series_description: "Test",
  dims: [100, 100, 50],
  spacing_mm: [2, 2, 2.5],
  origin_lps: [-100, -100, -60],
  hu_range: [-1000, 1000],
};

const VIEW: ViewState = {
  crosshair_ijk: [50, 50, 25],
  window_level: { center: 40, width: 400 },
  camera_yaw: 0.4,
  camera_pitch: 0.3,
  camera_distance: 700,
  show_voxel_fill: true,
  show_contours: true,
  show_crosshair: true,
  oblique_enabled: false,
  oblique_tilt_x_deg: 0,
  oblique_tilt_y_deg: 0,
  oblique_spin_z_deg: 0,
  oblique_offset_mm: 0,
};

test("ijkToLpsAxisAligned and lpsToIjkAxisAligned round-trip and clamp", () => {
  const lps = ijkToLpsAxisAligned([25, 40, 10], VOL);
  assert.deepEqual(lpsToIjkAxisAligned(lps, VOL), [25, 40, 10]);
  assert.deepEqual(lpsToIjkAxisAligned([-9999, 9999, 9999], VOL), [0, 99, 49]);
});

test("projectPeerToQuad projects axial/coronal/sagittal markers and 3D beacon", () => {
  const lps = ijkToLpsAxisAligned([50, 50, 25], VOL);
  const projected = projectPeerToQuad(
    { crosshair_ijk: [50, 50, 25], lps, plane: "axial", slice_index: 25 },
    VOL,
    VIEW,
    { width: 800, height: 800 }
  );
  assert.equal(projected.mprMarkers.length, 3);
  assert.equal(projected.mprMarkers.every((m) => m.onActiveSlice), true);
  assert.ok(projected.beacon3d !== null);
  assert.equal(projected.beacon3d.sliceOutlineNorm.length, 4);
});
