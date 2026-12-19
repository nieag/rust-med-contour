import type { EditCommand, RoiSummary, ToolMode, ViewState } from "@medcontour/protocol";
import styles from "./ToolPalette.module.css";

interface ToolPaletteProps {
  tool: ToolMode;
  setTool: (t: ToolMode) => void;
  brushRadius: number;
  setBrushRadius: (r: number) => void;
  sliceLock: boolean;
  setSliceLock: (v: boolean) => void;
  viewState: ViewState | null;
  selectedRoi: RoiSummary | null;
  otherRois: RoiSummary[];
  onCommand: (cmd: EditCommand) => void;
}

const TOOLS: { id: ToolMode; label: string; hint: string }[] = [
  { id: "crosshair", label: "Crosshair", hint: "NAV" },
  { id: "brush", label: "SDF Brush", hint: "SDF 2D/OBL" },
  { id: "eraser", label: "SDF Eraser", hint: "SDF 2D/OBL" },
  { id: "spline", label: "Smooth Spline", hint: "SDF SPLINE" },
  { id: "deform", label: "Deform 3D", hint: "SDF WARP" },
  { id: "nudge", label: "Nudge 3D", hint: "SDF PUSH" },
  { id: "sculpt_push", label: "Sculpt +Push", hint: "SDF 3D" },
  { id: "sculpt_pull", label: "Sculpt -Pull", hint: "SDF 3D" },
];

const SDF_DEBUG_LEGEND: { color: string; label: string }[] = [
  { color: "#38bdf8", label: "L0 Coarse 1.6mm (12.8mm)" },
  { color: "#a68cfa", label: "L1 Medium 0.8mm (6.4mm)" },
  { color: "#fabf24", label: "L2 Fine 0.4mm (3.2mm)" },
  { color: "#ff6b2e", label: "Dirty Recent Edit" },
  { color: "#2673d9", label: "Solid Inside Brick" },
];

