import { useState } from "react";
import { formatShortDate } from "@medcontour/protocol";
import type { HubCatalogController } from "../../framework";
import styles from "./ReleasesView.module.css";

interface ReleasesViewProps {
  hub: HubCatalogController;
}

export function ReleasesView({ hub }: ReleasesViewProps) {
  const [releaseId, setReleaseId] = useState("ml-train-v1");
  const [releaseDesc, setReleaseDesc] = useState("Curated training release");
  const [selectedLockIds, setSelectedLockIds] = useState<string[]>([]);

  const toggleLockSelection = (lockId: string) => {
    setSelectedLockIds((prev) =>
      prev.includes(lockId) ? prev.filter((id) => id !== lockId) : [...prev, lockId]
    );
  };

  const handleCreateRelease = (e: React.FormEvent) => {
    e.preventDefault();
    const ids = selectedLockIds.length > 0 ? selectedLockIds : hub.locks.map((l) => l.lock_id);
    if (!releaseId.trim() || ids.length === 0) return;
    void hub.createRelease(releaseId, releaseDesc, ids);
  };

  return (
    <div className={styles.panelScroll}>
      <form onSubmit={handleCreateRelease} className={styles.card}>
        <h3 className="section-title">Bundle New ML Training Release</h3>
        <div className={styles.filters}>
          <input
            className="text-input"
            value={releaseId}
            onChange={(e) => setReleaseId(e.target.value)}
            placeholder="Release ID"
          />
          <input
            className={`text-input ${styles.searchInput}`}
            value={releaseDesc}
            onChange={(e) => setReleaseDesc(e.target.value)}
            placeholder="Release description"
          />
          <button
            type="submit"
            className="btn btn-active"
            disabled={hub.busy || hub.locks.length === 0}
          >
            Create Release
          </button>
        </div>
        {hub.locks.length > 0 && (
          <div className="vault-stats">
            {hub.locks.map((l) => (
              <label key={l.lock_id} className="cache-pill" style={{ cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={selectedLockIds.includes(l.lock_id)}
                  onChange={() => toggleLockSelection(l.lock_id)}
                  style={{ marginRight: 4 }}
                />
                {l.lock_id} ({l.case_id})
              </label>
            ))}
          </div>
        )}
      </form>

      <div className={styles.grid}>
        {hub.releases.length === 0 ? (
          <div className={styles.empty}>No ML releases published yet.</div>
        ) : (
          hub.releases.map((rel) => (
            <div key={rel.release_id} className={styles.card}>
              <div className={styles.cardTop}>
                <strong>{rel.release_id}</strong>
                <span className="badge badge-voxel">{rel.lock_ids.length} locks</span>
              </div>
              <div className={styles.desc}>{rel.description}</div>
              <div className="vault-stats">
                {rel.lock_ids.map((id) => (
                  <span key={id} className="cache-pill">
                    {id}
                  </span>
                ))}
              </div>
              <div className={styles.metaLine}>
                By {rel.created_by} · {formatShortDate(rel.created_at)} · Merkle{" "}
                {rel.merkle_root.slice(0, 12)}
              </div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
