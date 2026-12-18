import type { EditCommand, PickResult, SessionSummary } from "@medcontour/protocol";

export interface EngineTransport {
  readonly mode: "wasm" | "tauri";
  readonly gpuLabel: string;
  init(canvas: HTMLCanvasElement, width: number, height: number): Promise<SessionSummary>;
  resize(width: number, height: number): void;
  render(): Promise<void>;
  dispatch(command: EditCommand): Promise<SessionSummary>;
  dispatchBatch(
    commands: readonly EditCommand[],
    onProgress?: (done: number, total: number) => void
  ): Promise<SessionSummary | null>;
  getState(): Promise<SessionSummary>;
  screenToLps(normX: number, normY: number): Promise<PickResult>;
  loadNiftiBytes(bytes: Uint8Array): Promise<SessionSummary>;
  loadRtstructBytes(bytes: Uint8Array): Promise<SessionSummary>;
  exportRtstructBytes(): Promise<Uint8Array>;
  exportNiftiBytes(): Promise<Uint8Array>;
  runVisualQa?(): Promise<string>;
}
