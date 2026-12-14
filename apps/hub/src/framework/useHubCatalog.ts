import { useCallback, useEffect, useRef, useState } from "react";
import {
  buildEditorLaunchUrl,
  type HubCaseEntry,
  type HubCatalogResponse,
  type HubRoomSnapshot,
  type PhantomKind,
  type VaultBranch,
  type VaultCase,
  type VaultCommit,
  type VaultLock,
  type VaultRelease,
  type VaultStatus,
} from "@medcontour/protocol";
import {
  VaultHttpClient,
  bytesToBase64,
  loadEditorBaseUrl,
  loadVaultConfig,
  resolveDefaultHubVaultUrl,
  saveEditorBaseUrl,
  saveVaultConfig,
  triggerFileDownload,
} from "@medcontour/vault-client";

export interface ImportCaseInput {
  caseId: string;
  branch: string;
  modality: string;
  description: string;
  message: string;
  niftiBytes: Uint8Array;
  rtstructBytes?: Uint8Array | null;
}

export interface CreatePhantomCaseInput {
  caseId: string;
  kind: PhantomKind;
  description: string;
  message: string;
}

export interface EditorOpenTarget {
  caseId: string;
  commitId?: string;
  branch?: string;
}

export interface HubCatalogController {
  serverUrl: string;
  token: string;
  editorBaseUrl: string;
  setEditorBaseUrl: (url: string) => void;
  connected: boolean;
  busy: boolean;
  error: string | null;
  status: VaultStatus | null;
  cases: VaultCase[];
  hubCases: HubCaseEntry[];
  activeRooms: HubRoomSnapshot[];
  selectedCaseId: string;
  branches: VaultBranch[];
  commits: VaultCommit[];
  locks: VaultLock[];
  releases: VaultRelease[];
  connect: (url: string, tok: string) => Promise<void>;
  disconnect: () => void;
  refresh: () => Promise<void>;
  selectCase: (caseId: string) => Promise<void>;
  importNewCase: (input: ImportCaseInput) => Promise<VaultCommit | null>;
  createPhantomCase: (input: CreatePhantomCaseInput) => Promise<VaultCommit | null>;
  lockCommit: (commitId: string, reason: string) => Promise<void>;
  createRelease: (releaseId: string, description: string, lockIds: string[]) => Promise<void>;
  downloadLockImage: (lockId: string) => Promise<void>;
  downloadLockLabels: (lockId: string) => Promise<void>;
  openInEditor: (target: EditorOpenTarget) => void;
}

