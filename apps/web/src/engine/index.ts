import { TauriTransport } from "./tauriTransport";
import type { EngineTransport } from "./transport";
import { WasmTransport } from "./wasmTransport";

export type { EngineTransport } from "./transport";
export { CollabSocketClient, httpUrlToWsUrl, type CollabSocketHandlers } from "./collabSocket";
export { VaultHttpClient, bytesToBase64 } from "./vaultClient";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function createEngineTransport(): EngineTransport {
  return isTauriRuntime() ? new TauriTransport() : new WasmTransport();
}
