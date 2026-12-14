import { useState } from "react";
import { formatShortDate, type HubCaseEntry, type VaultCommit } from "@medcontour/protocol";
import type { HubCatalogController } from "../../framework";
import styles from "./CaseInspector.module.css";

interface CaseInspectorProps {
  entry: HubCaseEntry | null;
  hub: HubCatalogController;
  onOpenInEditor: (commit: VaultCommit) => void;
}

export function CaseInspector({ entry, hub, onOpenInEditor }: CaseInspectorProps) {
  const [lockReason, setLockReason] = useState("Clinical sign-off");

  if (!entry) {
    return (
      <aside className={styles.inspector}>
        <div className={styles.empty}>
          Select a case to inspect branches, ROIs, commits, and WORM locks.
        </div>
      </aside>
    );
  }

  const rois = entry.latest_commit?.rois ?? [];
  const caseLocks = hub.locks.filter((l) => l.case_id === entry.case.case_id);
  const commits =
    hub.selectedCaseId === entry.case.case_id && hub.commits.length > 0
      ? [...hub.commits].reverse()
      : entry.latest_commit
        ? [entry.latest_commit]
        : [];

  return (
    <aside className={styles.inspector}>
      <div className={styles.head}>
        <div>
          <div className={styles.caseTitle}>
            <code>{entry.case.case_id}</code>
            <span className="badge badge-voxel">{entry.case.modality}</span>
            {entry.lock_count > 0 && (
              <span className="badge badge-mesh">LOCKED ({entry.lock_count})</span>
            )}
          </div>
          <div className={styles.muted}>{entry.case.description || "No description"}</div>
          <div className={styles.metaLine}>
            {entry.case.external_ref ? `Ref: ${entry.case.external_ref} · ` : ""}
            Created {formatShortDate(entry.case.created_at)} · Updated{" "}
            {formatShortDate(entry.updated_at)}
          </div>
        </div>
        {entry.latest_commit && (
          <button
            type="button"
            className="btn btn-active"
            disabled={hub.busy}
            onClick={() => onOpenInEditor(entry.latest_commit as VaultCommit)}
          >
            Open in Editor
          </button>
        )}
      </div>

      {entry.active_peers.length > 0 && (
        <div className={styles.liveBanner}>
          <span className="collab-dot" style={{ background: "#2dd4bf" }} />
          <span>
            Live Room active: {entry.active_peers.join(", ")} · {entry.pending_commands} pending
            edits
          </span>
        </div>
      )}

      {entry.release_ids.length > 0 && (
        <div className="vault-stats">
          {entry.release_ids.map((rid) => (
            <span key={rid} className="cache-pill">
              Release: {rid}
            </span>
          ))}
        </div>
      )}

      <div className={styles.section}>
        <h4 className="section-title">Branches ({entry.branches.length})</h4>
        {entry.branches.length === 0 ? (
          <div className={styles.muted}>No branches</div>
        ) : (
          <div className="vault-stats">
            {entry.branches.map((b) => (
              <span key={b.name} className="cache-pill">
                {b.name} · <code>{b.head_commit_id.slice(0, 10)}</code>
              </span>
            ))}
          </div>
        )}
      </div>

      <div className={styles.section}>
        <h4 className="section-title">Structures ({rois.length})</h4>
        {rois.length === 0 ? (
          <div className={styles.muted}>No structures in latest commit</div>
        ) : (
          <div className={styles.roiTable}>
            {rois.map((roi) => (
              <div key={roi.roi_id} className={styles.roiRow}>
                <span className={styles.roiName}>{roi.name}</span>
                <span className="badge badge-contour">{roi.rt_type.toUpperCase()}</span>
                <span className="badge badge-voxel">{roi.authoritative_kind}</span>
                <span className={styles.roiVol}>{roi.volume_cc.toFixed(1)} cc</span>
              </div>
            ))}
          </div>
        )}
      </div>

      <div className={styles.section}>
        <h4 className="section-title">Versions ({commits.length})</h4>
        <input
          className="text-input"
          value={lockReason}
          onChange={(e) => setLockReason(e.target.value)}
          placeholder="WORM lockdown reason..."
          aria-label="WORM lockdown reason"
        />
        <div className={styles.commitList}>
          {commits.map((commit) => (
            <div key={commit.commit_id} className="vault-commit">
              <div className="vault-commit-row">
                <code>{commit.commit_id.slice(0, 12)}</code>
                <span>{commit.author}</span>
              </div>
              <div className="vault-commit-msg">{commit.message}</div>
              <div className="vault-commit-row">
                <span className={styles.metaLine}>
                  {commit.rois.length} ROIs · {formatShortDate(commit.created_at)}
                </span>
                <div className="btn-row">
                  <button
                    type="button"
                    className="btn"
                    disabled={hub.busy}
                    onClick={() => onOpenInEditor(commit)}
                  >
                    Open
                  </button>
                  <button
                    type="button"
                    className="btn"
                    disabled={hub.busy}
                    onClick={() => void hub.lockCommit(commit.commit_id, lockReason)}
                  >
                    Lock
                  </button>
                </div>
              </div>
            </div>
          ))}
        </div>
      </div>

      <div className={styles.section}>
        <h4 className="section-title">WORM Locks ({caseLocks.length})</h4>
        {caseLocks.length === 0 ? (
          <div className={styles.muted}>No immutable locks for this case yet.</div>
        ) : (
          <div className={styles.commitList}>
            {caseLocks.map((lock) => (
              <div key={lock.lock_id} className="vault-commit">
                <div className="vault-commit-row">
                  <strong>{lock.lock_id}</strong>
                  <span>{lock.locked_by}</span>
                </div>
                <div className="vault-commit-msg">{lock.reason}</div>
                <div className="btn-row">
                  <button
                    type="button"
                    className="btn"
                    disabled={hub.busy}
                    onClick={() => void hub.downloadLockImage(lock.lock_id)}
                  >
                    image.nii.gz
                  </button>
                  <button
                    type="button"
                    className="btn"
                    disabled={hub.busy}
                    onClick={() => void hub.downloadLockLabels(lock.lock_id)}
                  >
                    labels.nii.gz
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </aside>
  );
}
