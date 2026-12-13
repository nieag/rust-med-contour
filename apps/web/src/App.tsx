import { useState } from "react";
import { QuadViewport } from "./features/QuadViewport";
import { RoiPanel } from "./features/RoiPanel";
import { StatusBar } from "./features/StatusBar";
import { ToolPalette } from "./features/ToolPalette";
import { TopBar } from "./features/TopBar";
import { VaultPanel } from "./features/VaultPanel";
import { useVault, useWorkbench } from "./framework";

export function App() {
  const wb = useWorkbench();
  const vault = useVault(wb);
  const [rightTab, setRightTab] = useState<"rois" | "vault">("rois");
  const selectedRoi = wb.session?.rois.find((r) => r.id === wb.selectedRoiId) ?? null;
  const otherRois = wb.session?.rois.filter((r) => r.id !== wb.selectedRoiId) ?? [];

  return (
    <div className="app-shell">
      <TopBar
        session={wb.session}
        onCommand={wb.dispatch}
        onLoadNifti={wb.loadNifti}
        onLoadRtstruct={wb.loadRtstruct}
        onExportRtstruct={wb.exportRtstruct}
        onExportNifti={wb.exportNifti}
        onRunQa={wb.runQa}
      />

      <main className="main-grid">
        <ToolPalette
          tool={wb.tool}
          setTool={wb.setTool}
          brushRadius={wb.brushRadius}
          setBrushRadius={wb.setBrushRadius}
          viewState={wb.session?.view_state ?? null}
          selectedRoi={selectedRoi}
          otherRois={otherRois}
          onCommand={wb.dispatch}
        />

        <QuadViewport
          transport={wb.transport}
          session={wb.session}
          selectedRoiId={wb.selectedRoiId}
          tool={wb.tool}
          brushRadius={wb.brushRadius}
          onSessionUpdate={wb.syncSelection}
          onError={wb.setStatusMsg}
          onCommand={wb.dispatch}
        />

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
              onCommand={wb.dispatch}
            />
          ) : (
            <VaultPanel vault={vault} />
          )}
        </div>
      </main>

      <StatusBar transport={wb.transport} session={wb.session} statusMsg={wb.statusMsg} />
    </div>
  );
}

export default App;
