import type { HubCaseEntry } from "./vaultTypes";

export type HubLockFilter = "all" | "locked" | "unlocked";
export type HubSortKey = "updated_desc" | "name_asc" | "commits_desc" | "rois_desc";

export interface HubFilterState {
  query: string;
  modality: string;
  lockFilter: HubLockFilter;
  roiType: string;
  liveOnly: boolean;
  sortBy: HubSortKey;
}

export const DEFAULT_HUB_FILTER: HubFilterState = {
  query: "",
  modality: "all",
  lockFilter: "all",
  roiType: "all",
  liveOnly: false,
  sortBy: "updated_desc",
};

export function filterAndSortHubCases(
  entries: HubCaseEntry[],
  filter: HubFilterState
): HubCaseEntry[] {
  const q = filter.query.trim().toLowerCase();
  const filtered = entries.filter((entry) => {
    if (filter.modality !== "all" && entry.case.modality !== filter.modality) {
      return false;
    }
    if (filter.lockFilter === "locked" && entry.lock_count === 0) {
      return false;
    }
    if (filter.lockFilter === "unlocked" && entry.lock_count > 0) {
      return false;
    }
    if (filter.liveOnly && entry.active_peers.length === 0) {
      return false;
    }
    const rois = entry.latest_commit?.rois ?? [];
    if (filter.roiType !== "all" && !rois.some((r) => r.rt_type === filter.roiType)) {
      return false;
    }
    if (!q) return true;
    const fields = [
      entry.case.case_id,
      entry.case.description,
      entry.case.external_ref ?? "",
      entry.case.modality,
      entry.latest_commit?.message ?? "",
      entry.latest_commit?.author ?? "",
      ...rois.map((r) => `${r.name} ${r.rt_type}`),
      ...entry.release_ids,
    ];
    return fields.some((f) => f.toLowerCase().includes(q));
  });

  const sorted = [...filtered];
  sorted.sort((a, b) => {
    switch (filter.sortBy) {
      case "name_asc":
        return a.case.case_id.localeCompare(b.case.case_id);
      case "commits_desc":
        return b.commit_count - a.commit_count || b.updated_at - a.updated_at;
      case "rois_desc":
        return (
          (b.latest_commit?.rois.length ?? 0) - (a.latest_commit?.rois.length ?? 0) ||
          b.updated_at - a.updated_at
        );
      case "updated_desc":
        return b.updated_at - a.updated_at || a.case.case_id.localeCompare(b.case.case_id);
    }
  });
  return sorted;
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function formatShortDate(unixSecs: number): string {
  if (!unixSecs) return "-";
  return new Date(unixSecs * 1000).toLocaleString([], {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}
