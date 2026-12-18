import initWasm, { WasmWorkbench } from "./wasm-pkg/med_wasm";
import type { EditCommand, PickResult, SessionSummary } from "@medcontour/protocol";
import type { EngineTransport } from "./transport.ts";

export class WasmTransport implements EngineTransport {
  readonly mode = "wasm" as const;
  gpuLabel = "WebGPU / WebGL2 (WASM)";
  private wb: WasmWorkbench | null = null;
  private initCanvas: HTMLCanvasElement | null = null;
  private initPromise: Promise<SessionSummary> | null = null;

  async init(canvas: HTMLCanvasElement, width: number, height: number): Promise<SessionSummary> {
    if (this.wb && this.initCanvas === canvas) {
      this.resize(width, height);
      await this.render();
      return this.getState();
    }
    if (this.initPromise && this.initCanvas === canvas) {
      const state = await this.initPromise;
      this.resize(width, height);
      await this.render();
      return state;
    }

    this.initCanvas = canvas;
    this.initPromise = (async () => {
      await initWasm();
      const workbench = await WasmWorkbench.create(canvas, width, height);
      this.wb = workbench;
      this.gpuLabel = workbench.gpu_info();
      workbench.render();
      return JSON.parse(workbench.get_state_json()) as SessionSummary;
    })();
    return this.initPromise;
  }

  resize(width: number, height: number): void {
    this.wb?.resize(width, height);
  }

  async render(): Promise<void> {
    this.wb?.render();
  }

  async dispatch(command: EditCommand): Promise<SessionSummary> {
    if (!this.wb) throw new Error("WASM workbench not initialized");
    const json = this.wb.dispatch(JSON.stringify(command));
    this.wb.render();
    return JSON.parse(json) as SessionSummary;
  }

  async dispatchBatch(
    commands: readonly EditCommand[],
    onProgress?: (done: number, total: number) => void
  ): Promise<SessionSummary | null> {
    if (commands.length === 0) return null;
    if (!this.wb && this.initPromise) {
      await this.initPromise;
    }
    if (!this.wb) throw new Error("WASM workbench not initialized");
    let lastJson: string | null = null;
    let sliceStart = performance.now();
    for (let i = 0; i < commands.length; i += 1) {
      lastJson = this.wb.dispatch(JSON.stringify(commands[i]));
      if (i + 1 < commands.length && performance.now() - sliceStart >= 12) {
        onProgress?.(i + 1, commands.length);
        await new Promise<void>((resolve) => setTimeout(resolve, 0));
        sliceStart = performance.now();
      }
    }
    this.wb.render();
    return lastJson ? (JSON.parse(lastJson) as SessionSummary) : null;
  }

  async getState(): Promise<SessionSummary> {
    if (!this.wb) throw new Error("WASM workbench not initialized");
    return JSON.parse(this.wb.get_state_json()) as SessionSummary;
  }

  async screenToLps(normX: number, normY: number): Promise<PickResult> {
    if (!this.wb) {
      return {
        hit: false,
        plane: null,
        slice_index: null,
        ijk: null,
        lps: null,
        is_oblique: false,
        oblique_frame: null,
      };
    }
    return JSON.parse(this.wb.screen_to_lps(normX, normY)) as PickResult;
  }

  async loadNiftiBytes(bytes: Uint8Array): Promise<SessionSummary> {
    if (!this.wb) throw new Error("WASM workbench not initialized");
    const json = this.wb.load_nifti_bytes(bytes);
    this.wb.render();
    return JSON.parse(json) as SessionSummary;
  }

  async loadRtstructBytes(bytes: Uint8Array): Promise<SessionSummary> {
    if (!this.wb) throw new Error("WASM workbench not initialized");
    const json = this.wb.load_rtstruct_bytes(bytes);
    this.wb.render();
    return JSON.parse(json) as SessionSummary;
  }

  async exportRtstructBytes(): Promise<Uint8Array> {
    if (!this.wb) throw new Error("WASM workbench not initialized");
    return this.wb.export_rtstruct_bytes();
  }

  async exportNiftiBytes(): Promise<Uint8Array> {
    if (!this.wb) throw new Error("WASM workbench not initialized");
    return this.wb.export_nifti_bytes();
  }
}
