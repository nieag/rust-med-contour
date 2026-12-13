import { useState } from "react";
import type { VaultController } from "../framework";
import { formatShortDate, type HubCaseEntry, type VaultCommit } from "../shared";

interface HubInspectorProps {
  entry: HubCaseEntry | null;
  vault: VaultController;
  onOpenInViewer: (commit: VaultCommit) => Promise<void>;
}

export function HubInspector({ entry, vault, onOpenInViewer }: HubInspectorProps) {
  const [lockReason, setLockReason] = useState("Clinical sign-off");

  if (!entry) {
    return (
      <aside className="hub-inspector">
        <div className="hub-empty">Select a case to inspect branches, ROIs, commits, and WORM locks.</div>
      </aside>
    );
  }

  const rois = entry.latest_commit?.rois ?? [];
  const caseLocks = vault.locks.filter((l) => l.case_id === entry.case.case_id);
  const commits =
    vault.selectedCaseId === entry.case.case_id && vault.commits.length > 0
      ? [...vault.commits].reverse()
      : entry.latest_commit
        ? [entry.latest_commit]
        : [];

  return (
    <aside className="hub-inspector">
      <div className="hub-inspector-head">
        <div>
          <div className="hub-case-title">
            <code>{entry.case.case_id}</code>
            <span className="badge badge-voxel">{entry.case.modality}</span>
            {entry.lock_count > 0 && <span className="badge badge-mesh">LOCKED ({entry.lock_count})</span>}
          </div>
          <div className="hub-muted">{entry.case.description || "No description"}</div>
          <div className="hub-meta-line">
            {entry.case.external_ref ? `Ref: ${entry.case.external_ref} · ` : ""}
            Created {formatShortDate(entry.case.created_at)} · Updated {formatShortDate(entry.updated_at)}
          </div>
        </div>
        {entry.latest_commit && (
          <button
            type="button"
            className="btn btn-active"
            disabled={vault.busy}
            onClick={() => void onOpenInViewer(entry.latest_commit as VaultCommit)}
          >
            Open in Viewer
          </button>
        )}
      </div>

      {entry.active_peers.length > 0 && (
        <div className="hub-live-banner">
          <span className="collab-dot" style={{ background: "#2dd4bf" }} />
          <span>
            Live Room active: {entry.active_peers.join(", ")} · {entry.pending_commands} pending edits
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

      <div className="hub-section">
        <h4 className="section-title">Branches ({entry.branches.length})</h4>
        {entry.branches.length === 0 ? (
          <div className="hub-muted">No branches</div>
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

      <div className="hub-section">
        <h4 className="section-title">Structures ({rois.length})</h4>
        {rois.length === 0 ? (
          <div className="hub-muted">No structures in latest commit</div>
        ) : (
          <div className="hub-roi-table">
            {rois.map((roi) => (
              <div key={roi.roi_id} className="hub-roi-row">
                <span className="hub-roi-name">{roi.name}</span>
                <span className="badge badge-contour">{roi.rt_type.toUpperCase()}</span>
                <span className="badge badge-voxel">{roi.authoritative_kind}</span>
                <span className="hub-roi-vol">{roi.volume_cc.toFixed(1)} cc</span>
              </div>
            ))}
          </div>
        )}
      </div>

      <div className="hub-section">
        <h4 className="section-title">Versions ({commits.length})</h4>
        <input
          className="text-input"
          value={lockReason}
          onChange={(e) => setLockReason(e.target.value)}
          placeholder="WORM lockdown reason..."
          aria-label="WORM lockdown reason"
        />
        <div className="hub-commit-list">
          {commits.map((commit) => (
            <div key={commit.commit_id} className="vault-commit">
              <div className="vault-commit-row">
                <code>{commit.commit_id.slice(0, 12)}</code>
                <span>{commit.author}</span>
              </div>
              <div className="vault-commit-msg">{commit.message}</div>
              <div className="vault-commit-row">
                <span className="hub-muted">
                  {commit.rois.length} ROIs · {formatShortDate(commit.created_at)}
                </span>
                <div className="btn-row">
                  <button
                    type="button"
                    className="btn"
                    disabled={vault.busy}
                    onClick={() => void onOpenInViewer(commit)}
                  >
                    Open
                  </button>
                  <button
                    type="button"
                    className="btn"
                    disabled={vault.busy}
                    onClick={() => void vault.lockCommit(commit.commit_id, lockReason)}
                  >
                    Lock
                  </button>
                </div>
              </div>
            </div>
          ))}
        </div>
      </div>

      <div className="hub-section">
        <h4 className="section-title">WORM Locks ({caseLocks.length})</h4>
        {caseLocks.length === 0 ? (
          <div className="hub-muted">No immutable locks for this case yet.</div>
        ) : (
          <div className="hub-commit-list">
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
                    disabled={vault.busy}
                    onClick={() => void vault.downloadLockImage(lock.lock_id)}
                  >
                    image.nii.gz
                  </button>
                  <button
                    type="button"
                    className="btn"
                    disabled={vault.busy}
                    onClick={() => void vault.downloadLockLabels(lock.lock_id)}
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
