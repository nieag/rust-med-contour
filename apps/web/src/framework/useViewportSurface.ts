import { useEffect, type RefObject } from "react";
import type { EngineTransport } from "../engine";
import type { SessionSummary } from "../shared";

export function useViewportSurface(
  transport: EngineTransport,
  wrapRef: RefObject<HTMLDivElement | null>,
  canvasRef: RefObject<HTMLCanvasElement | null>,
  onSessionUpdate: (s: SessionSummary) => void,
  onError: (msg: string) => void
): void {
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
          onSessionUpdate(s);
        }
      })
      .catch((err: unknown) => {
        if (!disposed) {
          onError(err instanceof Error ? err.message : String(err));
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
  }, [transport, wrapRef, canvasRef, onSessionUpdate, onError]);
}
