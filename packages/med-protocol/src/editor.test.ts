import assert from "node:assert/strict";
import test from "node:test";
import type { EditCommand, RoiKind, RoiSummary } from "./index.ts";

test("serializes SDF-primary EditCommand variants", () => {
  const kinds: RoiKind[] = ["sdf", "mesh_native"];
  assert.deepEqual(kinds, ["sdf", "mesh_native"]);

  const cmds: EditCommand[] = [
    {
      type: "create_roi",
      name: "Prostate_GTV",
      color: [245, 76, 76, 255],
      rt_type: "gtv",
      kind: "sdf",
    },
    {
      type: "brush_2d",
      roi_id: 1,
      plane: "axial",
      slice_index: 30,
      center_lps: [0, 0, 0],
      prev_lps: null,
      radius_mm: 8,
      erase: false,
      slice_lock: true,
    },
    {
      type: "nudge_3d",
      roi_id: 1,
      prev_lps: [0, 0, 0],
      center_lps: [2, 0, 0],
      radius_mm: 10,
      erase_override: null,
    },
    {
      type: "deform_3d",
      roi_id: 1,
      center_lps: [18, -4, -14],
      radius_mm: 10,
      delta_lps: [3, 0, 0],
    },
    {
      type: "sculpt_3d",
      roi_id: 1,
      center_lps: [2, 0, 0],
      radius_mm: 10,
      displacement_mm: 2.5,
    },
    { type: "finish_stroke", roi_id: 1 },
    { type: "set_margin_preview", margin_mm: 3.0 },
    { type: "boolean_roi", target_id: 1, other_id: 2, op: "subtract" },
  ];

  const roundtrip = JSON.parse(JSON.stringify(cmds)) as EditCommand[];
  assert.equal(roundtrip.length, cmds.length);
  assert.equal(roundtrip[1]?.type, "brush_2d");
  assert.equal(roundtrip[3]?.type, "deform_3d");
  assert.equal(roundtrip[5]?.type, "finish_stroke");
  assert.equal(roundtrip[6]?.type, "set_margin_preview");
});

test("RoiSummary tracks SDF bricks and lazy 3D mesh status", () => {
  const roi: RoiSummary = {
    id: 1,
    name: "CalSphere",
    color: [245, 76, 76, 255],
    rt_type: "gtv",
    visible: true,
    opacity: 0.4,
    kind: "sdf",
    generation: 3,
    mesh_fresh: false,
    metrics: {
      volume_cc: 57.9,
      surface_area_cm2: 72.4,
      triangle_count: 0,
      narrow_band_bricks: 14,
      solid_inside_bricks: 6,
    },
    perf_stats: {
      sdf_edits: 3,
      mesh_rebuilds: 0,
      sdf_active_bricks: 14,
      sdf_solid_bricks: 6,
    },
  };

  assert.equal(roi.kind, "sdf");
  assert.equal(roi.mesh_fresh, false);
  assert.equal(roi.metrics.narrow_band_bricks + roi.metrics.solid_inside_bricks, 20);
});
