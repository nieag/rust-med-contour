import { StatusBar, TopBar } from "../features/chrome";
import { RoiPanel } from "../features/structures";
import { ToolPalette } from "../features/tools";
import { QuadViewport } from "../features/viewport";
import { useWorkbench } from "../framework";
import styles from "./App.module.css";

export function App() {
  const wb = useWorkbench();
  const selectedRoi = wb.session?.rois.find((r) => r.id === wb.selectedRoiId) ?? null;
  const otherRois = wb.session?.rois.filter((r) => r.id !== wb.selectedRoiId) ?? [];

  return (
    <div className={styles.appShell}>
      <TopBar
        session={wb.session}
        onCommand={wb.dispatch}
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
          sliceLock={wb.sliceLock}
          setSliceLock={wb.setSliceLock}
          viewState={wb.session?.view_state ?? null}
          selectedRoi={selectedRoi}
          otherRois={otherRois}
          onCommand={wb.dispatch}
        />

        <div className={styles.viewportStage}>
          <QuadViewport workbench={wb} onCommand={wb.dispatch} />
        </div>

        <div className={styles.rightColumn}>
          <RoiPanel
            rois={wb.session?.rois ?? []}
            selectedId={wb.selectedRoiId}
            onSelect={wb.setSelectedRoiId}
            onCommand={wb.dispatch}
          />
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
