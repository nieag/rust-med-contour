import assert from "node:assert/strict";
import test from "node:test";
import { compactPendingReplayCommands, type EditCommand } from "./index.ts";

test("compactPendingReplayCommands returns empty array for empty input", () => {
  assert.deepEqual(compactPendingReplayCommands([]), []);
});

test("compactPendingReplayCommands drops commands before latest load_phantom and drops view-only commands", () => {
  const cmds: EditCommand[] = [
    { type: "create_roi", name: "Old", color: [255, 0, 0, 255], rt_type: "ptv", backend: "contour" },
    { type: "set_crosshair", ijk: [10, 10, 10] },
    { type: "load_phantom", kind: "pelvis" },
    { type: "set_camera_3d", yaw: 0.3, pitch: 0.4, distance: 320 },
    {
      type: "deform_mesh",
      roi_id: 1,
      center_lps: [0, 0, 0],
      radius_mm: 10,
      delta_lps: [1, 0, 0],
    },
    { type: "set_sdf_debug", enabled: true },
    { type: "smooth_mesh", roi_id: 1, iterations: 2, lambda: 0.5 },
  ];

  const compacted = compactPendingReplayCommands(cmds);
  assert.deepEqual(compacted, [
    { type: "load_phantom", kind: "pelvis" },
    {
      type: "deform_mesh",
      roi_id: 1,
      center_lps: [0, 0, 0],
      radius_mm: 10,
      delta_lps: [1, 0, 0],
    },
    { type: "smooth_mesh", roi_id: 1, iterations: 2, lambda: 0.5 },
  ]);
});
