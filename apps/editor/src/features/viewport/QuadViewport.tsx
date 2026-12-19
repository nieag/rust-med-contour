import { useMemo, useRef, useState } from "react";
import type { EditCommand, PlaneFrame, SlicePlane } from "@medcontour/protocol";
import { useViewportSurface, useWindowKeyDown, type WorkbenchController } from "../../framework";
import styles from "./QuadViewport.module.css";

interface QuadViewportProps {
  workbench: WorkbenchController;
  onCommand: (cmd: EditCommand) => void;
}

interface CursorRing {
  x: number;
  y: number;
  radiusPx: number;
  kind: "brush" | "eraser" | "deform" | "nudge";
}

function sampleCatmullRomScreen(pts: [number, number][], closed: boolean): [number, number][] {
  const n = pts.length;
  if (n <= 1) return pts;
  if (n === 2 && !closed) return pts;

  const dist2 = (a: [number, number], b: [number, number]) =>
    Math.hypot(a[0] - b[0], a[1] - b[1]);
  const evalSpan = (
    p0: [number, number],
    p1: [number, number],
    p2: [number, number],
    p3: [number, number],
    u01: number
  ): [number, number] => {
    const t0 = 0;
    const t1 = t0 + Math.max(1e-4, Math.sqrt(dist2(p0, p1)));
    const t2 = t1 + Math.max(1e-4, Math.sqrt(dist2(p1, p2)));
    const t3 = t2 + Math.max(1e-4, Math.sqrt(dist2(p2, p3)));
    const t = t1 + u01 * (t2 - t1);
    const lerp = (
      a: [number, number],
      b: [number, number],
      ta: number,
      tb: number
    ): [number, number] => {
      const denom = tb - ta;
      if (Math.abs(denom) < 1e-9) return a;
      const wa = (tb - t) / denom;
      const wb = (t - ta) / denom;
      return [a[0] * wa + b[0] * wb, a[1] * wa + b[1] * wb];
    };
    const a1 = lerp(p0, p1, t0, t1);
    const a2 = lerp(p1, p2, t1, t2);
    const a3 = lerp(p2, p3, t2, t3);
    const b1 = lerp(a1, a2, t0, t2);
    const b2 = lerp(a2, a3, t1, t3);
    return lerp(b1, b2, t1, t2);
  };

  const out: [number, number][] = [];
  if (closed && n >= 3) {
    for (let i = 0; i < n; i++) {
      const p0 = pts[(i + n - 1) % n];
      const p1 = pts[i];
      const p2 = pts[(i + 1) % n];
      const p3 = pts[(i + 2) % n];
      const steps = Math.min(18, Math.max(4, Math.ceil(dist2(p1, p2) / 6)));
      for (let s = 0; s < steps; s++) {
        out.push(evalSpan(p0, p1, p2, p3, s / steps));
      }
    }
    return out;
  }

  const pStart: [number, number] = [2 * pts[0][0] - pts[1][0], 2 * pts[0][1] - pts[1][1]];
  const pEnd: [number, number] = [
    2 * pts[n - 1][0] - pts[n - 2][0],
    2 * pts[n - 1][1] - pts[n - 2][1],
  ];
  for (let i = 0; i < n - 1; i++) {
    const p0 = i === 0 ? pStart : pts[i - 1];
    const p1 = pts[i];
    const p2 = pts[i + 1];
    const p3 = i + 2 >= n ? pEnd : pts[i + 2];
    const steps = Math.min(18, Math.max(4, Math.ceil(dist2(p1, p2) / 6)));
    const endS = i + 2 === n ? steps : steps - 1;
    for (let s = 0; s <= endS; s++) {
      out.push(evalSpan(p0, p1, p2, p3, s / steps));
    }
  }
  return out;
}

