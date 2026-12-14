import type { SessionSummary } from "@medcontour/protocol";
import styles from "./Chrome.module.css";

interface StatusBarProps {
  transportMode: "wasm" | "tauri";
  transportGpuLabel: string;
  session: SessionSummary | null;
  statusMsg: string | null;
}

export function StatusBar({
  transportMode,
  transportGpuLabel,
  session,
  statusMsg,
}: StatusBarProps) {
  const vol = session?.volume;
  const ch = session?.view_state.crosshair_ijk;

  return (
    <footer className={styles.statusbar}>
      <span>
        Backend: <strong>{transportMode.toUpperCase()}</strong> ({transportGpuLabel})
      </span>
      <span>
        {vol
          ? `${vol.series_description} | ${vol.dims.join("×")} @ ${vol.spacing_mm.map((s) => s.toFixed(1)).join("×")} mm`
          : "Initializing engine..."}
      </span>
      <span>
        {statusMsg ? statusMsg : ch ? `Crosshair IJK: [${ch.join(", ")}]` : ""}
      </span>
    </footer>
  );
}
