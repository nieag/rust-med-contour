import type { EditCommand, RoiSummary, ToolMode } from "../shared";

interface ToolPaletteProps {
  tool: ToolMode;
  setTool: (t: ToolMode) => void;
  brushRadius: number;
  setBrushRadius: (r: number) => void;
  selectedRoi: RoiSummary | null;
  otherRois: RoiSummary[];
  onCommand: (cmd: EditCommand) => void;
}

const TOOLS: { id: ToolMode; label: string; backendHint: string }[] = [
  { id: "crosshair", label: "Crosshair", backendHint: "NAV" },
  { id: "brush", label: "Contour Brush", backendHint: "CONTOUR" },
  { id: "eraser", label: "Contour Eraser", backendHint: "CONTOUR" },
  { id: "contour_draw", label: "Draw Polygon", backendHint: "CONTOUR" },
  { id: "deform", label: "Deform 3D", backendHint: "MESH" },
  { id: "sculpt_push", label: "Sculpt +Push", backendHint: "MESH" },
  { id: "sculpt_pull", label: "Sculpt -Pull", backendHint: "MESH" },
];

export function ToolPalette({
  tool,
  setTool,
  brushRadius,
  setBrushRadius,
  selectedRoi,
  otherRois,
  onCommand,
}: ToolPaletteProps) {
  return (
    <aside className="sidebar">
      <div>
        <h3 className="section-title">Editing Tools</h3>
        <div className="btn-grid">
          {TOOLS.map((t) => (
            <button
              key={t.id}
              className={`btn ${tool === t.id ? "btn-active" : ""}`}
              onClick={() => setTool(t.id)}
              title={`Backend: ${t.backendHint}`}
              style={{ textAlign: "left" }}
            >
              <div>{t.label}</div>
              <div style={{ fontSize: 9, color: "var(--muted)" }}>{t.backendHint}</div>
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

      {selectedRoi && (
        <>
          <div>
            <h3 className="section-title">
              Editing Backend ({selectedRoi.name})
            </h3>
            <div className="btn-row">
              {(["contour", "mesh"] as const).map((b) => (
                <button
                  key={b}
                  className={`btn ${selectedRoi.authoritative === b ? "btn-active" : ""}`}
                  onClick={() =>
                    onCommand({
                      type: "convert_roi_backend",
                      roi_id: selectedRoi.id,
                      target: b,
                    })
                  }
                >
                  {b.toUpperCase()}
                </button>
              ))}
            </div>
          </div>

          <div>
            <h3 className="section-title">Contour &amp; Mesh Ops</h3>
            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              <button
                className="btn"
                onClick={() =>
                  onCommand({ type: "interpolate_contours", roi_id: selectedRoi.id })
                }
              >
                Interpolate Contour Slices
              </button>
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
                    type: "smooth_mesh",
                    roi_id: selectedRoi.id,
                    iterations: 3,
                    lambda: 0.5,
                  })
                }
              >
                Taubin Smooth Mesh (3x)
              </button>
            </div>
          </div>

          <div>
            <h3 className="section-title">Model Prediction (Voxel)</h3>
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
                Run Bone Seg Model (Voxel)
              </button>
              <div style={{ fontSize: 10, color: "var(--muted)" }}>
                Voxel predictions render as contours + 3D mesh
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
                        target_roi: selectedRoi.id,
                        other_roi: o.id,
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
        <div>Drag 3D: Orbit Surface Nets</div>
      </div>
    </aside>
  );
}
