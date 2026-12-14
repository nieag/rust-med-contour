import {
  formatShortDate,
  type HubCaseEntry,
  type HubFilterState,
  type HubLockFilter,
  type HubSortKey,
} from "@medcontour/protocol";
import styles from "./CaseCatalog.module.css";

interface CaseFilterBarProps {
  filter: HubFilterState;
  modalities: string[];
  onChangeFilter: (next: HubFilterState) => void;
  onReset: () => void;
}

export function CaseFilterBar({
  filter,
  modalities,
  onChangeFilter,
  onReset,
}: CaseFilterBarProps) {
  return (
    <div className={styles.filters}>
      <input
        className={`text-input ${styles.searchInput}`}
        value={filter.query}
        onChange={(e) => onChangeFilter({ ...filter, query: e.target.value })}
        placeholder="Search case ID, description, ROI name, author, message..."
        aria-label="Search cases"
      />
      <select
        value={filter.modality}
        onChange={(e) => onChangeFilter({ ...filter, modality: e.target.value })}
        aria-label="Filter by modality"
      >
        <option value="all">All Modalities</option>
        {modalities.map((m) => (
          <option key={m} value={m}>
            {m}
          </option>
        ))}
      </select>
      <select
        value={filter.lockFilter}
        onChange={(e) => onChangeFilter({ ...filter, lockFilter: e.target.value as HubLockFilter })}
        aria-label="Filter by lock status"
      >
        <option value="all">All Versions</option>
        <option value="locked">Locked (WORM)</option>
        <option value="unlocked">Unlocked Only</option>
      </select>
      <select
        value={filter.roiType}
        onChange={(e) => onChangeFilter({ ...filter, roiType: e.target.value })}
        aria-label="Filter by ROI type"
      >
        <option value="all">All ROI Types</option>
        <option value="gtv">GTV</option>
        <option value="ctv">CTV</option>
        <option value="ptv">PTV</option>
        <option value="oar">OAR</option>
        <option value="external">External</option>
        <option value="other">Other</option>
      </select>
      <button
        type="button"
        className={`btn ${filter.liveOnly ? "btn-active" : ""}`}
        onClick={() => onChangeFilter({ ...filter, liveOnly: !filter.liveOnly })}
      >
        Live Only
      </button>
      <select
        value={filter.sortBy}
        onChange={(e) => onChangeFilter({ ...filter, sortBy: e.target.value as HubSortKey })}
        aria-label="Sort cases"
      >
        <option value="updated_desc">Recently Updated</option>
        <option value="name_asc">Case ID (A-Z)</option>
        <option value="commits_desc">Most Commits</option>
        <option value="rois_desc">Most ROIs</option>
      </select>
      <button type="button" className="btn" onClick={onReset}>
        Reset
      </button>
    </div>
  );
}

interface CaseListProps {
  entries: HubCaseEntry[];
  selectedCaseId: string | null;
  busy: boolean;
  onSelectCase: (caseId: string) => void;
  onOpenLatest: (entry: HubCaseEntry) => void;
}

export function CaseList({
  entries,
  selectedCaseId,
  busy,
  onSelectCase,
  onOpenLatest,
}: CaseListProps) {
  return (
    <div className={styles.list}>
      {entries.length === 0 ? (
        <div className={styles.empty}>No matching cases found.</div>
      ) : (
        entries.map((entry) => {
          const isSelected = selectedCaseId === entry.case.case_id;
          const rois = entry.latest_commit?.rois ?? [];
          return (
            <div
              key={entry.case.case_id}
              className={`${styles.caseCard} ${isSelected ? styles.caseCardSelected : ""}`}
              onClick={() => onSelectCase(entry.case.case_id)}
            >
              <div className={styles.cardTop}>
                <div className={styles.caseTitle}>
                  <code>{entry.case.case_id}</code>
                  <span className="badge badge-voxel">{entry.case.modality}</span>
                  {entry.lock_count > 0 && (
                    <span className="badge badge-mesh">LOCKED ({entry.lock_count})</span>
                  )}
                  {entry.active_peers.length > 0 && (
                    <span className="cache-pill">
                      <span
                        className="collab-dot"
                        style={{ background: "#2dd4bf", marginRight: 4 }}
                      />
                      {entry.active_peers.length} live
                    </span>
                  )}
                </div>
                <button
                  type="button"
                  className="btn btn-active"
                  disabled={busy || !entry.latest_commit}
                  onClick={(e) => {
                    e.stopPropagation();
                    onOpenLatest(entry);
                  }}
                >
                  Open
                </button>
              </div>

              <div className={styles.caseDesc}>
                {entry.case.description || entry.latest_commit?.message || "-"}
              </div>

              {rois.length > 0 && (
                <div className="vault-stats">
                  {rois.slice(0, 6).map((roi) => (
                    <span key={roi.roi_id} className="cache-pill">
                      {roi.name} ({roi.rt_type.toUpperCase()})
                    </span>
                  ))}
                  {rois.length > 6 && (
                    <span className="cache-pill">+{rois.length - 6} more</span>
                  )}
                </div>
              )}

              <div className={styles.metaLine}>
                {entry.commit_count} commits · {entry.branches.length} branches · Updated{" "}
                {formatShortDate(entry.updated_at)}
              </div>
            </div>
          );
        })
      )}
    </div>
  );
}
