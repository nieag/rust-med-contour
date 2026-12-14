import { useState } from "react";
import { formatBytes } from "@medcontour/protocol";
import type { HubCatalogController } from "../../framework";
import styles from "./HubHeader.module.css";

export type HubTab = "cases" | "locks" | "releases" | "rooms";

interface HubHeaderProps {
  hub: HubCatalogController;
  tab: HubTab;
  onSelectTab: (tab: HubTab) => void;
  onOpenImport: () => void;
}

export function HubHeader({ hub, tab, onSelectTab, onOpenImport }: HubHeaderProps) {
  const [showServerBar, setShowServerBar] = useState(false);
  const [urlInput, setUrlInput] = useState(hub.serverUrl);
  const [tokenInput, setTokenInput] = useState(hub.token);
  const [editorInput, setEditorInput] = useState(hub.editorBaseUrl);

  const handleConnect = (e: React.FormEvent) => {
    e.preventDefault();
    hub.setEditorBaseUrl(editorInput);
    void hub.connect(urlInput, tokenInput);
  };

  return (
    <>
      <header className={styles.header}>
        <div>
          <h1 className={styles.title}>Data Vault Hub</h1>
          <div className={styles.muted}>
            Versioned imaging volumes, ROI snapshots, WORM provenance lockdowns, and live rooms
          </div>
        </div>
        <div className="btn-row">
          <button
            type="button"
            className="btn"
            onClick={() => setShowServerBar((prev) => !prev)}
          >
            {hub.connected ? "Server Settings" : "Connect Server"}
          </button>
          <button
            type="button"
            className="btn"
            disabled={!hub.connected || hub.busy}
            onClick={() => void hub.refresh()}
          >
            Refresh
          </button>
          <button
            type="button"
            className="btn btn-active"
            disabled={!hub.connected}
            onClick={onOpenImport}
          >
            + New Case
          </button>
        </div>
      </header>

      {(!hub.connected || showServerBar) && (
        <form onSubmit={handleConnect} className={styles.serverBar}>
          <input
            className="text-input"
            value={urlInput}
            onChange={(e) => setUrlInput(e.target.value)}
            placeholder="http://127.0.0.1:8080"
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
          <input
            className="text-input"
            value={editorInput}
            onChange={(e) => setEditorInput(e.target.value)}
            placeholder="http://127.0.0.1:5173"
            aria-label="Editor Base URL"
          />
          <button type="submit" className="btn btn-active" disabled={hub.busy}>
            {hub.busy ? "Connecting..." : hub.connected ? "Reconnect" : "Connect"}
          </button>
          {hub.connected && (
            <button type="button" className="btn" onClick={hub.disconnect}>
              Disconnect
            </button>
          )}
          {hub.error && <span className="vault-error">{hub.error}</span>}
        </form>
      )}

      {hub.status && (
        <div className={styles.metrics}>
          <div className={styles.metricCard}>
            <span className={styles.metricLabel}>Cases</span>
            <strong className={styles.metricVal}>{hub.status.cases}</strong>
          </div>
          <div className={styles.metricCard}>
            <span className={styles.metricLabel}>Commits</span>
            <strong className={styles.metricVal}>{hub.status.commits}</strong>
          </div>
          <div className={styles.metricCard}>
            <span className={styles.metricLabel}>WORM Locks</span>
            <strong className={styles.metricVal}>{hub.status.locks}</strong>
          </div>
          <div className={styles.metricCard}>
            <span className={styles.metricLabel}>ML Releases</span>
            <strong className={styles.metricVal}>{hub.status.releases}</strong>
          </div>
          <div className={styles.metricCard}>
            <span className={styles.metricLabel}>Storage (Hot / WORM)</span>
            <strong className={styles.metricVal}>
              {formatBytes(hub.status.hot_bytes)} / {formatBytes(hub.status.worm_bytes)}
            </strong>
          </div>
          <div className={styles.metricCard}>
            <span className={styles.metricLabel}>Live Rooms</span>
            <strong className={styles.metricVal}>{hub.activeRooms.length}</strong>
          </div>
          <div className={styles.metricCard}>
            <span className={styles.metricLabel}>Audit Chain</span>
            <strong
              className={`${styles.metricVal} ${hub.status.audit_chain_valid ? styles.ok : styles.err}`}
            >
              {hub.status.audit_chain_valid ? "Verified" : "Corrupted"}
            </strong>
          </div>
        </div>
      )}

      <div className={styles.tabs}>
        <button
          type="button"
          className={`btn ${tab === "cases" ? "btn-active" : ""}`}
          onClick={() => onSelectTab("cases")}
        >
          Cases ({hub.hubCases.length})
        </button>
        <button
          type="button"
          className={`btn ${tab === "locks" ? "btn-active" : ""}`}
          onClick={() => onSelectTab("locks")}
        >
          Locked Versions ({hub.locks.length})
        </button>
        <button
          type="button"
          className={`btn ${tab === "releases" ? "btn-active" : ""}`}
          onClick={() => onSelectTab("releases")}
        >
          ML Releases ({hub.releases.length})
        </button>
        <button
          type="button"
          className={`btn ${tab === "rooms" ? "btn-active" : ""}`}
          onClick={() => onSelectTab("rooms")}
        >
          Live Rooms ({hub.activeRooms.length})
        </button>
      </div>
    </>
  );
}
