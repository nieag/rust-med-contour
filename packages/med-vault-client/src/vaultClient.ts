import type {
  CreatePhantomCaseRequest,
  HubCatalogResponse,
  VaultBranch,
  VaultCase,
  VaultCommit,
  VaultLock,
  VaultRelease,
  VaultStatus,
  VaultUploadCommitRequest,
} from "@medcontour/protocol";

export function bytesToBase64(bytes: Uint8Array): string {
  const chunkSize = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, Math.min(i + chunkSize, bytes.length));
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}

export class VaultHttpClient {
  private readonly baseUrl: string;
  private readonly token: string;

  constructor(baseUrl: string, token: string) {
    this.baseUrl = baseUrl.trim().replace(/\/+$/, "");
    this.token = token.trim();
  }

  private headers(extra?: Record<string, string>): Record<string, string> {
    const out: Record<string, string> = {};
    if (this.token) {
      out.Authorization = `Bearer ${this.token}`;
    }
    if (extra) {
      for (const [k, v] of Object.entries(extra)) {
        out[k] = v;
      }
    }
    return out;
  }

  private async requestJson<T>(path: string, init?: RequestInit): Promise<T> {
    const resp = await fetch(`${this.baseUrl}${path}`, {
      ...init,
      headers: this.headers(init?.headers as Record<string, string> | undefined),
    });
    if (!resp.ok) {
      let detail = `HTTP ${resp.status}`;
      try {
        const body = (await resp.json()) as { error?: string };
        if (body.error) detail = body.error;
      } catch {
        detail = `${resp.status} ${resp.statusText}`;
      }
      throw new Error(detail);
    }
    return (await resp.json()) as T;
  }

  private async requestBytes(path: string): Promise<Uint8Array> {
    const resp = await fetch(`${this.baseUrl}${path}`, {
      headers: this.headers(),
    });
    if (!resp.ok) {
      throw new Error(`HTTP ${resp.status} fetching ${path}`);
    }
    return new Uint8Array(await resp.arrayBuffer());
  }

  getStatus(): Promise<VaultStatus> {
    return this.requestJson<VaultStatus>("/v1/status");
  }

  getHubCatalog(): Promise<HubCatalogResponse> {
    return this.requestJson<HubCatalogResponse>("/v1/hub");
  }

  listCases(): Promise<VaultCase[]> {
    return this.requestJson<VaultCase[]>("/v1/cases");
  }

  listBranches(caseId: string): Promise<VaultBranch[]> {
    return this.requestJson<VaultBranch[]>(`/v1/cases/${encodeURIComponent(caseId)}/branches`);
  }

  listCommits(caseId: string): Promise<VaultCommit[]> {
    return this.requestJson<VaultCommit[]>(`/v1/cases/${encodeURIComponent(caseId)}/commits`);
  }

  listLocks(): Promise<VaultLock[]> {
    return this.requestJson<VaultLock[]>("/v1/locks");
  }

  listReleases(): Promise<VaultRelease[]> {
    return this.requestJson<VaultRelease[]>("/v1/releases");
  }

  downloadCommitNifti(commitId: string): Promise<Uint8Array> {
    return this.requestBytes(`/v1/commits/${encodeURIComponent(commitId)}/nifti`);
  }

  downloadCommitRtstruct(commitId: string): Promise<Uint8Array> {
    return this.requestBytes(`/v1/commits/${encodeURIComponent(commitId)}/rtstruct`);
  }

  uploadCommit(caseId: string, payload: VaultUploadCommitRequest): Promise<VaultCommit> {
    return this.requestJson<VaultCommit>(
      `/v1/cases/${encodeURIComponent(caseId)}/commits/upload`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
      }
    );
  }

  createPhantomCase(caseId: string, payload: CreatePhantomCaseRequest): Promise<VaultCommit> {
    return this.requestJson<VaultCommit>(
      `/v1/cases/${encodeURIComponent(caseId)}/phantom`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
      }
    );
  }

  createLock(commitId: string, reason: string, lockId?: string): Promise<VaultLock> {
    return this.requestJson<VaultLock>("/v1/locks", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        commit_id: commitId,
        reason,
        lock_id: lockId && lockId.trim() ? lockId.trim() : null,
      }),
    });
  }

  createRelease(releaseId: string, description: string, lockIds: string[]): Promise<VaultRelease> {
    return this.requestJson<VaultRelease>("/v1/releases", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        release_id: releaseId,
        description,
        lock_ids: lockIds,
      }),
    });
  }

  downloadLockImage(lockId: string): Promise<Uint8Array> {
    return this.requestBytes(`/v1/locks/${encodeURIComponent(lockId)}/image.nii.gz`);
  }

  downloadLockLabels(lockId: string): Promise<Uint8Array> {
    return this.requestBytes(`/v1/locks/${encodeURIComponent(lockId)}/labels.nii.gz`);
  }
}
