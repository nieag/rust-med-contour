import { TauriTransport } from "./tauriTransport.ts";
import type { EngineTransport } from "./transport.ts";
import { WasmTransport } from "./wasmTransport.ts";

export type { EngineTransport } from "./transport.ts";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function createEngineTransport(): EngineTransport {
  return isTauriRuntime() ? new TauriTransport() : new WasmTransport();
}