export function QuadViewport({ workbench, onCommand }: QuadViewportProps) {
  const { session, selectedRoiId, tool, brushRadius, sliceLock } = workbench;
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const draggingRef = useRef<{
    mode: "left_mpr" | "right_wl" | "orbit_3d" | null;
    lastX: number;
    lastY: number;
    lastLps: [number, number, number] | null;
    lastSlice: number | null;
    lastPlane: SlicePlane | null;
    lastObliqueKey: string | null;
  }>({
    mode: null,
    lastX: 0,
    lastY: 0,
    lastLps: null,
    lastSlice: null,
    lastPlane: null,
    lastObliqueKey: null,
  });
  const pendingDragRef = useRef<{
    mode: "left_mpr" | "right_wl" | "orbit_3d";
    nx: number;
    ny: number;
    sx: number;
    sy: number;
    dx: number;
    dy: number;
  } | null>(null);
  const rafIdRef = useRef<number | null>(null);
  const dragBusyRef = useRef(false);

  const [draftPointsLps, setDraftPointsLps] = useState<[number, number, number][]>([]);
  const [draftScreenPts, setDraftScreenPts] = useState<[number, number][]>([]);
  const [draftPlane, setDraftPlane] = useState<SlicePlane | null>(null);
  const [draftSlice, setDraftSlice] = useState<number | null>(null);
  const [draftObliqueFrame, setDraftObliqueFrame] = useState<PlaneFrame | null>(null);
  const [draftPaneId, setDraftPaneId] = useState<string | null>(null);
  const [hoverScreenPt, setHoverScreenPt] = useState<[number, number] | null>(null);
  const [cursorRing, setCursorRing] = useState<CursorRing | null>(null);

  useViewportSurface(workbench, wrapRef, canvasRef);

  const clearDraftSpline = () => {
    setDraftPointsLps([]);
    setDraftScreenPts([]);
    setDraftPlane(null);
    setDraftSlice(null);
    setDraftObliqueFrame(null);
    setDraftPaneId(null);
  };

  const [prevTool, setPrevTool] = useState(tool);
  if (prevTool !== tool) {
    setPrevTool(tool);
    if (tool !== "spline") {
      clearDraftSpline();
      setHoverScreenPt(null);
    }
  }

  useWindowKeyDown("Escape", draftPointsLps.length > 0, clearDraftSpline);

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

  const updateCursorRing = (
    nx: number,
    ny: number,
    sx: number,
    sy: number,
    w: number,
    h: number
  ) => {
    if (
      !session ||
      (nx >= 0.5 && ny >= 0.5) ||
      (tool !== "brush" && tool !== "eraser" && tool !== "deform" && tool !== "nudge")
    ) {
      setCursorRing(null);
      return;
    }
    const qW = w * 0.5;
    const qH = h * 0.5;
    const [dx, dy, dz] = session.volume.dims;
    const [sxMm, syMm, szMm] = session.volume.spacing_mm;
    let physW: number;
    let physH: number;
    if (nx < 0.5 && ny < 0.5) {
      if (session.view_state.oblique_enabled) {
        const span = Math.max(dx * sxMm, dy * syMm, dz * szMm, 10) * 1.15;
        physW = span;
        physH = span;
      } else {
        physW = dx * sxMm;
        physH = dy * syMm;
      }
    } else if (nx >= 0.5 && ny < 0.5) {
      physW = dx * sxMm;
      physH = dz * szMm;
    } else {
      physW = dy * syMm;
      physH = dz * szMm;
    }
    const pxPerMm = Math.min(qW / Math.max(1, physW), qH / Math.max(1, physH));
    setCursorRing({
      x: sx,
      y: sy,
      radiusPx: Math.max(3, brushRadius * pxPerMm),
      kind:
        tool === "eraser"
          ? "eraser"
          : tool === "deform"
            ? "deform"
            : tool === "nudge"
              ? "nudge"
              : "brush",
    });
  };

  const commitDraftSpline = () => {
    if (selectedRoiId && draftPointsLps.length >= 2 && draftPlane && draftSlice !== null) {
      onCommand({
        type: "apply_spline",
        roi_id: selectedRoiId,
        frame: draftObliqueFrame,
        plane: draftPlane,
        slice_index: draftSlice,
        control_points_lps: draftPointsLps,
      });
    }
    clearDraftSpline();
  };

  const applyToolAt = async (nx: number, ny: number, isClick: boolean, sx: number, sy: number) => {
    const pick = await workbench.pickQuad(nx, ny);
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
      if (pick.is_oblique && pick.oblique_frame) {
        const obKey = `${pick.oblique_frame.origin_lps.map((v) => v.toFixed(2)).join(",")}`;
        const sameOblique = !isClick && draggingRef.current.lastObliqueKey === obKey;
        const prevLps = sameOblique ? draggingRef.current.lastLps : null;
        if (
          prevLps &&
          Math.hypot(
            pick.lps[0] - prevLps[0],
            pick.lps[1] - prevLps[1],
            pick.lps[2] - prevLps[2]
          ) < 0.25
        ) {
          return;
        }
        draggingRef.current.lastLps = pick.lps;
        draggingRef.current.lastObliqueKey = obKey;
        draggingRef.current.lastSlice = null;
        draggingRef.current.lastPlane = null;
        onCommand({
          type: "oblique_brush",
          roi_id: selectedRoiId,
          frame: pick.oblique_frame,
          center_lps: pick.lps,
          prev_lps: prevLps,
          radius_mm: brushRadius,
          erase: tool === "eraser",
          slice_lock: sliceLock,
        });
        return;
      }

      const sameSlice =
        !isClick &&
        draggingRef.current.lastObliqueKey === null &&
        draggingRef.current.lastPlane === pick.plane &&
        draggingRef.current.lastSlice === pick.slice_index;
      const prevLps = sameSlice ? draggingRef.current.lastLps : null;
      if (
        prevLps &&
        Math.hypot(
          pick.lps[0] - prevLps[0],
          pick.lps[1] - prevLps[1],
          pick.lps[2] - prevLps[2]
        ) < 0.25
      ) {
        return;
      }
      draggingRef.current.lastLps = pick.lps;
      draggingRef.current.lastSlice = pick.slice_index;
      draggingRef.current.lastPlane = pick.plane;
      draggingRef.current.lastObliqueKey = null;

      onCommand({
        type: "brush_2d",
        roi_id: selectedRoiId,
        plane: pick.plane,
        slice_index: pick.slice_index,
        center_lps: pick.lps,
        prev_lps: prevLps,
        radius_mm: brushRadius,
        erase: tool === "eraser",
        slice_lock: sliceLock,
      });
    } else if (tool === "spline" && isClick) {
      const paneKey = pick.is_oblique
        ? `ob_${pick.oblique_frame?.origin_lps.map((v) => v.toFixed(2)).join(",") ?? ""}`
        : `${pick.plane}_${pick.slice_index}`;
      const pointLps = pick.lps;
      const nextOblique = pick.is_oblique && pick.oblique_frame ? pick.oblique_frame : null;
      if (draftPaneId !== paneKey) {
        setDraftPaneId(paneKey);
        setDraftObliqueFrame(nextOblique);
        setDraftPlane(pick.plane);
        setDraftSlice(pick.slice_index);
        setDraftPointsLps([pointLps]);
        setDraftScreenPts([[sx, sy]]);
      } else {
        setDraftPointsLps((prev) => [...prev, pointLps]);
        setDraftScreenPts((prev) => [...prev, [sx, sy]]);
      }
    } else if (tool === "deform" || tool === "nudge") {
      const targetKey =
        pick.is_oblique && pick.oblique_frame
          ? `ob_${pick.oblique_frame.origin_lps.map((v) => v.toFixed(2)).join(",")}`
          : `${pick.plane}_${pick.slice_index}`;
      const samePlane = !isClick && draggingRef.current.lastObliqueKey === targetKey;
      const prevLps = samePlane ? draggingRef.current.lastLps : null;
      draggingRef.current.lastObliqueKey = targetKey;
      draggingRef.current.lastPlane = pick.plane;
      draggingRef.current.lastSlice = pick.slice_index;
      if (prevLps) {
        const dx = pick.lps[0] - prevLps[0];
        const dy = pick.lps[1] - prevLps[1];
        const dz = pick.lps[2] - prevLps[2];
        if (Math.hypot(dx, dy, dz) >= 0.2) {
          draggingRef.current.lastLps = pick.lps;
          if (tool === "deform") {
            onCommand({
              type: "deform_3d",
              roi_id: selectedRoiId,
              center_lps: [prevLps[0], prevLps[1], prevLps[2]],
              radius_mm: brushRadius,
              delta_lps: [dx, dy, dz],
            });
          } else {
            onCommand({
              type: "nudge_3d",
              roi_id: selectedRoiId,
              center_lps: [pick.lps[0], pick.lps[1], pick.lps[2]],
              prev_lps: [prevLps[0], prevLps[1], prevLps[2]],
              radius_mm: brushRadius,
              erase_override: null,
            });
          }
        }
      } else {
        draggingRef.current.lastLps = pick.lps;
      }
    } else if ((tool === "sculpt_push" || tool === "sculpt_pull") && isClick) {
      onCommand({
        type: "sculpt_3d",
        roi_id: selectedRoiId,
        center_lps: [pick.lps[0], pick.lps[1], pick.lps[2]],
        radius_mm: brushRadius,
        displacement_mm: tool === "sculpt_push" ? 2.5 : -2.5,
      });
      onCommand({ type: "finish_stroke", roi_id: selectedRoiId });
    }
  };

  const flushPendingDrag = async () => {
    const pending = pendingDragRef.current;
    if (!pending) return;
    if (dragBusyRef.current) {
      if (rafIdRef.current === null) {
        rafIdRef.current = window.requestAnimationFrame(() => {
          rafIdRef.current = null;
          void flushPendingDrag();
        });
      }
      return;
    }
    pendingDragRef.current = null;
    if (pending.mode === "right_wl" && session) {
      const wl = session.view_state.window_level;
      onCommand({
        type: "set_window_level",
        center: wl.center - pending.dy * 2.0,
        width: Math.max(10, wl.width + pending.dx * 3.0),
      });
    } else if (pending.mode === "orbit_3d" && session) {
      const vs = session.view_state;
      onCommand({
        type: "set_camera_3d",
        yaw: vs.camera_yaw + pending.dx * 0.01,
        pitch: vs.camera_pitch + pending.dy * 0.01,
        distance: vs.camera_distance,
      });
    } else if (
      pending.mode === "left_mpr" &&
      tool !== "spline" &&
      tool !== "sculpt_push" &&
      tool !== "sculpt_pull"
    ) {
      dragBusyRef.current = true;
      try {
        await applyToolAt(pending.nx, pending.ny, false, pending.sx, pending.sy);
      } finally {
        dragBusyRef.current = false;
      }
    }
    if (pendingDragRef.current !== null && rafIdRef.current === null) {
      rafIdRef.current = window.requestAnimationFrame(() => {
        rafIdRef.current = null;
        void flushPendingDrag();
      });
    }
  };

  const handleMouseDown = (e: React.MouseEvent) => {
    const { nx, ny, sx, sy } = toNorm(e);
    if (rafIdRef.current !== null) {
      window.cancelAnimationFrame(rafIdRef.current);
      rafIdRef.current = null;
    }
    pendingDragRef.current = null;
    if (e.button === 2) {
      if (tool === "spline" && draftPointsLps.length > 0) {
        e.preventDefault();
        commitDraftSpline();
        return;
      }
      draggingRef.current = {
        mode: "right_wl",
        lastX: e.clientX,
        lastY: e.clientY,
        lastLps: null,
        lastSlice: null,
        lastPlane: null,
        lastObliqueKey: null,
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
        lastObliqueKey: null,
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
      lastObliqueKey: null,
    };
    void applyToolAt(nx, ny, true, sx, sy);
  };

  const handleMouseMove = (e: React.MouseEvent) => {
    const { nx, ny, sx, sy, width, height } = toNorm(e);
    updateCursorRing(nx, ny, sx, sy, width, height);
    if (tool === "spline" && !(nx >= 0.5 && ny >= 0.5)) {
      setHoverScreenPt([sx, sy]);
    } else if (hoverScreenPt !== null) {
      setHoverScreenPt(null);
    }

    const d = draggingRef.current;
    if (!d.mode || !session) return;
    const dx = e.clientX - d.lastX;
    const dy = e.clientY - d.lastY;
    d.lastX = e.clientX;
    d.lastY = e.clientY;

    if (
      d.mode === "left_mpr" &&
      (tool === "spline" || tool === "sculpt_push" || tool === "sculpt_pull")
    ) {
      return;
    }

    const prev = pendingDragRef.current;
    pendingDragRef.current = {
      mode: d.mode,
      nx,
      ny,
      sx,
      sy,
      dx: prev && prev.mode === d.mode ? prev.dx + dx : dx,
      dy: prev && prev.mode === d.mode ? prev.dy + dy : dy,
    };
    if (rafIdRef.current === null) {
      rafIdRef.current = window.requestAnimationFrame(() => {
        rafIdRef.current = null;
        void flushPendingDrag();
      });
    }
  };

  const handleMouseUp = () => {
    const wasMprTool = draggingRef.current.mode === "left_mpr";
    if (rafIdRef.current !== null) {
      window.cancelAnimationFrame(rafIdRef.current);
      rafIdRef.current = null;
    }
    const flushPromise =
      pendingDragRef.current?.mode === "left_mpr" ? flushPendingDrag() : Promise.resolve();
    pendingDragRef.current = null;
    draggingRef.current.mode = null;
    draggingRef.current.lastLps = null;
    draggingRef.current.lastSlice = null;
    draggingRef.current.lastPlane = null;
    draggingRef.current.lastObliqueKey = null;
    if (
      wasMprTool &&
      selectedRoiId &&
      (tool === "brush" || tool === "eraser" || tool === "deform" || tool === "nudge")
    ) {
      void flushPromise.then(() => {
        onCommand({ type: "finish_stroke", roi_id: selectedRoiId });
      });
    }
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
      const vs = session.view_state;
      if (vs.oblique_enabled) {
        const minSp = Math.min(...session.volume.spacing_mm);
        onCommand({
          type: "set_oblique_plane",
          enabled: true,
          tilt_x_deg: vs.oblique_tilt_x_deg,
          tilt_y_deg: vs.oblique_tilt_y_deg,
          spin_z_deg: vs.oblique_spin_z_deg,
          offset_mm: Math.min(150, Math.max(-150, vs.oblique_offset_mm + delta * minSp)),
        });
      } else {
        onCommand({
          type: "set_crosshair",
          ijk: [ci, cj, Math.min(nzDim - 1, Math.max(0, ck + delta))],
        });
      }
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
  const vs = session?.view_state;
  const tlLabel = vs?.oblique_enabled
    ? `OBLIQUE TX=${Math.round(vs.oblique_tilt_x_deg)}° TY=${Math.round(vs.oblique_tilt_y_deg)}° OFF=${Math.round(vs.oblique_offset_mm)}mm`
    : `AXIAL K=${ch[2]}`;

  const splinePreviewPts = useMemo(() => {
    if (tool !== "spline" || draftScreenPts.length === 0) return [];
    const pts = hoverScreenPt ? [...draftScreenPts, hoverScreenPt] : draftScreenPts;
    return sampleCatmullRomScreen(pts, false);
  }, [tool, draftScreenPts, hoverScreenPt]);

  return (
    <div ref={wrapRef} className={styles.wrap} onContextMenu={(e) => e.preventDefault()}>
      <canvas
        ref={canvasRef}
        className={styles.canvas}
        onMouseDown={handleMouseDown}
        onMouseMove={handleMouseMove}
        onMouseUp={handleMouseUp}
        onMouseLeave={() => {
          handleMouseUp();
          setCursorRing(null);
          setHoverScreenPt(null);
        }}
        onWheel={handleWheel}
      />

      <div className={`${styles.badge} ${styles.tl}`}>{tlLabel}</div>
      <div className={`${styles.badge} ${styles.tr}`}>CORONAL J={ch[1]}</div>
      <div className={`${styles.badge} ${styles.bl}`}>SAGITTAL I={ch[0]}</div>
      <div className={`${styles.badge} ${styles.br}`}>
        {vs?.show_sdf_debug ? "3D SDF DEBUG + DUAL CONTOURING" : "3D DUAL CONTOURING"}
      </div>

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
              {splinePreviewPts.length >= 2 && (
                <polyline
                  fill="none"
                  stroke="#38bdf8"
                  strokeWidth={2}
                  points={splinePreviewPts.map(([x, y]) => `${x},${y}`).join(" ")}
                />
              )}
              {draftScreenPts.length >= 3 && hoverScreenPt && (
                <line
                  x1={hoverScreenPt[0]}
                  y1={hoverScreenPt[1]}
                  x2={draftScreenPts[0][0]}
                  y2={draftScreenPts[0][1]}
                  stroke="#38bdf8"
                  strokeOpacity={0.45}
                  strokeWidth={1.25}
                  strokeDasharray="4 4"
                />
              )}
              {draftScreenPts.map(([x, y], i) => (
                <circle
                  key={i}
                  cx={x}
                  cy={y}
                  r={i === 0 ? 4 : 3}
                  fill={i === 0 ? "#fbbf24" : "#38bdf8"}
                  stroke="#0f172a"
                  strokeWidth={1}
                />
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
                    : cursorRing.kind === "nudge"
                      ? "rgba(45, 212, 191, 0.12)"
                      : "rgba(251, 191, 36, 0.10)"
              }
              stroke={
                cursorRing.kind === "eraser"
                  ? "#f87171"
                  : cursorRing.kind === "deform"
                    ? "#c084fc"
                    : cursorRing.kind === "nudge"
                      ? "#2dd4bf"
                      : "#fbbf24"
              }
              strokeWidth={1.5}
              strokeDasharray={cursorRing.kind === "eraser" ? "4 3" : undefined}
            />
          )}
        </svg>
      )}

      {tool === "spline" && (
        <div className={styles.contourHint}>
          <span>
            Spline: Left-click points · Right-click to finish (create / add / slice-through) [
            {draftPointsLps.length} pts]
          </span>
          {draftPointsLps.length > 0 && (
            <button
              className="btn"
              onClick={() => {
                setDraftPointsLps((prev) => prev.slice(0, -1));
                setDraftScreenPts((prev) => prev.slice(0, -1));
              }}
            >
              Undo Pt
            </button>
          )}
          {draftPointsLps.length >= 2 && (
            <button className="btn btn-active" onClick={commitDraftSpline}>
              Finish Spline
            </button>
          )}
          {draftPointsLps.length > 0 && (
            <button className="btn" onClick={clearDraftSpline}>
              Cancel
            </button>
          )}
        </div>
      )}
    </div>
  );
}
