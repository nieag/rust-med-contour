import { useState } from "react";
import type { VaultController } from "../framework";
import {
  DEFAULT_HUB_FILTER,
  filterAndSortHubCases,
  formatBytes,
  formatShortDate,
  type HubCaseEntry,
  type HubFilterState,
  type HubLockFilter,
  type HubSortKey,
  type VaultCommit,
} from "../shared";
import { HubImportModal } from "./HubImportModal";
import { HubInspector } from "./HubInspector";

interface VaultHubProps {
  vault: VaultController;
  onEnterViewer: () => void;
}

type HubTab = "cases" | "locks" | "releases" | "rooms";

export function VaultHub({ vault, onEnterViewer }: VaultHubProps) {
  const [tab, setTab] = useState<HubTab>("cases");
  const [filter, setFilter] = useState<HubFilterState>(DEFAULT_HUB_FILTER);
  const [lockQuery, setLockQuery] = useState("");
  const [showServerBar, setShowServerBar] = useState(false);
  const [showImport, setShowImport] = useState(false);
  const [urlInput, setUrlInput] = useState(vault.serverUrl);
  const [tokenInput, setTokenInput] = useState(vault.token);
  const [releaseId, setReleaseId] = useState("ml-train-v1");
  const [releaseDesc, setReleaseDesc] = useState("Curated training release");
  const [selectedLockIds, setSelectedLockIds] = useState<string[]>([]);

  const modalities = Array.from(new Set(vault.hubCases.map((e) => e.case.modality))).sort();
  const visibleCases = filterAndSortHubCases(vault.hubCases, filter);
  const selectedEntry: HubCaseEntry | null =
    visibleCases.find((e) => e.case.case_id === vault.selectedCaseId) ??
    vault.hubCases.find((e) => e.case.case_id === vault.selectedCaseId) ??
    visibleCases[0] ??
    null;

  const lockQ = lockQuery.trim().toLowerCase();
  const visibleLocks = vault.locks.filter((lock) => {
    if (!lockQ) return true;
    return [
      lock.lock_id,
      lock.case_id,
      lock.locked_by,
      lock.reason,
      ...lock.pinned_rois.map((r) => r.name),
    ].some((v) => v.toLowerCase().includes(lockQ));
  });

  const handleOpenLatest = async (entry: HubCaseEntry) => {
    const ok = await vault.openCaseLatest(entry);
    if (ok) onEnterViewer();
  };

  const handleOpenCommit = async (commit: VaultCommit) => {
    const ok = await vault.openCommit(commit);
    if (ok) onEnterViewer();
  };

  const handleConnect = (e: React.FormEvent) => {
    e.preventDefault();
    void vault.connect(urlInput, tokenInput);
  };

  const toggleLockSelection = (lockId: string) => {
    setSelectedLockIds((prev) =>
      prev.includes(lockId) ? prev.filter((id) => id !== lockId) : [...prev, lockId]
    );
  };

  const handleCreateRelease = (e: React.FormEvent) => {
    e.preventDefault();
    const ids =
      selectedLockIds.length > 0 ? selectedLockIds : vault.locks.map((l) => l.lock_id);
    if (!releaseId.trim() || ids.length === 0) return;
    void vault.createRelease(releaseId, releaseDesc, ids);
  };

  return (
    <section className="hub-shell">
      <div className="hub-header">
        <div>
          <h1 className="hub-title">Data Vault Hub</h1>
          <div className="hub-muted">
            Versioned imaging volumes, ROI snapshots, WORM provenance lockdowns, and live rooms
          </div>
        </div>
        <div className="btn-row">
          <button
            type="button"
            className="btn"
            onClick={() => setShowServerBar((prev) => !prev)}
          >
            {vault.connected ? "Server Settings" : "Connect Server"}
          </button>
          <button
            type="button"
            className="btn"
            disabled={!vault.connected || vault.busy}
            onClick={() => void vault.refresh()}
          >
            Refresh
          </button>
          <button
            type="button"
            className="btn btn-active"
            disabled={!vault.connected}
            onClick={() => setShowImport(true)}
          >
            + New Case
          </button>
        </div>
      </div>

      {(!vault.connected || showServerBar) && (
        <form onSubmit={handleConnect} className="hub-server-bar">
          <input
            className="text-input"
            value={urlInput}
            onChange={(e) => setUrlInput(e.target.value)}
            placeholder="http://127.0.0.1:8788"
            aria-label="Vault Server URL"
          />
          <input
            className="text-input"
            type="password"
            value={tokenInput}
            onChange={(e) => setTokenInput(e.target.value)}
            placeholder="Bearer token"
            aria-label="Vault Bearer Token"
          />
          <button type="submit" className="btn btn-active" disabled={vault.busy}>
            {vault.busy ? "Connecting..." : vault.connected ? "Reconnect" : "Connect"}
          </button>
          {vault.connected && (
            <button type="button" className="btn" onClick={vault.disconnect}>
              Disconnect
            </button>
          )}
          {vault.error && <span className="vault-error">{vault.error}</span>}
        </form>
      )}

      {vault.status && (
        <div className="hub-metrics">
          <div className="hub-metric-card">
            <span className="hub-metric-label">Cases</span>
            <strong className="hub-metric-val">{vault.status.cases}</strong>
          </div>
          <div className="hub-metric-card">
            <span className="hub-metric-label">Commits</span>
            <strong className="hub-metric-val">{vault.status.commits}</strong>
          </div>
          <div className="hub-metric-card">
            <span className="hub-metric-label">WORM Locks</span>
            <strong className="hub-metric-val">{vault.status.locks}</strong>
          </div>
          <div className="hub-metric-card">
            <span className="hub-metric-label">ML Releases</span>
            <strong className="hub-metric-val">{vault.status.releases}</strong>
          </div>
          <div className="hub-metric-card">
            <span className="hub-metric-label">Storage (Hot / WORM)</span>
            <strong className="hub-metric-val">
              {formatBytes(vault.status.hot_bytes)} / {formatBytes(vault.status.worm_bytes)}
            </strong>
          </div>
          <div className="hub-metric-card">
            <span className="hub-metric-label">Live Rooms</span>
            <strong className="hub-metric-val">{vault.activeRooms.length}</strong>
          </div>
          <div className="hub-metric-card">
            <span className="hub-metric-label">Audit Chain</span>
            <strong
              className={`hub-metric-val ${vault.status.audit_chain_valid ? "hub-ok" : "hub-err"}`}
            >
              {vault.status.audit_chain_valid ? "Verified" : "Corrupted"}
            </strong>
          </div>
        </div>
      )}

      <div className="hub-tabs">
        <button
          type="button"
          className={`btn ${tab === "cases" ? "btn-active" : ""}`}
          onClick={() => setTab("cases")}
        >
          Cases ({vault.hubCases.length})
        </button>
        <button
          type="button"
          className={`btn ${tab === "locks" ? "btn-active" : ""}`}
          onClick={() => setTab("locks")}
        >
          Locked Versions ({vault.locks.length})
        </button>
        <button
          type="button"
          className={`btn ${tab === "releases" ? "btn-active" : ""}`}
          onClick={() => setTab("releases")}
        >
          ML Releases ({vault.releases.length})
        </button>
        <button
          type="button"
          className={`btn ${tab === "rooms" ? "btn-active" : ""}`}
          onClick={() => setTab("rooms")}
        >
          Live Rooms ({vault.activeRooms.length})
        </button>
      </div>

      {!vault.connected ? (
        <div className="hub-empty">
          Connect to <code>med-vault-server</code> above to browse stored cases, WORM lockdowns, and live rooms, or switch to the <strong>Viewer</strong> to work locally.
        </div>
      ) : tab === "cases" ? (
        <div className="hub-cases-view">
          <div className="hub-filters">
            <input
              className="text-input hub-search-input"
              value={filter.query}
              onChange={(e) => setFilter((f) => ({ ...f, query: e.target.value }))}
              placeholder="Search case ID, description, ROI name, author, message..."
              aria-label="Search cases"
            />
            <select
              value={filter.modality}
              onChange={(e) => setFilter((f) => ({ ...f, modality: e.target.value }))}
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
              onChange={(e) =>
                setFilter((f) => ({ ...f, lockFilter: e.target.value as HubLockFilter }))
              }
              aria-label="Filter by lock status"
            >
              <option value="all">All Versions</option>
              <option value="locked">Locked (WORM)</option>
              <option value="unlocked">Unlocked Only</option>
            </select>
            <select
              value={filter.roiType}
              onChange={(e) => setFilter((f) => ({ ...f, roiType: e.target.value }))}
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
              onClick={() => setFilter((f) => ({ ...f, liveOnly: !f.liveOnly }))}
            >
              Live Only
            </button>
            <select
              value={filter.sortBy}
              onChange={(e) =>
                setFilter((f) => ({ ...f, sortBy: e.target.value as HubSortKey }))
              }
              aria-label="Sort cases"
            >
              <option value="updated_desc">Recently Updated</option>
              <option value="name_asc">Case ID (A-Z)</option>
              <option value="commits_desc">Most Commits</option>
              <option value="rois_desc">Most ROIs</option>
            </select>
            <button
              type="button"
              className="btn"
              onClick={() => setFilter(DEFAULT_HUB_FILTER)}
            >
              Reset
            </button>
          </div>

          <div className="hub-split">
            <div className="hub-list">
              {visibleCases.length === 0 ? (
                <div className="hub-empty">No matching cases found.</div>
              ) : (
                visibleCases.map((entry) => {
                  const isSelected = selectedEntry?.case.case_id === entry.case.case_id;
                  const rois = entry.latest_commit?.rois ?? [];
                  return (
                    <div
                      key={entry.case.case_id}
                      className={`hub-case-card ${isSelected ? "selected" : ""}`}
                      onClick={() => void vault.selectCase(entry.case.case_id)}
                    >
                      <div className="hub-case-card-top">
                        <div className="hub-case-title">
                          <code>{entry.case.case_id}</code>
                          <span className="badge badge-voxel">{entry.case.modality}</span>
                          {entry.lock_count > 0 && (
                            <span className="badge badge-mesh">LOCKED ({entry.lock_count})</span>
                          )}
                          {entry.active_peers.length > 0 && (
                            <span className="cache-pill">
                              <span className="collab-dot" style={{ background: "#2dd4bf", marginRight: 4 }} />
                              {entry.active_peers.length} live
                            </span>
                          )}
                        </div>
                        <button
                          type="button"
                          className="btn btn-active"
                          disabled={vault.busy || !entry.latest_commit}
                          onClick={(e) => {
                            e.stopPropagation();
                            void handleOpenLatest(entry);
                          }}
                        >
                          Open
                        </button>
                      </div>

                      <div className="hub-case-desc">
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

                      <div className="hub-meta-line">
                        {entry.commit_count} commits · {entry.branches.length} branches · Updated{" "}
                        {formatShortDate(entry.updated_at)}
                      </div>
                    </div>
                  );
                })
              )}
            </div>

            <HubInspector
              entry={selectedEntry}
              vault={vault}
              onOpenInViewer={handleOpenCommit}
            />
          </div>
        </div>
      ) : tab === "locks" ? (
        <div className="hub-panel-scroll">
          <div className="hub-filters">
            <input
              className="text-input hub-search-input"
              value={lockQuery}
              onChange={(e) => setLockQuery(e.target.value)}
              placeholder="Filter locked versions by lock ID, case ID, actor, reason, or ROI..."
              aria-label="Filter locks"
            />
          </div>
          <div className="hub-grid">
            {visibleLocks.length === 0 ? (
              <div className="hub-empty">No matching WORM locks.</div>
            ) : (
              visibleLocks.map((lock) => (
                <div key={lock.lock_id} className="hub-card">
                  <div className="hub-case-card-top">
                    <div className="hub-case-title">
                      <strong>{lock.lock_id}</strong>
                      <code>{lock.case_id}</code>
                      <span className="badge badge-mesh">WORM</span>
                    </div>
                    <button
                      type="button"
                      className="btn btn-active"
                      disabled={vault.busy}
                      onClick={() =>
                        void vault.openLockInViewer(lock).then((ok) => {
                          if (ok) onEnterViewer();
                        })
                      }
                    >
                      Open in Viewer
                    </button>
                  </div>
                  <div className="hub-case-desc">{lock.reason}</div>
                  <div className="vault-stats">
                    {lock.pinned_rois.map((pin) => (
                      <span key={pin.roi_id} className="cache-pill">
                        {pin.name} ({pin.volume_cc.toFixed(1)} cc)
                      </span>
                    ))}
                  </div>
                  <div className="hub-case-card-top">
                    <span className="hub-meta-line">
                      By {lock.locked_by} · Commit {lock.commit_id.slice(0, 10)} · Merkle{" "}
                      {lock.merkle_root.slice(0, 10)}
                    </span>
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
                </div>
              ))
            )}
          </div>
        </div>
      ) : tab === "releases" ? (
        <div className="hub-panel-scroll">
          <form onSubmit={handleCreateRelease} className="hub-card">
            <h3 className="section-title">Bundle New ML Training Release</h3>
            <div className="hub-filters">
              <input
                className="text-input"
                value={releaseId}
                onChange={(e) => setReleaseId(e.target.value)}
                placeholder="Release ID"
              />
              <input
                className="text-input hub-search-input"
                value={releaseDesc}
                onChange={(e) => setReleaseDesc(e.target.value)}
                placeholder="Release description"
              />
              <button
                type="submit"
                className="btn btn-active"
                disabled={vault.busy || vault.locks.length === 0}
              >
                Create Release
              </button>
            </div>
            {vault.locks.length > 0 && (
              <div className="vault-stats">
                {vault.locks.map((l) => (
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

          <div className="hub-grid">
            {vault.releases.length === 0 ? (
              <div className="hub-empty">No ML releases published yet.</div>
            ) : (
              vault.releases.map((rel) => (
                <div key={rel.release_id} className="hub-card">
                  <div className="hub-case-card-top">
                    <strong>{rel.release_id}</strong>
                    <span className="badge badge-voxel">{rel.lock_ids.length} locks</span>
                  </div>
                  <div className="hub-case-desc">{rel.description}</div>
                  <div className="vault-stats">
                    {rel.lock_ids.map((id) => (
                      <span key={id} className="cache-pill">
                        {id}
                      </span>
                    ))}
                  </div>
                  <div className="hub-meta-line">
                    By {rel.created_by} · {formatShortDate(rel.created_at)} · Merkle{" "}
                    {rel.merkle_root.slice(0, 12)}
                  </div>
                </div>
              ))
            )}
          </div>
        </div>
      ) : (
        <div className="hub-panel-scroll">
          <div className="hub-grid">
            {vault.activeRooms.length === 0 ? (
              <div className="hub-empty">
                No active WebSocket editing rooms right now. Open any case in the Viewer to start a live session.
              </div>
            ) : (
              vault.activeRooms.map((room) => {
                const entry = vault.hubCases.find((c) => c.case.case_id === room.case_id) ?? null;
                return (
                  <div key={room.case_id} className="hub-card">
                    <div className="hub-case-card-top">
                      <div className="hub-case-title">
                        <span className="collab-dot" style={{ background: "#2dd4bf" }} />
                        <code>{room.case_id}</code>
                        <span className="badge badge-voxel">{room.peer_count} online</span>
                      </div>
                      <button
                        type="button"
                        className="btn btn-active"
                        disabled={!entry?.latest_commit || vault.busy}
                        onClick={() => {
                          if (entry) void handleOpenLatest(entry);
                        }}
                      >
                        Join in Viewer
                      </button>
                    </div>
                    <div className="vault-stats">
                      {room.peer_actors.map((actor, idx) => (
                        <span key={`${actor}-${idx}`} className="cache-pill">
                          {actor}
                        </span>
                      ))}
                    </div>
                    <div className="hub-meta-line">
                      Uncommitted live commands: {room.pending_commands}
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </div>
      )}

      <HubImportModal
        open={showImport}
        vault={vault}
        onClose={() => setShowImport(false)}
        onOpenedInViewer={onEnterViewer}
      />
    </section>
  );
}