export function ToolPalette({
  tool,
  setTool,
  brushRadius,
  setBrushRadius,
  sliceLock,
  setSliceLock,
  viewState,
  selectedRoi,
  otherRois,
  onCommand,
}: ToolPaletteProps) {
  const sendOblique = (
    patch: Partial<{
      enabled: boolean;
      tiltX: number;
      tiltY: number;
      spinZ: number;
      offsetMm: number;
    }>
  ) => {
    const enabled = patch.enabled ?? viewState?.oblique_enabled ?? true;
    const tilt_x_deg = patch.tiltX ?? viewState?.oblique_tilt_x_deg ?? 0;
    const tilt_y_deg = patch.tiltY ?? viewState?.oblique_tilt_y_deg ?? 0;
    const spin_z_deg = patch.spinZ ?? viewState?.oblique_spin_z_deg ?? 0;
    const offset_mm = patch.offsetMm ?? viewState?.oblique_offset_mm ?? 0;
    onCommand({
      type: "set_oblique_plane",
      enabled,
      tilt_x_deg,
      tilt_y_deg,
      spin_z_deg,
      offset_mm,
    });
  };

  const marginPreviewMm = viewState?.margin_preview_mm ?? 0;

  return (
    <aside className={styles.sidebar}>
      <div>
        <h3 className="section-title">Editing Tools</h3>
        <div className="btn-grid">
          {TOOLS.map((t) => (
            <button
              key={t.id}
              className={`btn ${tool === t.id ? "btn-active" : ""}`}
              onClick={() => setTool(t.id)}
              title={`Mode: ${t.hint}`}
              style={{ textAlign: "left", justifyContent: "flex-start" }}
            >
              <div>
                <div>{t.label}</div>
                <div style={{ fontSize: 9, color: "var(--muted)" }}>{t.hint}</div>
              </div>
            </button>
          ))}
        </div>
      </div>

      <div>
        <h3 className="section-title">Brush / Sculpt Radius: {brushRadius} mm</h3>
        <input
          type="range"
          min={4}
          max={30}
          step={1}
          value={brushRadius}
          onChange={(e) => setBrushRadius(Number(e.target.value))}
          style={{ width: "100%" }}
        />
      </div>

      <div>
        <h3 className="section-title">Brush Depth Mode</h3>
        <div className="btn-grid">
          <button
            className={`btn ${!sliceLock ? "btn-active" : ""}`}
            onClick={() => setSliceLock(false)}
          >
            3D Z-Falloff
          </button>
          <button
            className={`btn ${sliceLock ? "btn-active" : ""}`}
            onClick={() => setSliceLock(true)}
          >
            Slice-Lock
          </button>
        </div>
      </div>

      {viewState && (
        <div>
          <h3 className="section-title">
            Live Margin Preview: {marginPreviewMm >= 0 ? "+" : ""}
            {marginPreviewMm.toFixed(1)} mm
          </h3>
          <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
            <input
              type="range"
              min={-4}
              max={4}
              step={0.5}
              value={marginPreviewMm}
              onChange={(e) =>
                onCommand({ type: "set_margin_preview", margin_mm: Number(e.target.value) })
              }
              style={{ flex: 1 }}
            />
            <button
              className="btn"
              disabled={Math.abs(marginPreviewMm) < 0.05}
              onClick={() => onCommand({ type: "set_margin_preview", margin_mm: 0 })}
            >
              Reset
            </button>
          </div>
        </div>
      )}

      {viewState && (
        <div>
          <h3 className="section-title">Slice Plane (Oblique)</h3>
          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
            <div className="btn-row">
              <button
                className={`btn ${!viewState.oblique_enabled ? "btn-active" : ""}`}
                onClick={() => sendOblique({ enabled: false })}
              >
                Axial
              </button>
              <button
                className={`btn ${viewState.oblique_enabled ? "btn-active" : ""}`}
                onClick={() =>
                  sendOblique({
                    enabled: true,
                    tiltX:
                      viewState.oblique_tilt_x_deg === 0 && viewState.oblique_tilt_y_deg === 0
                        ? 30
                        : viewState.oblique_tilt_x_deg,
                  })
                }
              >
                Oblique
              </button>
              <button
                className="btn"
                onClick={() =>
                  sendOblique({ enabled: true, tiltX: 0, tiltY: 0, spinZ: 0, offsetMm: 0 })
                }
              >
                Reset
              </button>
            </div>
            <div className="btn-grid">
              <button
                className="btn"
                onClick={() => sendOblique({ enabled: true, tiltX: 30, tiltY: 0 })}
              >
                Tilt +30°
              </button>
              <button
                className="btn"
                onClick={() => sendOblique({ enabled: true, tiltX: -35, tiltY: 25 })}
              >
                Tilt -35°/+25°
              </button>
              <button
                className="btn"
                onClick={() => sendOblique({ enabled: true, tiltX: 45, tiltY: 0 })}
              >
                Pitch +45°
              </button>
              <button
                className="btn"
                onClick={() => sendOblique({ enabled: true, tiltX: 0, tiltY: 45 })}
              >
                Roll +45°
              </button>
            </div>
            <label style={{ fontSize: 10, color: "var(--muted)" }}>
              Tilt X: {Math.round(viewState.oblique_tilt_x_deg)}°
              <input
                type="range"
                min={-90}
                max={90}
                step={5}
                value={viewState.oblique_tilt_x_deg}
                onChange={(e) => sendOblique({ enabled: true, tiltX: Number(e.target.value) })}
                style={{ width: "100%" }}
              />
            </label>
            <label style={{ fontSize: 10, color: "var(--muted)" }}>
              Tilt Y: {Math.round(viewState.oblique_tilt_y_deg)}°
              <input
                type="range"
                min={-90}
                max={90}
                step={5}
                value={viewState.oblique_tilt_y_deg}
                onChange={(e) => sendOblique({ enabled: true, tiltY: Number(e.target.value) })}
                style={{ width: "100%" }}
              />
            </label>
            <label style={{ fontSize: 10, color: "var(--muted)" }}>
              Spin Z: {Math.round(viewState.oblique_spin_z_deg)}°
              <input
                type="range"
                min={-180}
                max={180}
                step={5}
                value={viewState.oblique_spin_z_deg}
                onChange={(e) => sendOblique({ enabled: true, spinZ: Number(e.target.value) })}
                style={{ width: "100%" }}
              />
            </label>
            <label style={{ fontSize: 10, color: "var(--muted)" }}>
              Normal Offset: {Math.round(viewState.oblique_offset_mm)} mm
              <input
                type="range"
                min={-80}
                max={80}
                step={1}
                value={viewState.oblique_offset_mm}
                onChange={(e) => sendOblique({ enabled: true, offsetMm: Number(e.target.value) })}
                style={{ width: "100%" }}
              />
            </label>
          </div>
        </div>
      )}

      {selectedRoi && (
        <>
          <div>
            <h3 className="section-title">SDF Operations ({selectedRoi.name})</h3>
            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              <div className="btn-grid">
                <button
                  className="btn"
                  onClick={() =>
                    onCommand({ type: "margin_roi", roi_id: selectedRoi.id, margin_mm: 5.0 })
                  }
                >
                  Margin +5mm
                </button>
                <button
                  className="btn"
                  onClick={() =>
                    onCommand({ type: "margin_roi", roi_id: selectedRoi.id, margin_mm: -3.0 })
                  }
                >
                  Margin -3mm
                </button>
              </div>
              <button
                className="btn"
                onClick={() =>
                  onCommand({
                    type: "curvature_smooth_roi",
                    roi_id: selectedRoi.id,
                    iterations: 3,
                  })
                }
              >
                Curvature Smooth (3x)
              </button>
            </div>
          </div>

          {viewState?.show_sdf_debug && (
            <div>
              <h3 className="section-title">Octree SDF Debug</h3>
              <div style={{ display: "flex", flexDirection: "column", gap: 4, fontSize: 10 }}>
                {SDF_DEBUG_LEGEND.map((item) => (
                  <div
                    key={item.label}
                    style={{ display: "flex", alignItems: "center", gap: 6, color: "var(--muted)" }}
                  >
                    <span
                      style={{
                        width: 9,
                        height: 9,
                        borderRadius: 2,
                        background: item.color,
                        flexShrink: 0,
                      }}
                    />
                    <span>{item.label}</span>
                  </div>
                ))}
              </div>
            </div>
          )}

          <div>
            <h3 className="section-title">HU Threshold (CT -&gt; SDF)</h3>
            <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
              <button
                className="btn"
                onClick={() =>
                  onCommand({
                    type: "threshold_roi",
                    roi_id: selectedRoi.id,
                    min_hu: 300,
                    max_hu: 2000,
                    bounds_lps: null,
                  })
                }
              >
                Run Bone Threshold
              </button>
              <div style={{ fontSize: 10, color: "var(--muted)" }}>
                Thresholds HU directly into narrow-band SDF bricks
              </div>
            </div>
          </div>

          {otherRois.length > 0 && (
            <div>
              <h3 className="section-title">Boolean Subtract OAR</h3>
              <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                {otherRois.slice(0, 4).map((o) => (
                  <button
                    key={o.id}
                    className="btn"
                    onClick={() =>
                      onCommand({
                        type: "boolean_roi",
                        target_id: selectedRoi.id,
                        other_id: o.id,
                        op: "subtract",
                      })
                    }
                  >
                    Subtract {o.name}
                  </button>
                ))}
              </div>
            </div>
          )}
        </>
      )}

      <div style={{ marginTop: "auto", fontSize: 11, color: "var(--muted)", lineHeight: 1.4 }}>
        <div>Wheel: Scroll MPR slice / Zoom 3D</div>
        <div>Right-drag MPR: Window / Level</div>
        <div>Drag 3D: Orbit Dual Contouring</div>
      </div>
    </aside>
  );
}
