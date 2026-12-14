import assert from "node:assert/strict";
import test from "node:test";
import { DEFAULT_HUB_FILTER, filterAndSortHubCases, formatBytes, type HubCaseEntry } from "./index.ts";

function makeEntry(overrides: {
  caseId: string;
  modality?: string;
  description?: string;
  lockCount?: number;
  commitCount?: number;
  updatedAt?: number;
  activePeers?: string[];
  rois?: Array<{ name: string; rt_type: "gtv" | "ctv" | "ptv" | "oar" | "external" | "other" }>;
}): HubCaseEntry {
  const rois = (overrides.rois ?? []).map((r, idx) => ({
    roi_id: idx + 1,
    name: r.name,
    rt_type: r.rt_type,
    authoritative_kind: "contour" as const,
    authoritative_blob: "blob",
    volume_cc: 10,
    voxel_count: 100,
  }));
  return {
    case: {
      case_id: overrides.caseId,
      external_ref: null,
      modality: overrides.modality ?? "CT",
      description: overrides.description ?? "Case",
      created_at: 100,
    },
    branches: [],
    commit_count: overrides.commitCount ?? 1,
    latest_commit: {
      commit_id: "abc123",
      case_id: overrides.caseId,
      parents: [],
      volume_id: "vol",
      roi_set_id: "rois",
      edit_log_id: null,
      author: "alice",
      message: "init",
      tool_version: "0.1.0",
      created_at: overrides.updatedAt ?? 100,
      rois,
    },
    lock_count: overrides.lockCount ?? 0,
    latest_lock_id: overrides.lockCount ? "lock-1" : null,
    release_ids: [],
    active_peers: overrides.activePeers ?? [],
    pending_commands: 0,
    updated_at: overrides.updatedAt ?? 100,
  };
}

test("filterAndSortHubCases filters by modality, lock status, ROI type, live, and query", () => {
  const entries = [
    makeEntry({
      caseId: "pelvis-01",
      modality: "CT",
      lockCount: 1,
      updatedAt: 200,
      rois: [{ name: "Prostate", rt_type: "gtv" }],
    }),
    makeEntry({
      caseId: "thorax-02",
      modality: "MR",
      lockCount: 0,
      updatedAt: 300,
      activePeers: ["bob"],
      rois: [{ name: "Heart", rt_type: "oar" }],
    }),
  ];

  assert.equal(filterAndSortHubCases(entries, DEFAULT_HUB_FILTER).map((e) => e.case.case_id).join(","), "thorax-02,pelvis-01");
  assert.equal(filterAndSortHubCases(entries, { ...DEFAULT_HUB_FILTER, lockFilter: "locked" }).length, 1);
  assert.equal(filterAndSortHubCases(entries, { ...DEFAULT_HUB_FILTER, modality: "MR" }).length, 1);
  assert.equal(filterAndSortHubCases(entries, { ...DEFAULT_HUB_FILTER, roiType: "gtv" })[0]?.case.case_id, "pelvis-01");
  assert.equal(filterAndSortHubCases(entries, { ...DEFAULT_HUB_FILTER, liveOnly: true })[0]?.case.case_id, "thorax-02");
  assert.equal(filterAndSortHubCases(entries, { ...DEFAULT_HUB_FILTER, query: "prostate" })[0]?.case.case_id, "pelvis-01");
});

test("formatBytes formats byte units cleanly", () => {
  assert.equal(formatBytes(512), "512 B");
  assert.equal(formatBytes(2048), "2.0 KB");
  assert.equal(formatBytes(1048576), "1.0 MB");
});
