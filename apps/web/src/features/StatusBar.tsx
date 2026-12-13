import type { EngineTransport } from "../engine";
import type { SessionSummary } from "../shared";

interface StatusBarProps {
  transport: EngineTransport;
  session: SessionSummary | null;
  statusMsg: string | null;
}

export function StatusBar({ transport, session, statusMsg }: StatusBarProps) {
  const vol = session?.volume;
  const ch = session?.view_state.crosshair_ijk;

  return (
    <footer className="statusbar">
      <span>
        Backend: <strong>{transport.mode.toUpperCase()}</strong> ({transport.gpuLabel})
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
