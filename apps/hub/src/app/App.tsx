import { useState } from "react";
import {
  DEFAULT_HUB_FILTER,
  filterAndSortHubCases,
  type HubCaseEntry,
  type HubFilterState,
  type VaultCommit,
} from "@medcontour/protocol";
import { CaseFilterBar, CaseList } from "../features/catalog";
import { HubHeader, type HubTab } from "../features/header";
import { CaseImportModal } from "../features/ingest";
import { CaseInspector } from "../features/inspector";
import { LiveRoomsView } from "../features/live-rooms";
import { LocksView } from "../features/locks";
import { ReleasesView } from "../features/releases";
import { useHubCatalog } from "../framework";
import styles from "./App.module.css";

export function App() {
  const hub = useHubCatalog();
  const [tab, setTab] = useState<HubTab>("cases");
  const [filter, setFilter] = useState<HubFilterState>(DEFAULT_HUB_FILTER);
  const [showImport, setShowImport] = useState(false);

  const modalities = Array.from(new Set(hub.hubCases.map((e) => e.case.modality))).sort();
  const visibleCases = filterAndSortHubCases(hub.hubCases, filter);
  const selectedEntry: HubCaseEntry | null =
    visibleCases.find((e) => e.case.case_id === hub.selectedCaseId) ??
    hub.hubCases.find((e) => e.case.case_id === hub.selectedCaseId) ??
    visibleCases[0] ??
    null;

  const handleOpenLatest = (entry: HubCaseEntry) => {
    if (!entry.latest_commit) return;
    hub.openInEditor({
      caseId: entry.case.case_id,
      commitId: entry.latest_commit.commit_id,
    });
  };

  const handleOpenCommit = (commit: VaultCommit) => {
    hub.openInEditor({
      caseId: commit.case_id,
      commitId: commit.commit_id,
    });
  };

  return (
    <section className={styles.shell}>
      <HubHeader
        hub={hub}
        tab={tab}
        onSelectTab={setTab}
        onOpenImport={() => setShowImport(true)}
      />

      {!hub.connected ? (
        <div className={styles.empty}>
          Connect to <code>med-vault-server</code> above to browse stored cases, WORM lockdowns, and
          live rooms.
        </div>
      ) : tab === "cases" ? (
        <div className={styles.casesView}>
          <CaseFilterBar
            filter={filter}
            modalities={modalities}
            onChangeFilter={setFilter}
            onReset={() => setFilter(DEFAULT_HUB_FILTER)}
          />
          <div className={styles.split}>
            <CaseList
              entries={visibleCases}
              selectedCaseId={selectedEntry?.case.case_id ?? null}
              busy={hub.busy}
              onSelectCase={(cid) => void hub.selectCase(cid)}
              onOpenLatest={handleOpenLatest}
            />
            <CaseInspector
              entry={selectedEntry}
              hub={hub}
              onOpenInEditor={handleOpenCommit}
            />
          </div>
        </div>
      ) : tab === "locks" ? (
        <LocksView hub={hub} />
      ) : tab === "releases" ? (
        <ReleasesView hub={hub} />
      ) : (
        <LiveRoomsView hub={hub} />
      )}

      <CaseImportModal open={showImport} hub={hub} onClose={() => setShowImport(false)} />
    </section>
  );
}

export default App;
