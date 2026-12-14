import { useEffect, type RefObject } from "react";
import type { WorkbenchController } from "./useWorkbench";

export function useViewportSurface(
  workbench: WorkbenchController,
  wrapRef: RefObject<HTMLDivElement | null>,
  canvasRef: RefObject<HTMLCanvasElement | null>
): void {
  const { transport, setGpuLabel, syncSelection, setStatusMsg } = workbench;

  useEffect(() => {
    const canvas = canvasRef.current;
    const wrap = wrapRef.current;
    if (!canvas || !wrap) return;
    let disposed = false;
    let ready = false;
    let lastW = 0;
    let lastH = 0;

    const getSize = () => {
      const r = wrap.getBoundingClientRect();
      const dpr = window.devicePixelRatio || 1;
      return {
        w: Math.max(2, Math.floor(r.width * dpr)),
        h: Math.max(2, Math.floor(r.height * dpr)),
      };
    };

    const { w, h } = getSize();
    lastW = w;
    lastH = h;
    canvas.width = w;
    canvas.height = h;

    transport
      .init(canvas, w, h)
      .then((s) => {
        if (!disposed) {
          ready = true;
          setGpuLabel(transport.gpuLabel);
          syncSelection(s);
        }
      })
      .catch((err: unknown) => {
        if (!disposed) {
          setStatusMsg(err instanceof Error ? err.message : String(err));
        }
      });

    const ro = new ResizeObserver(() => {
      if (!ready || disposed) return;
      const sz = getSize();
      if (sz.w === lastW && sz.h === lastH) return;
      lastW = sz.w;
      lastH = sz.h;
      canvas.width = sz.w;
      canvas.height = sz.h;
      transport.resize(sz.w, sz.h);
      void transport.render();
    });
    ro.observe(wrap);

    return () => {
      disposed = true;
      ro.disconnect();
    };
  }, [transport, wrapRef, canvasRef, setGpuLabel, syncSelection, setStatusMsg]);
}
