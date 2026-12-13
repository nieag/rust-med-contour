import { useState } from "react";
import { CollabOverlay } from "./features/CollabOverlay";
import { QuadViewport } from "./features/QuadViewport";
import { RoiPanel } from "./features/RoiPanel";
import { StatusBar } from "./features/StatusBar";
import { ToolPalette } from "./features/ToolPalette";
import { TopBar } from "./features/TopBar";
import { VaultHub } from "./features/VaultHub";
import { VaultPanel } from "./features/VaultPanel";
import { useCollab, useVault, useWorkbench } from "./framework";

export function App() {
  const wb = useWorkbench();
  const vault = useVault(wb);
  const collab = useCollab(wb, vault);
  const [activeView, setActiveView] = useState<"hub" | "viewer">("hub");
  const [rightTab, setRightTab] = useState<"rois" | "vault">("rois");
  const selectedRoi = wb.session?.rois.find((r) => r.id === wb.selectedRoiId) ?? null;
  const otherRois = wb.session?.rois.filter((r) => r.id !== wb.selectedRoiId) ?? [];

  const handleStageMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    collab.updateCursor((e.clientX - rect.left) / rect.width, (e.clientY - rect.top) / rect.height);
  };

  return (
    <div className="app-shell">
      <TopBar
        activeView={activeView}
        onChangeView={setActiveView}
        vaultConnected={vault.connected}
        hubCaseCount={vault.hubCases.length}
        activeCaseLabel={vault.loadedCaseId}
        session={wb.session}
        onCommand={collab.dispatch}
        onLoadNifti={wb.loadNifti}
        onLoadRtstruct={wb.loadRtstruct}
        onExportRtstruct={wb.exportRtstruct}
        onExportNifti={wb.exportNifti}
        onRunQa={wb.runQa}
      />

      <div className="app-body">
        <main className="main-grid">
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
            className="viewport-stage"
            onPointerMove={handleStageMove}
            onPointerLeave={collab.clearCursor}
          >
            <QuadViewport
              transport={wb.transport}
              session={wb.session}
              selectedRoiId={wb.selectedRoiId}
              tool={wb.tool}
              brushRadius={wb.brushRadius}
              onSessionUpdate={wb.syncSelection}
              onError={wb.setStatusMsg}
              onCommand={collab.dispatch}
            />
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

          <div className="right-column">
            <div className="sidebar-tabs">
              <button
                type="button"
                className={`tab-btn ${rightTab === "rois" ? "tab-btn-active" : ""}`}
                onClick={() => setRightTab("rois")}
              >
                Structures ({wb.session?.rois.length ?? 0})
              </button>
              <button
                type="button"
                className={`tab-btn ${rightTab === "vault" ? "tab-btn-active" : ""}`}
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

        {activeView === "hub" && (
          <div className="hub-layer">
            <VaultHub vault={vault} onEnterViewer={() => setActiveView("viewer")} />
          </div>
        )}
      </div>

      <StatusBar transport={wb.transport} session={wb.session} statusMsg={wb.statusMsg} />
    </div>
  );
}

export default App;
