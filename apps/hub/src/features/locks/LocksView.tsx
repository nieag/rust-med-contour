import { useState } from "react";
import type { HubCatalogController } from "../../framework";
import styles from "./LocksView.module.css";

interface LocksViewProps {
  hub: HubCatalogController;
}

export function LocksView({ hub }: LocksViewProps) {
  const [lockQuery, setLockQuery] = useState("");
  const lockQ = lockQuery.trim().toLowerCase();
  const visibleLocks = hub.locks.filter((lock) => {
    if (!lockQ) return true;
    return [
      lock.lock_id,
      lock.case_id,
      lock.locked_by,
      lock.reason,
      ...lock.pinned_rois.map((r) => r.name),
    ].some((v) => v.toLowerCase().includes(lockQ));
  });

  return (
    <div className={styles.panelScroll}>
      <div className={styles.filters}>
        <input
          className={`text-input ${styles.searchInput}`}
          value={lockQuery}
          onChange={(e) => setLockQuery(e.target.value)}
          placeholder="Filter locked versions by lock ID, case ID, actor, reason, or ROI..."
          aria-label="Filter locks"
        />
      </div>
      <div className={styles.grid}>
        {visibleLocks.length === 0 ? (
          <div className={styles.empty}>No matching WORM locks.</div>
        ) : (
          visibleLocks.map((lock) => (
            <div key={lock.lock_id} className={styles.card}>
              <div className={styles.cardTop}>
                <div className={styles.titleRow}>
                  <strong>{lock.lock_id}</strong>
                  <code>{lock.case_id}</code>
                  <span className="badge badge-mesh">WORM</span>
                </div>
                <button
                  type="button"
                  className="btn btn-active"
                  disabled={hub.busy}
                  onClick={() =>
                    hub.openInEditor({ caseId: lock.case_id, commitId: lock.commit_id })
                  }
                >
                  Open in Editor
                </button>
              </div>
              <div className={styles.desc}>{lock.reason}</div>
              <div className="vault-stats">
                {lock.pinned_rois.map((pin) => (
                  <span key={pin.roi_id} className="cache-pill">
                    {pin.name} ({pin.volume_cc.toFixed(1)} cc)
                  </span>
                ))}
              </div>
              <div className={styles.cardTop}>
                <span className={styles.metaLine}>
                  By {lock.locked_by} · Commit {lock.commit_id.slice(0, 10)} · Merkle{" "}
                  {lock.merkle_root.slice(0, 10)}
                </span>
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
            </div>
          ))
        )}
      </div>
    </div>
  );
}
