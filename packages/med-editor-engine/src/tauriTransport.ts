import { invoke } from "@tauri-apps/api/core";
import type { EditCommand, PickResult, SessionSummary } from "@medcontour/protocol";
import type { EngineTransport } from "./transport.ts";

export class TauriTransport implements EngineTransport {
  readonly mode = "tauri" as const;
  gpuLabel = "Native wgpu (Tauri 2.0)";
  private canvas: HTMLCanvasElement | null = null;
  private ctx2d: CanvasRenderingContext2D | null = null;
  private width = 800;
  private height = 800;
  private rendering = false;
  private renderQueued = false;

  async init(canvas: HTMLCanvasElement, width: number, height: number): Promise<SessionSummary> {
    this.canvas = canvas;
    this.ctx2d = canvas.getContext("2d");
    this.width = Math.max(2, width);
    this.height = Math.max(2, height);
    try {
      this.gpuLabel = await invoke<string>("gpu_info");
    } catch {
      this.gpuLabel = "Native wgpu (Tauri 2.0)";
    }
    const state = await this.getState();
    await this.render();
    return state;
  }

  resize(width: number, height: number): void {
    this.width = Math.max(2, width);
    this.height = Math.max(2, height);
  }

  async render(): Promise<void> {
    if (!this.ctx2d || !this.canvas) return;
    if (this.rendering) {
      this.renderQueued = true;
      return;
    }
    this.rendering = true;
    try {
      do {
        this.renderQueued = false;
        const w = this.width;
        const h = this.height;
        const buf = await invoke<ArrayBuffer>("render_quad_rgba", { width: w, height: h });
        const bytes = new Uint8ClampedArray(buf);
        if (bytes.length === w * h * 4) {
          if (this.canvas.width !== w) this.canvas.width = w;
          if (this.canvas.height !== h) this.canvas.height = h;
          const img = new ImageData(bytes, w, h);
          this.ctx2d.putImageData(img, 0, 0);
        }
      } while (this.renderQueued);
    } finally {
      this.rendering = false;
    }
  }

  async dispatch(command: EditCommand): Promise<SessionSummary> {
    const state = await invoke<SessionSummary>("dispatch_command", { command });
    await this.render();
    return state;
  }

  async dispatchBatch(
    commands: readonly EditCommand[],
    onProgress?: (done: number, total: number) => void
  ): Promise<SessionSummary | null> {
    if (commands.length === 0) return null;
    let lastState: SessionSummary | null = null;
    for (let i = 0; i < commands.length; i += 1) {
      lastState = await invoke<SessionSummary>("dispatch_command", { command: commands[i] });
      onProgress?.(i + 1, commands.length);
    }
    await this.render();
    return lastState;
  }

  async getState(): Promise<SessionSummary> {
    return invoke<SessionSummary>("get_state");
  }

  async screenToLps(normX: number, normY: number): Promise<PickResult> {
    return invoke<PickResult>("screen_to_lps", {
      normX,
      normY,
      width: this.width,
      height: this.height,
    });
  }

  async loadNiftiBytes(bytes: Uint8Array): Promise<SessionSummary> {
    const state = await invoke<SessionSummary>("load_nifti_bytes", { bytes: Array.from(bytes) });
    await this.render();
    return state;
  }

  async loadRtstructBytes(bytes: Uint8Array): Promise<SessionSummary> {
    const state = await invoke<SessionSummary>("load_rtstruct_bytes", { bytes: Array.from(bytes) });
    await this.render();
    return state;
  }

  async exportRtstructBytes(): Promise<Uint8Array> {
    const buf = await invoke<ArrayBuffer>("export_rtstruct_bytes");
    return new Uint8Array(buf);
  }

  async exportNiftiBytes(): Promise<Uint8Array> {
    const buf = await invoke<ArrayBuffer>("export_nifti_bytes");
    return new Uint8Array(buf);
  }

  async runVisualQa(): Promise<string> {
    return invoke<string>("run_visual_qa");
  }
}
