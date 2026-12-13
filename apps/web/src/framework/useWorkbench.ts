import { useCallback, useMemo, useState } from "react";
import { createEngineTransport, type EngineTransport } from "../engine";
import type { EditCommand, SessionSummary, ToolMode } from "../shared";

function triggerDownload(bytes: Uint8Array, filename: string) {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const blob = new Blob([copy], { type: "application/octet-stream" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}

export interface WorkbenchController {
  transport: EngineTransport;
  session: SessionSummary | null;
  selectedRoiId: number | null;
  setSelectedRoiId: (id: number | null) => void;
  tool: ToolMode;
  setTool: (tool: ToolMode) => void;
  brushRadius: number;
  setBrushRadius: (r: number) => void;
  statusMsg: string | null;
  setStatusMsg: (msg: string | null) => void;
  syncSelection: (next: SessionSummary) => void;
  dispatch: (cmd: EditCommand) => Promise<void>;
  loadNifti: (bytes: Uint8Array) => Promise<void>;
  loadRtstruct: (bytes: Uint8Array) => Promise<void>;
  exportRtstruct: () => Promise<void>;
  exportNifti: () => Promise<void>;
  runQa?: () => Promise<void>;
}

export function useWorkbench(): WorkbenchController {
  const transport = useMemo(() => createEngineTransport(), []);
  const [session, setSession] = useState<SessionSummary | null>(null);
  const [selectedRoiId, setSelectedRoiId] = useState<number | null>(1);
  const [tool, setTool] = useState<ToolMode>("crosshair");
  const [brushRadius, setBrushRadius] = useState(12);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);

  const syncSelection = useCallback((next: SessionSummary) => {
    setSession(next);
    setSelectedRoiId((cur) => {
      if (next.last_created_roi_id && next.rois.some((r) => r.id === next.last_created_roi_id)) {
        return next.last_created_roi_id;
      }
      if (cur && next.rois.some((r) => r.id === cur)) return cur;
      return next.rois[0]?.id ?? null;
    });
  }, []);

  const dispatch = useCallback(
    async (cmd: EditCommand) => {
      try {
        const next = await transport.dispatch(cmd);
        syncSelection(next);
        setStatusMsg(null);
      } catch (err) {
        setStatusMsg(err instanceof Error ? err.message : String(err));
      }
    },
    [transport, syncSelection]
  );

  const loadNifti = useCallback(
    async (bytes: Uint8Array) => {
      const next = await transport.loadNiftiBytes(bytes);
      syncSelection(next);
      setStatusMsg("Loaded NIfTI volume");
    },
    [transport, syncSelection]
  );

  const loadRtstruct = useCallback(
    async (bytes: Uint8Array) => {
      const next = await transport.loadRtstructBytes(bytes);
      syncSelection(next);
      setStatusMsg("Imported DICOM RTSTRUCT");
    },
    [transport, syncSelection]
  );

  const exportRtstruct = useCallback(async () => {
    const bytes = await transport.exportRtstructBytes();
    triggerDownload(bytes, "structures.rtstruct.dcm");
    setStatusMsg(`Exported RTSTRUCT (${bytes.length} bytes)`);
  }, [transport]);

  const exportNifti = useCallback(async () => {
    const bytes = await transport.exportNiftiBytes();
    triggerDownload(bytes, "volume.nii.gz");
    setStatusMsg(`Exported NIfTI (${bytes.length} bytes)`);
  }, [transport]);

  const runQaFn = transport.runVisualQa;
  const runQa = useMemo(() => {
    if (!runQaFn) return undefined;
    return async () => {
      const msg = await runQaFn();
      setStatusMsg(msg);
    };
  }, [runQaFn]);

  return {
    transport,
    session,
    selectedRoiId,
    setSelectedRoiId,
    tool,
    setTool,
    brushRadius,
    setBrushRadius,
    statusMsg,
    setStatusMsg,
    syncSelection,
    dispatch,
    loadNifti,
    loadRtstruct,
    exportRtstruct,
    exportNifti,
    runQa,
  };
}