export function useHubCatalog(): HubCatalogController {
  const initial = loadVaultConfig(resolveDefaultHubVaultUrl());
  const [serverUrl, setServerUrl] = useState(initial.serverUrl);
  const [token, setToken] = useState(initial.token);
  const [editorBaseUrl, setEditorBaseUrlState] = useState(() => loadEditorBaseUrl());
  const [connected, setConnected] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<VaultStatus | null>(null);
  const [cases, setCases] = useState<VaultCase[]>([]);
  const [hubCases, setHubCases] = useState<HubCaseEntry[]>([]);
  const [activeRooms, setActiveRooms] = useState<HubRoomSnapshot[]>([]);
  const [selectedCaseId, setSelectedCaseId] = useState("pelvis-demo");
  const [branches, setBranches] = useState<VaultBranch[]>([]);
  const [commits, setCommits] = useState<VaultCommit[]>([]);
  const [locks, setLocks] = useState<VaultLock[]>([]);
  const [releases, setReleases] = useState<VaultRelease[]>([]);

  const selectedCaseIdRef = useRef(selectedCaseId);
  selectedCaseIdRef.current = selectedCaseId;

  const setEditorBaseUrl = useCallback((url: string) => {
    saveEditorBaseUrl(url);
    setEditorBaseUrlState(loadEditorBaseUrl());
  }, []);

  const applyHubCatalog = useCallback((hub: HubCatalogResponse) => {
    setStatus(hub.status);
    setHubCases(hub.cases);
    setCases(hub.cases.map((e) => e.case));
    setLocks(hub.locks);
    setReleases(hub.releases);
    setActiveRooms(hub.active_rooms);
  }, []);

  const loadCaseDetails = useCallback(async (client: VaultHttpClient, caseId: string) => {
    if (!caseId.trim()) {
      setBranches([]);
      setCommits([]);
      return;
    }
    const [caseBranches, caseCommits] = await Promise.all([
      client.listBranches(caseId),
      client.listCommits(caseId),
    ]);
    setBranches(caseBranches);
    setCommits(caseCommits);
  }, []);

  const connectWith = useCallback(
    async (url: string, tok: string, silentIfOffline: boolean) => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(url, tok);
        const hub = await client.getHubCatalog();
        saveVaultConfig({ serverUrl: url, token: tok });
        setServerUrl(url);
        setToken(tok);
        applyHubCatalog(hub);
        setConnected(true);
        const curCase = selectedCaseIdRef.current;
        const nextCase =
          hub.cases.find((c) => c.case.case_id === curCase)?.case.case_id ??
          hub.cases[0]?.case.case_id ??
          curCase;
        setSelectedCaseId(nextCase);
        if (hub.cases.some((c) => c.case.case_id === nextCase)) {
          await loadCaseDetails(client, nextCase);
        } else {
          setBranches([]);
          setCommits([]);
        }
      } catch (err) {
        setConnected(false);
        if (!silentIfOffline) {
          setError(err instanceof Error ? err.message : String(err));
        }
      } finally {
        setBusy(false);
      }
    },
    [applyHubCatalog, loadCaseDetails]
  );

  useEffect(() => {
    let active = true;
    const boot = async () => {
      const cfg = loadVaultConfig(resolveDefaultHubVaultUrl());
      if (!active) return;
      await connectWith(cfg.serverUrl, cfg.token, true);
    };
    void boot();
    return () => {
      active = false;
    };
  }, [connectWith]);

  const connect = useCallback(
    async (url: string, tok: string) => {
      await connectWith(url, tok, false);
    },
    [connectWith]
  );

  const disconnect = useCallback(() => {
    setConnected(false);
    setStatus(null);
    setHubCases([]);
    setActiveRooms([]);
    setError(null);
  }, []);

  const refresh = useCallback(async () => {
    await connectWith(serverUrl, token, false);
  }, [connectWith, serverUrl, token]);

  const selectCase = useCallback(
    async (caseId: string) => {
      setSelectedCaseId(caseId);
      if (!connected) return;
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        if (cases.some((c) => c.case_id === caseId)) {
          await loadCaseDetails(client, caseId);
        } else {
          setBranches([]);
          setCommits([]);
        }
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusy(false);
      }
    },
    [cases, connected, loadCaseDetails, serverUrl, token]
  );

  const importNewCase = useCallback(
    async (input: ImportCaseInput): Promise<VaultCommit | null> => {
      const trimmedCase = input.caseId.trim();
      const trimmedBranch = input.branch.trim() || "main";
      if (!trimmedCase) {
        setError("Case ID is required");
        return null;
      }
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const created = await client.uploadCommit(trimmedCase, {
          branch: trimmedBranch,
          expected_branch_head: null,
          parents: [],
          message: input.message.trim() || "Initial import",
          modality: input.modality.trim() || "CT",
          description: input.description.trim() || trimmedCase,
          reuse_volume_from_commit: null,
          nifti_gz_b64: bytesToBase64(input.niftiBytes),
          rtstruct_b64:
            input.rtstructBytes && input.rtstructBytes.length > 0
              ? bytesToBase64(input.rtstructBytes)
              : null,
          edit_commands: [],
        });
        const hub = await client.getHubCatalog();
        applyHubCatalog(hub);
        setSelectedCaseId(created.case_id);
        await loadCaseDetails(client, created.case_id);
        return created;
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
        return null;
      } finally {
        setBusy(false);
      }
    },
    [applyHubCatalog, loadCaseDetails, serverUrl, token]
  );

  const createPhantomCase = useCallback(
    async (input: CreatePhantomCaseInput): Promise<VaultCommit | null> => {
      const trimmedCase = input.caseId.trim();
      if (!trimmedCase) {
        setError("Case ID is required");
        return null;
      }
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const created = await client.createPhantomCase(trimmedCase, {
          branch: "main",
          kind: input.kind,
          description: input.description.trim() || null,
          message: input.message.trim() || null,
        });
        const hub = await client.getHubCatalog();
        applyHubCatalog(hub);
        setSelectedCaseId(created.case_id);
        await loadCaseDetails(client, created.case_id);
        return created;
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
        return null;
      } finally {
        setBusy(false);
      }
    },
    [applyHubCatalog, loadCaseDetails, serverUrl, token]
  );

  const lockCommit = useCallback(
    async (commitId: string, reason: string) => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        await client.createLock(commitId, reason.trim() || "Hub clinical lock");
        const hub = await client.getHubCatalog();
        applyHubCatalog(hub);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusy(false);
      }
    },
    [applyHubCatalog, serverUrl, token]
  );

  const createRelease = useCallback(
    async (releaseId: string, description: string, lockIds: string[]) => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        await client.createRelease(releaseId.trim(), description.trim(), lockIds);
        const hub = await client.getHubCatalog();
        applyHubCatalog(hub);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusy(false);
      }
    },
    [applyHubCatalog, serverUrl, token]
  );

  const downloadLockImage = useCallback(
    async (lockId: string) => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const bytes = await client.downloadLockImage(lockId);
        triggerFileDownload(bytes, `${lockId}_image.nii.gz`, "application/gzip");
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusy(false);
      }
    },
    [serverUrl, token]
  );

  const downloadLockLabels = useCallback(
    async (lockId: string) => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const bytes = await client.downloadLockLabels(lockId);
        triggerFileDownload(bytes, `${lockId}_labels.nii.gz`, "application/gzip");
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusy(false);
      }
    },
    [serverUrl, token]
  );

  const openInEditor = useCallback(
    (target: EditorOpenTarget) => {
      const url = buildEditorLaunchUrl(editorBaseUrl, {
        serverUrl,
        caseId: target.caseId,
        commitId: target.commitId,
        branch: target.branch,
      });
      window.open(url, "_blank", "noopener");
    },
    [editorBaseUrl, serverUrl]
  );

  return {
    serverUrl,
    token,
    editorBaseUrl,
    setEditorBaseUrl,
    connected,
    busy,
    error,
    status,
    cases,
    hubCases,
    activeRooms,
    selectedCaseId,
    branches,
    commits,
    locks,
    releases,
    connect,
    disconnect,
    refresh,
    selectCase,
    importNewCase,
    createPhantomCase,
    lockCommit,
    createRelease,
    downloadLockImage,
    downloadLockLabels,
    openInEditor,
  };
}
