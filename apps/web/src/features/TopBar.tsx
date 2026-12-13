import { useRef } from "react";
import type { EditCommand, PhantomKind, SessionSummary } from "../shared";

interface TopBarProps {
  activeView: "hub" | "viewer";
  onChangeView: (view: "hub" | "viewer") => void;
  vaultConnected: boolean;
  hubCaseCount: number;
  activeCaseLabel: string | null;
  session: SessionSummary | null;
  onCommand: (cmd: EditCommand) => void;
  onLoadNifti: (bytes: Uint8Array) => void;
  onLoadRtstruct: (bytes: Uint8Array) => void;
  onExportRtstruct: () => void;
  onExportNifti: () => void;
  onRunQa?: () => void;
}

export function TopBar({
  activeView,
  onChangeView,
  vaultConnected,
  hubCaseCount,
  activeCaseLabel,
  session,
  onCommand,
  onLoadNifti,
  onLoadRtstruct,
  onExportRtstruct,
  onExportNifti,
  onRunQa,
}: TopBarProps) {
  const niftiInput = useRef<HTMLInputElement>(null);
  const rtInput = useRef<HTMLInputElement>(null);

  const wl = session?.view_state.window_level;
  const vs = session?.view_state;

  const readFileBytes = async (file: File | undefined, cb: (b: Uint8Array) => void) => {
    if (!file) return;
    const buf = await file.arrayBuffer();
    cb(new Uint8Array(buf));
  };

  return (
    <header className="topbar">
      <span className="brand">rust-med-contour</span>

      <div className="view-switcher">
        <button
          type="button"
          className={`btn ${activeView === "hub" ? "btn-active" : ""}`}
          onClick={() => onChangeView("hub")}
        >
          Hub ({hubCaseCount})
        </button>
        <button
          type="button"
          className={`btn ${activeView === "viewer" ? "btn-active" : ""}`}
          onClick={() => onChangeView("viewer")}
        >
          Viewer
        </button>
      </div>

      <span className="cache-pill">
        Vault: {vaultConnected ? "Connected" : "Offline"}
        {activeCaseLabel ? ` · ${activeCaseLabel}` : ""}
      </span>

      {activeView === "viewer" && (
        <>
          <div className="sep" />

          <select
            aria-label="Phantom preset"
            defaultValue="pelvis"
            onChange={(e) => onCommand({ type: "load_phantom", kind: e.target.value as PhantomKind })}
          >
            <option value="pelvis">Phantom: Pelvis</option>
            <option value="thorax">Phantom: Thorax</option>
            <option value="calibration">Phantom: Calibration</option>
          </select>

          <div className="sep" />

          <span style={{ color: "var(--muted)", fontSize: 11 }}>W/L:</span>
          <button
            className="btn"
            onClick={() => onCommand({ type: "set_window_level", center: 40, width: 400 })}
          >
            Soft Tissue
          </button>
          <button
            className="btn"
            onClick={() => onCommand({ type: "set_window_level", center: -600, width: 1500 })}
          >
            Lung
          </button>
          <button
            className="btn"
            onClick={() => onCommand({ type: "set_window_level", center: 400, width: 1800 })}
          >
            Bone
          </button>
          {wl && (
            <span style={{ color: "var(--muted)", fontSize: 11 }}>
              ({Math.round(wl.center)} / {Math.round(wl.width)})
            </span>
          )}

          <div className="sep" />

          {vs && (
            <div className="btn-row">
              <button
                className={`btn ${vs.show_voxel_fill ? "btn-active" : ""}`}
                onClick={() =>
                  onCommand({
                    type: "set_display_flags",
                    show_voxel_fill: !vs.show_voxel_fill,
                    show_contours: vs.show_contours,
                    show_crosshair: vs.show_crosshair,
                  })
                }
              >
                Fill
              </button>
              <button
                className={`btn ${vs.show_contours ? "btn-active" : ""}`}
                onClick={() =>
                  onCommand({
                    type: "set_display_flags",
                    show_voxel_fill: vs.show_voxel_fill,
                    show_contours: !vs.show_contours,
                    show_crosshair: vs.show_crosshair,
                  })
                }
              >
                Contours
              </button>
              <button
                className={`btn ${vs.show_crosshair ? "btn-active" : ""}`}
                onClick={() =>
                  onCommand({
                    type: "set_display_flags",
                    show_voxel_fill: vs.show_voxel_fill,
                    show_contours: vs.show_contours,
                    show_crosshair: !vs.show_crosshair,
                  })
                }
              >
                Crosshair
              </button>
            </div>
          )}

          <div className="sep" />

          <button
            className="btn"
            disabled={!session || session.undo_depth === 0}
            onClick={() => onCommand({ type: "undo" })}
          >
            Undo ({session?.undo_depth ?? 0})
          </button>
          <button
            className="btn"
            disabled={!session || session.redo_depth === 0}
            onClick={() => onCommand({ type: "redo" })}
          >
            Redo ({session?.redo_depth ?? 0})
          </button>

          <div className="sep" />

          <input
            ref={niftiInput}
            type="file"
            accept=".nii,.nii.gz,.gz"
            style={{ display: "none" }}
            onChange={(e) => readFileBytes(e.target.files?.[0], onLoadNifti)}
          />
          <input
            ref={rtInput}
            type="file"
            accept=".dcm"
            style={{ display: "none" }}
            onChange={(e) => readFileBytes(e.target.files?.[0], onLoadRtstruct)}
          />
          <button className="btn" onClick={() => niftiInput.current?.click()}>
            Import NIfTI
          </button>
          <button className="btn" onClick={() => rtInput.current?.click()}>
            Import RTSTRUCT
          </button>
          <button className="btn" onClick={onExportRtstruct}>
            Export RTSTRUCT
          </button>
          <button className="btn" onClick={onExportNifti}>
            Export .nii.gz
          </button>
          {onRunQa && (
            <button className="btn" onClick={onRunQa}>
              Run QA
            </button>
          )}
        </>
      )}
    </header>
  );
}
