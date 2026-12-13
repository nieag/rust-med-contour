import { useRef, useState } from "react";
import type { EngineTransport } from "../engine";
import { useViewportSurface } from "../framework";
import type { EditCommand, SessionSummary, SlicePlane, ToolMode } from "../shared";

interface QuadViewportProps {
  transport: EngineTransport;
  session: SessionSummary | null;
  selectedRoiId: number | null;
  tool: ToolMode;
  brushRadius: number;
  onSessionUpdate: (s: SessionSummary) => void;
  onError: (msg: string) => void;
  onCommand: (cmd: EditCommand) => void;
}

interface CursorRing {
  x: number;
  y: number;
  radiusPx: number;
  kind: "brush" | "eraser" | "deform";
}

export function QuadViewport({
  transport,
  session,
  selectedRoiId,
  tool,
  brushRadius,
  onSessionUpdate,
  onError,
  onCommand,
}: QuadViewportProps) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const draggingRef = useRef<{
    mode: "left_mpr" | "right_wl" | "orbit_3d" | null;
    lastX: number;
    lastY: number;
    lastLps: [number, number, number] | null;
    lastSlice: number | null;
    lastPlane: SlicePlane | null;
  }>({ mode: null, lastX: 0, lastY: 0, lastLps: null, lastSlice: null, lastPlane: null });

  const [draftPointsLps, setDraftPointsLps] = useState<[number, number, number][]>([]);
  const [draftScreenPts, setDraftScreenPts] = useState<[number, number][]>([]);
  const [draftSlice, setDraftSlice] = useState<number | null>(null);
  const [cursorRing, setCursorRing] = useState<CursorRing | null>(null);

  useViewportSurface(transport, wrapRef, canvasRef, onSessionUpdate, onError);

  const toNorm = (e: React.MouseEvent | React.WheelEvent) => {
    const rect = canvasRef.current?.getBoundingClientRect();
    if (!rect) return { nx: 0.5, ny: 0.5, sx: 0, sy: 0, width: 1, height: 1 };
    const sx = e.clientX - rect.left;
    const sy = e.clientY - rect.top;
    return {
      nx: Math.min(1, Math.max(0, sx / Math.max(1, rect.width))),
      ny: Math.min(1, Math.max(0, sy / Math.max(1, rect.height))),
      sx,
      sy,
      width: rect.width,
      height: rect.height,
    };
  };

  const updateCursorRing = (nx: number, ny: number, sx: number, sy: number, w: number, h: number) => {
    if (
      !session ||
      (nx >= 0.5 && ny >= 0.5) ||
      (tool !== "brush" && tool !== "eraser" && tool !== "deform")
    ) {
      setCursorRing(null);
      return;
    }
    const qW = w * 0.5;
    const qH = h * 0.5;
    const [dx, dy, dz] = session.volume.dims;
    const [sxMm, syMm, szMm] = session.volume.spacing_mm;
    const [physW, physH] =
      nx < 0.5 && ny < 0.5
        ? [dx * sxMm, dy * syMm]
        : nx >= 0.5 && ny < 0.5
          ? [dx * sxMm, dz * szMm]
          : [dy * syMm, dz * szMm];
    const pxPerMm = Math.min(qW / Math.max(1, physW), qH / Math.max(1, physH));
    setCursorRing({
      x: sx,
      y: sy,
      radiusPx: Math.max(3, brushRadius * pxPerMm),
      kind: tool === "eraser" ? "eraser" : tool === "deform" ? "deform" : "brush",
    });
  };

  const commitDraftContour = () => {
    if (selectedRoiId && draftSlice !== null && draftPointsLps.length >= 3) {
      onCommand({
        type: "add_contour_polygon",
        roi_id: selectedRoiId,
        slice_index: draftSlice,
        points_lps: draftPointsLps,
      });
    }
    setDraftPointsLps([]);
    setDraftScreenPts([]);
    setDraftSlice(null);
  };

  const applyToolAt = async (nx: number, ny: number, isClick: boolean, sx: number, sy: number) => {
    const pick = await transport.screenToLps(nx, ny);
    if (!pick.hit || !pick.ijk || !pick.lps || !pick.plane || pick.slice_index === null) return;

    if (tool === "crosshair") {
      onCommand({
        type: "set_crosshair",
        ijk: [Math.round(pick.ijk[0]), Math.round(pick.ijk[1]), Math.round(pick.ijk[2])],
      });
      return;
    }

    if (!selectedRoiId) return;

    if (tool === "brush" || tool === "eraser") {
      const sameSlice =
        !isClick &&
        draggingRef.current.lastPlane === pick.plane &&
        draggingRef.current.lastSlice === pick.slice_index;
      const prevLps = sameSlice ? draggingRef.current.lastLps : null;
      draggingRef.current.lastLps = pick.lps;
      draggingRef.current.lastSlice = pick.slice_index;
      draggingRef.current.lastPlane = pick.plane;

      onCommand({
        type: "contour_brush_2d",
        roi_id: selectedRoiId,
        plane: pick.plane,
        slice_index: pick.slice_index,
        center_lps: pick.lps,
        prev_lps: prevLps,
        radius_mm: brushRadius,
        erase: tool === "eraser",
      });
    } else if (tool === "contour_draw" && isClick && pick.plane === "axial") {
      const pointLps = pick.lps;
      setDraftSlice(pick.slice_index);
      setDraftPointsLps((prev) => [...prev, pointLps]);
      setDraftScreenPts((prev) => [...prev, [sx, sy]]);
    } else if (tool === "deform") {
      const sameSlice =
        !isClick &&
        draggingRef.current.lastPlane === pick.plane &&
        draggingRef.current.lastSlice === pick.slice_index;
      const prevLps = sameSlice ? draggingRef.current.lastLps : null;
      draggingRef.current.lastPlane = pick.plane;
      draggingRef.current.lastSlice = pick.slice_index;
      if (prevLps) {
        const dx = pick.lps[0] - prevLps[0];
        const dy = pick.lps[1] - prevLps[1];
        const dz = pick.lps[2] - prevLps[2];
        if (Math.hypot(dx, dy, dz) >= 0.2) {
          draggingRef.current.lastLps = pick.lps;
          onCommand({
            type: "deform_mesh",
            roi_id: selectedRoiId,
            center_lps: [prevLps[0], prevLps[1], prevLps[2]],
            radius_mm: brushRadius,
            delta_lps: [dx, dy, dz],
          });
        }
      } else {
        draggingRef.current.lastLps = pick.lps;
      }
    } else if ((tool === "sculpt_push" || tool === "sculpt_pull") && isClick) {
      onCommand({
        type: "sculpt_mesh",
        roi_id: selectedRoiId,
        center_lps: [pick.lps[0], pick.lps[1], pick.lps[2]],
        radius_mm: brushRadius,
        displacement_mm: tool === "sculpt_push" ? 2.5 : -2.5,
      });
    }
  };

  const handleMouseDown = (e: React.MouseEvent) => {
    const { nx, ny, sx, sy } = toNorm(e);
    if (e.button === 2) {
      draggingRef.current = {
        mode: "right_wl",
        lastX: e.clientX,
        lastY: e.clientY,
        lastLps: null,
        lastSlice: null,
        lastPlane: null,
      };
      return;
    }
    if (nx >= 0.5 && ny >= 0.5) {
      draggingRef.current = {
        mode: "orbit_3d",
        lastX: e.clientX,
        lastY: e.clientY,
        lastLps: null,
        lastSlice: null,
        lastPlane: null,
      };
      return;
    }
    draggingRef.current = {
      mode: "left_mpr",
      lastX: e.clientX,
      lastY: e.clientY,
      lastLps: null,
      lastSlice: null,
      lastPlane: null,
    };
    void applyToolAt(nx, ny, true, sx, sy);
  };

  const handleMouseMove = (e: React.MouseEvent) => {
    const { nx, ny, sx, sy, width, height } = toNorm(e);
    updateCursorRing(nx, ny, sx, sy, width, height);

    const d = draggingRef.current;
    if (!d.mode || !session) return;
    const dx = e.clientX - d.lastX;
    const dy = e.clientY - d.lastY;
    d.lastX = e.clientX;
    d.lastY = e.clientY;

    if (d.mode === "right_wl") {
      const wl = session.view_state.window_level;
      onCommand({
        type: "set_window_level",
        center: wl.center - dy * 2.0,
        width: Math.max(10, wl.width + dx * 3.0),
      });
    } else if (d.mode === "orbit_3d") {
      const vs = session.view_state;
      onCommand({
        type: "set_camera_3d",
        yaw: vs.camera_yaw + dx * 0.01,
        pitch: vs.camera_pitch + dy * 0.01,
        distance: vs.camera_distance,
      });
    } else if (
      d.mode === "left_mpr" &&
      tool !== "contour_draw" &&
      tool !== "sculpt_push" &&
      tool !== "sculpt_pull"
    ) {
      void applyToolAt(nx, ny, false, sx, sy);
    }
  };

  const handleMouseUp = () => {
    draggingRef.current.mode = null;
    draggingRef.current.lastLps = null;
    draggingRef.current.lastSlice = null;
    draggingRef.current.lastPlane = null;
  };

  const handleWheel = (e: React.WheelEvent) => {
    if (!session) return;
    const { nx, ny } = toNorm(e);
    const delta = e.deltaY > 0 ? 1 : -1;
    const [ci, cj, ck] = session.view_state.crosshair_ijk;
    const [nxDim, nyDim, nzDim] = session.volume.dims;

    if (nx >= 0.5 && ny >= 0.5) {
      const vs = session.view_state;
      onCommand({
        type: "set_camera_3d",
        yaw: vs.camera_yaw,
        pitch: vs.camera_pitch,
        distance: vs.camera_distance + delta * 18,
      });
    } else if (nx < 0.5 && ny < 0.5) {
      onCommand({
        type: "set_crosshair",
        ijk: [ci, cj, Math.min(nzDim - 1, Math.max(0, ck + delta))],
      });
    } else if (nx >= 0.5 && ny < 0.5) {
      onCommand({
        type: "set_crosshair",
        ijk: [ci, Math.min(nyDim - 1, Math.max(0, cj + delta)), ck],
      });
    } else {
      onCommand({
        type: "set_crosshair",
        ijk: [Math.min(nxDim - 1, Math.max(0, ci + delta)), cj, ck],
      });
    }
  };

  const ch = session?.view_state.crosshair_ijk ?? [0, 0, 0];

  return (
    <div ref={wrapRef} className="viewport-wrap" onContextMenu={(e) => e.preventDefault()}>
      <canvas
        ref={canvasRef}
        className="viewport-canvas"
        onMouseDown={handleMouseDown}
        onMouseMove={handleMouseMove}
        onMouseUp={handleMouseUp}
        onMouseLeave={() => {
          handleMouseUp();
          setCursorRing(null);
        }}
        onDoubleClick={() => {
          if (tool === "contour_draw") commitDraftContour();
        }}
        onWheel={handleWheel}
      />

      <div className="vp-badge vp-tl">AXIAL K={ch[2]}</div>
      <div className="vp-badge vp-tr">CORONAL J={ch[1]}</div>
      <div className="vp-badge vp-bl">SAGITTAL I={ch[0]}</div>
      <div className="vp-badge vp-br">3D SURFACE NETS</div>

      {(draftScreenPts.length > 0 || cursorRing) && (
        <svg
          style={{
            position: "absolute",
            inset: 0,
            width: "100%",
            height: "100%",
            pointerEvents: "none",
          }}
        >
          {draftScreenPts.length > 0 && (
            <>
              <polyline
                fill="none"
                stroke="#fbbf24"
                strokeWidth={2}
                points={draftScreenPts.map(([x, y]) => `${x},${y}`).join(" ")}
              />
              {draftScreenPts.map(([x, y], i) => (
                <circle key={i} cx={x} cy={y} r={3} fill="#fbbf24" />
              ))}
            </>
          )}
          {cursorRing && (
            <circle
              cx={cursorRing.x}
              cy={cursorRing.y}
              r={cursorRing.radiusPx}
              fill={
                cursorRing.kind === "eraser"
                  ? "rgba(248, 113, 113, 0.10)"
                  : cursorRing.kind === "deform"
                    ? "rgba(192, 132, 252, 0.12)"
                    : "rgba(251, 191, 36, 0.10)"
              }
              stroke={
                cursorRing.kind === "eraser"
                  ? "#f87171"
                  : cursorRing.kind === "deform"
                    ? "#c084fc"
                    : "#fbbf24"
              }
              strokeWidth={1.5}
              strokeDasharray={cursorRing.kind === "eraser" ? "4 3" : undefined}
            />
          )}
        </svg>
      )}

      {tool === "contour_draw" && (
        <div className="contour-hint">
          <span>
            Click Axial slice to place contour points ({draftPointsLps.length} pts)
          </span>
          {draftPointsLps.length >= 3 && (
            <button className="btn btn-active" onClick={commitDraftContour}>
              Commit Polygon
            </button>
          )}
          {draftPointsLps.length > 0 && (
            <button
              className="btn"
              onClick={() => {
                setDraftPointsLps([]);
                setDraftScreenPts([]);
              }}
            >
              Clear
            </button>
          )}
        </div>
      )}
    </div>
  );
}
