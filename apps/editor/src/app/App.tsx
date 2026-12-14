import { useState } from "react";
import { StatusBar, TopBar } from "../features/chrome";
import { CollabOverlay } from "../features/collab";
import { RoiPanel } from "../features/structures";
import { ToolPalette } from "../features/tools";
import { VaultPanel } from "../features/vault-sync";
import { QuadViewport } from "../features/viewport";
import { useCollab, useVaultSync, useWorkbench } from "../framework";
import styles from "./App.module.css";

export function App() {
  const wb = useWorkbench();
  const vault = useVaultSync(wb);
  const collab = useCollab(wb, vault);
  const [rightTab, setRightTab] = useState<"rois" | "vault">("rois");
  const selectedRoi = wb.session?.rois.find((r) => r.id === wb.selectedRoiId) ?? null;
  const otherRois = wb.session?.rois.filter((r) => r.id !== wb.selectedRoiId) ?? [];

  const handleStageMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    collab.updateCursor((e.clientX - rect.left) / rect.width, (e.clientY - rect.top) / rect.height);
  };

  return (
    <div className={styles.appShell}>
      <TopBar
        hubUrl={vault.serverUrl}
        vaultConnected={vault.connected}
        activeCaseLabel={vault.loadedCaseId}
        session={wb.session}
        onCommand={collab.dispatch}
        onLoadNifti={wb.loadNifti}
        onLoadRtstruct={wb.loadRtstruct}
        onExportRtstruct={wb.exportRtstruct}
        onExportNifti={wb.exportNifti}
        onRunQa={wb.runQa}
      />

      <main className={styles.mainGrid}>
        <ToolPalette
          tool={wb.tool}
          setTool={wb.setTool}
          brushRadius={wb.brushRadius}
          setBrushRadius={wb.setBrushRadius}
          viewState={wb.session?.view_state ?? null}
          selectedRoi={selectedRoi}
          otherRois={otherRois}
          onCommand={collab.dispatch}
        />

        <div
          ref={collab.stageRef}
          className={styles.viewportStage}
          onPointerMove={handleStageMove}
          onPointerLeave={collab.clearCursor}
        >
          <QuadViewport workbench={wb} onCommand={collab.dispatch} />
          <CollabOverlay
            liveConnected={collab.liveConnected}
            roomCaseId={collab.roomCaseId}
            selfColor={collab.selfColor}
            peers={collab.peers}
            remotePeers={collab.remotePeers}
            session={wb.session}
            stageSize={collab.stageSize}
            followingClientId={collab.followingClientId}
            onJumpToPeer={collab.jumpToPeer}
            onToggleFollow={collab.toggleFollow}
          />
        </div>

        <div className={styles.rightColumn}>
          <div className={styles.sidebarTabs}>
            <button
              type="button"
              className={`${styles.tabBtn} ${rightTab === "rois" ? styles.tabBtnActive : ""}`}
              onClick={() => setRightTab("rois")}
            >
              Structures ({wb.session?.rois.length ?? 0})
            </button>
            <button
              type="button"
              className={`${styles.tabBtn} ${rightTab === "vault" ? styles.tabBtnActive : ""}`}
              onClick={() => setRightTab("vault")}
            >
              Vault {vault.connected ? `(${vault.commits.length})` : ""}
            </button>
          </div>
          {rightTab === "rois" ? (
            <RoiPanel
              rois={wb.session?.rois ?? []}
              selectedId={wb.selectedRoiId}
              onSelect={wb.setSelectedRoiId}
              onCommand={collab.dispatch}
            />
          ) : (
            <VaultPanel vault={vault} collab={collab} />
          )}
        </div>
      </main>

      <StatusBar
        transportMode={wb.transportMode}
        transportGpuLabel={wb.transportGpuLabel}
        session={wb.session}
        statusMsg={wb.statusMsg}
      />
    </div>
  );
}

export default App;
