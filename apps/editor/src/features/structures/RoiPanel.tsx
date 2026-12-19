import { useState } from "react";
import type { EditCommand, RoiKind, RoiSummary, RtRoiType } from "@medcontour/protocol";
import styles from "./RoiPanel.module.css";

interface RoiPanelProps {
  rois: RoiSummary[];
  selectedId: number | null;
  onSelect: (id: number) => void;
  onCommand: (cmd: EditCommand) => void;
}

const PALETTE: [number, number, number, number][] = [
  [245, 76, 76, 255],
  [56, 189, 248, 255],
  [251, 191, 36, 255],
  [192, 132, 252, 255],
  [52, 211, 153, 255],
];

export function RoiPanel({ rois, selectedId, onSelect, onCommand }: RoiPanelProps) {
  const [name, setName] = useState("New_PTV");
  const [rtType, setRtType] = useState<RtRoiType>("ptv");
  const [kind, setKind] = useState<RoiKind>("sdf");

  const handleCreate = (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = name.trim();
    if (!trimmed) return;
    const color = PALETTE[rois.length % PALETTE.length];
    onCommand({
      type: "create_roi",
      name: trimmed,
      color,
      rt_type: rtType,
      kind,
    });
  };

  return (
    <aside className={styles.sidebarRight}>
      <div>
        <h3 className="section-title">Create ROI Structure</h3>
        <form onSubmit={handleCreate} style={{ display: "flex", flexDirection: "column", gap: 6 }}>
          <input
            type="text"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="ROI Name"
          />
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr auto", gap: 5 }}>
            <select value={rtType} onChange={(e) => setRtType(e.target.value as RtRoiType)}>
              <option value="gtv">GTV</option>
              <option value="ctv">CTV</option>
              <option value="ptv">PTV</option>
              <option value="oar">OAR</option>
              <option value="other">Other</option>
            </select>
            <select value={kind} onChange={(e) => setKind(e.target.value as RoiKind)}>
              <option value="sdf">SDF (Canonical)</option>
              <option value="mesh_native">Mesh Native</option>
            </select>
            <button className="btn btn-active" type="submit">
              + Add
            </button>
          </div>
        </form>
      </div>

      <div>
        <h3 className="section-title">Structures ({rois.length})</h3>
        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          {rois.map((roi) => {
            const selected = roi.id === selectedId;
            const rgb = `rgb(${roi.color[0]}, ${roi.color[1]}, ${roi.color[2]})`;
            const bricks = roi.metrics.narrow_band_bricks + roi.metrics.solid_inside_bricks;
            return (
              <div
                key={roi.id}
                className={`${styles.roiCard} ${selected ? styles.roiCardSelected : ""}`}
                onClick={() => onSelect(roi.id)}
              >
                <div className="roi-header">
                  <div className={styles.roiNameWrap}>
                    <input
                      type="checkbox"
                      checked={roi.visible}
                      onClick={(e) => e.stopPropagation()}
                      onChange={(e) =>
                        onCommand({
                          type: "set_roi_visibility",
                          roi_id: roi.id,
                          visible: e.target.checked,
                        })
                      }
                    />
                    <span className={styles.swatch} style={{ background: rgb }} />
                    <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                      {roi.name}
                    </span>
                  </div>
                  <span className={`badge badge-${roi.kind}`}>
                    {roi.kind === "sdf" ? "SDF" : "MESH"}
                  </span>
                </div>

                <div className={styles.roiStats}>
                  <span>Vol: {roi.metrics.volume_cc.toFixed(2)} cc</span>
                  <span>Area: {roi.metrics.surface_area_cm2.toFixed(1)} cm²</span>
                  <span>Bricks: {bricks}</span>
                  <span>Tris: {roi.metrics.triangle_count}</span>
                </div>

                <div className="roi-header">
                  <div className={styles.cachePills} title="Lazy 3D Dual Contouring mesh status">
                    <span
                      className={`cache-pill ${roi.mesh_fresh ? "cache-pill-fresh" : ""}`}
                    >
                      {roi.mesh_fresh ? "3D Mesh: Fresh" : "3D Mesh: Lazy"}
                    </span>
                    <span style={{ color: "var(--muted)", marginLeft: 4 }}>
                      g{roi.generation}
                    </span>
                  </div>
                  <button
                    className="btn"
                    style={{ padding: "2px 6px", fontSize: 10, color: "var(--danger)" }}
                    onClick={(e) => {
                      e.stopPropagation();
                      onCommand({ type: "delete_roi", roi_id: roi.id });
                    }}
                  >
                    Delete
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </aside>
  );
}
