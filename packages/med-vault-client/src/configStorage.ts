import type { VaultConnectionConfig } from "@medcontour/protocol";

const CONFIG_STORAGE_KEY = "med_vault_config";
const EDITOR_URL_STORAGE_KEY = "med_editor_base_url";

export const DEFAULT_VAULT_URL = "http://127.0.0.1:8788";
export const DEFAULT_VAULT_TOKEN = "demo-admin-token";
export const DEFAULT_EDITOR_URL = "http://127.0.0.1:5173";

export function resolveDefaultHubVaultUrl(): string {
  if (typeof window === "undefined") return DEFAULT_VAULT_URL;
  const loc = window.location;
  if (loc.protocol !== "http:" && loc.protocol !== "https:") return DEFAULT_VAULT_URL;
  if (loc.port === "5174") return DEFAULT_VAULT_URL;
  return loc.origin;
}

export function loadVaultConfig(fallbackUrl = DEFAULT_VAULT_URL): VaultConnectionConfig {
  try {
    const raw = localStorage.getItem(CONFIG_STORAGE_KEY);
    if (!raw) return { serverUrl: fallbackUrl, token: DEFAULT_VAULT_TOKEN };
    const parsed = JSON.parse(raw) as Partial<VaultConnectionConfig>;
    return {
      serverUrl: parsed.serverUrl || fallbackUrl,
      token: parsed.token ?? DEFAULT_VAULT_TOKEN,
    };
  } catch {
    return { serverUrl: fallbackUrl, token: DEFAULT_VAULT_TOKEN };
  }
}

export function saveVaultConfig(cfg: VaultConnectionConfig): void {
  try {
    localStorage.setItem(CONFIG_STORAGE_KEY, JSON.stringify(cfg));
  } catch {
    return;
  }
}

export function loadEditorBaseUrl(fallbackUrl = DEFAULT_EDITOR_URL): string {
  try {
    const raw = localStorage.getItem(EDITOR_URL_STORAGE_KEY);
    return raw?.trim() || fallbackUrl;
  } catch {
    return fallbackUrl;
  }
}

export function saveEditorBaseUrl(url: string): void {
  try {
    localStorage.setItem(EDITOR_URL_STORAGE_KEY, url.trim() || DEFAULT_EDITOR_URL);
  } catch {
    return;
  }
}
