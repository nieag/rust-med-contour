import { useState } from "react";
import type { CollabController, VaultSyncController } from "../../framework";
import styles from "./VaultPanel.module.css";

interface VaultPanelProps {
  vault: VaultSyncController;
  collab?: CollabController;
}

export function VaultPanel({ vault, collab }: VaultPanelProps) {
  const [urlInput, setUrlInput] = useState(vault.serverUrl);
  const [tokenInput, setTokenInput] = useState(vault.token);
  const [caseInput, setCaseInput] = useState(vault.selectedCaseId);
  const [commitMsg, setCommitMsg] = useState("Updated contours");
  const [lockReason, setLockReason] = useState("Clinical sign-off");
  const [releaseSlug, setReleaseSlug] = useState("train-release-v1");

  const caseLocks = vault.locks.filter((l) => l.case_id === vault.selectedCaseId);
  const orderedCommits = [...vault.commits].reverse();

  const handleConnect = (e: React.FormEvent) => {
    e.preventDefault();
    void vault.connect(urlInput, tokenInput);
  };

  const handleSave = (e: React.FormEvent) => {
    e.preventDefault();
    const targetCase = caseInput.trim() || vault.selectedCaseId;
    void vault.saveVersion(targetCase, vault.selectedBranch, commitMsg);
  };

  const handleCreateRelease = (e: React.FormEvent) => {
    e.preventDefault();
    const ids = caseLocks.map((l) => l.lock_id);
    if (!releaseSlug.trim() || ids.length === 0) return;
    void vault.createRelease(releaseSlug, `Release for ${vault.selectedCaseId}`, ids);
  };

  return (
    <aside className={styles.sidebarRight}>
      <div>
        <h3 className="section-title">Vault Server</h3>
        <form onSubmit={handleConnect} style={{ display: "flex", flexDirection: "column", gap: 6 }}>
          <input
            type="text"
            value={urlInput}
            onChange={(e) => setUrlInput(e.target.value)}
            placeholder="http://127.0.0.1:8080"
          />
          <input
            type="password"
            value={tokenInput}
            onChange={(e) => setTokenInput(e.target.value)}
            placeholder="Bearer token"
          />
          <div className="btn-row">
            <button className="btn btn-active" type="submit" disabled={vault.busy}>
              {vault.connected ? "Reconnect" : "Connect"}
            </button>
            {vault.connected && (
              <button
                className="btn"
                type="button"
                disabled={vault.busy}
                onClick={() => void vault.refresh()}
              >
                Refresh
              </button>
            )}
          </div>
        </form>

        {vault.status && (
          <div className="vault-stats" style={{ marginTop: 8 }}>
            <span className="cache-pill cache-pill-fresh">
              {vault.status.audit_chain_valid ? "Audit OK" : "Audit ERR"}
            </span>
            <span className="cache-pill">Cases: {vault.status.cases}</span>
            <span className="cache-pill">Locks: {vault.status.locks}</span>
            <span className="cache-pill">WORM: {vault.status.worm_blobs}</span>
          </div>
        )}

        {vault.error && <div className="vault-error">{vault.error}</div>}
      </div>

      {vault.connected && collab && (
        <div className="vault-card">
          <div className="roi-header">
            <span style={{ fontWeight: 600, fontSize: 12 }}>
              Live Room {collab.liveConnected ? "· Connected" : "· Off"}
            </span>
            <button
              type="button"
              className={`btn ${collab.liveEnabled ? "btn-active" : ""}`}
              style={{ padding: "2px 8px", fontSize: 10 }}
              onClick={() => collab.setLiveEnabled(!collab.liveEnabled)}
            >
              {collab.liveEnabled ? "Live On" : "Paused"}
            </button>
          </div>
          <div style={{ color: "var(--muted)", fontSize: 11 }}>
            Room: <code>{collab.roomCaseId ?? "-"}</code> · Uncommitted seq: {collab.seq} · Peers:{" "}
            {collab.peers.length}
          </div>
          {collab.peers.length > 0 && (
            <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
              {collab.peers.map((peer) => {
                const isSelf = peer.client_id === collab.selfClientId;
                const isFollowing = collab.followingClientId === peer.client_id;
                const planeLabel = peer.spatial?.plane
                  ? ` ${peer.spatial.plane.toUpperCase()}`
                  : "";
                const ijkLabel = peer.spatial
                  ? `IJK [${peer.spatial.crosshair_ijk.join(", ")}]${planeLabel}`
                  : "locating…";
                return (
                  <div key={peer.client_id} className="vault-commit">
                    <div className="vault-commit-row">
                      <span>
                        <span
                          className="collab-dot"
                          style={{ background: peer.color, marginRight: 5 }}
                        />
                        {peer.actor}
                        {isSelf ? " (you)" : ""}
                      </span>
                      {!isSelf && peer.spatial && (
                        <div style={{ display: "flex", gap: 4 }}>
                          <button
                            type="button"
                            className="btn"
                            style={{ padding: "1px 6px", fontSize: 10 }}
                            onClick={() => collab.jumpToPeer(peer.client_id)}
                          >
                            Jump
                          </button>
                          <button
                            type="button"
                            className={`btn ${isFollowing ? "btn-active" : ""}`}
                            style={{ padding: "1px 6px", fontSize: 10 }}
                            onClick={() => collab.toggleFollow(peer.client_id)}
                          >
                            {isFollowing ? "Following" : "Follow"}
                          </button>
                        </div>
                      )}
                    </div>
                    <div className="vault-commit-msg">{ijkLabel}</div>
                  </div>
                );
              })}
            </div>
          )}
          {collab.error && <div className="vault-error">{collab.error}</div>}
        </div>
      )}

      {vault.connected && (
        <>
          <div>
            <h3 className="section-title">Case &amp; Save Version</h3>
            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {vault.cases.length > 0 && (
                <select
                  value={
                    vault.cases.some((c) => c.case_id === vault.selectedCaseId)
                      ? vault.selectedCaseId
                      : ""
                  }
                  onChange={(e) => {
                    const next = e.target.value;
                    if (next) {
                      setCaseInput(next);
                      void vault.selectCase(next);
                    }
                  }}
                >
                  {vault.cases.map((c) => (
                    <option key={c.case_id} value={c.case_id}>
                      {c.case_id} ({c.modality})
                    </option>
                  ))}
                  {!vault.cases.some((c) => c.case_id === vault.selectedCaseId) && (
                    <option value="">New case...</option>
                  )}
                </select>
              )}

              <form onSubmit={handleSave} style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <div style={{ display: "grid", gridTemplateColumns: "1fr 84px", gap: 5 }}>
                  <input
                    type="text"
                    value={caseInput}
                    onChange={(e) => setCaseInput(e.target.value)}
                    placeholder="case-id"
                  />
                  <input
                    type="text"
                    value={vault.selectedBranch}
                    onChange={(e) => vault.setSelectedBranch(e.target.value)}
                    placeholder="main"
                  />
                </div>
                <input
                  type="text"
                  value={commitMsg}
                  onChange={(e) => setCommitMsg(e.target.value)}
                  placeholder="Commit message"
                />
                <button className="btn btn-active" type="submit" disabled={vault.busy}>
                  {vault.loadedCaseId === (caseInput.trim() || vault.selectedCaseId) &&
                  vault.activeCommitId
                    ? vault.dirty
                      ? "Save Version* (ROI delta)"
                      : "Save Version (ROI delta)"
                    : "Save New Case Version"}
                </button>
              </form>
            </div>
          </div>

          <div>
            <h3 className="section-title">History ({orderedCommits.length})</h3>
            <div style={{ display: "flex", flexDirection: "column", gap: 6, marginBottom: 8 }}>
              <input
                type="text"
                value={lockReason}
                onChange={(e) => setLockReason(e.target.value)}
                placeholder="Lock reason"
              />
            </div>

            <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {orderedCommits.map((commit) => {
                const commitLocks = vault.locks.filter((l) => l.commit_id === commit.commit_id);
                const isActive = vault.activeCommitId === commit.commit_id;
                const primaryLock = commitLocks[0] ?? null;

                return (
                  <div
                    key={commit.commit_id}
                    className={`vault-card ${isActive ? styles.activeCard : ""}`}
                  >
                    <div className="roi-header">
                      <code style={{ fontSize: 11 }}>{commit.commit_id.slice(0, 10)}</code>
                      <div style={{ display: "flex", gap: 4 }}>
                        {isActive && <span className="badge badge-active-commit">Active</span>}
                        {primaryLock && <span className="badge badge-locked">WORM</span>}
                      </div>
                    </div>

                    <div style={{ fontWeight: 600, fontSize: 12 }}>{commit.message}</div>
                    <div style={{ color: "var(--muted)", fontSize: 11 }}>
                      by {commit.author} · {commit.rois.length} ROIs
                    </div>

                    <div className="btn-row">
                      <button
                        className="btn"
                        type="button"
                        disabled={vault.busy}
                        onClick={() => void vault.openCommit(commit)}
                      >
                        Open
                      </button>
                      {!primaryLock && (
                        <button
                          className="btn"
                          type="button"
                          disabled={vault.busy}
                          onClick={() => void vault.lockCommit(commit.commit_id, lockReason)}
                        >
                          Lock
                        </button>
                      )}
                      {primaryLock && (
                        <>
                          <button
                            className="btn"
                            type="button"
                            disabled={vault.busy}
                            onClick={() => void vault.downloadLockImage(primaryLock.lock_id)}
                          >
                            CT .nii
                          </button>
                          <button
                            className="btn"
                            type="button"
                            disabled={vault.busy}
                            onClick={() => void vault.downloadLockLabels(primaryLock.lock_id)}
                          >
                            Labels .nii
                          </button>
                        </>
                      )}
                    </div>

                    {primaryLock && (
                      <div style={{ color: "var(--muted)", fontSize: 10 }}>
                        Lock: <code>{primaryLock.lock_id}</code>
                      </div>
                    )}
                  </div>
                );
              })}

              {orderedCommits.length === 0 && (
                <div style={{ color: "var(--muted)", fontSize: 11 }}>
                  No commits yet for <code>{vault.selectedCaseId}</code>.
                </div>
              )}
            </div>
          </div>

          <div>
            <h3 className="section-title">Releases ({vault.releases.length})</h3>
            {caseLocks.length > 0 && (
              <form
                onSubmit={handleCreateRelease}
                style={{ display: "flex", gap: 5, marginBottom: 8 }}
              >
                <input
                  type="text"
                  value={releaseSlug}
                  onChange={(e) => setReleaseSlug(e.target.value)}
                  placeholder="release-v1"
                />
                <button className="btn" type="submit" disabled={vault.busy}>
                  + Release
                </button>
              </form>
            )}
            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {vault.releases.map((rel) => (
                <div key={rel.release_id} className="vault-card">
                  <div className="roi-header">
                    <strong>{rel.release_id}</strong>
                    <span className="cache-pill">{rel.lock_ids.length} locks</span>
                  </div>
                  <div style={{ color: "var(--muted)", fontSize: 11 }}>{rel.description}</div>
                </div>
              ))}
            </div>
          </div>
        </>
      )}
    </aside>
  );
}
