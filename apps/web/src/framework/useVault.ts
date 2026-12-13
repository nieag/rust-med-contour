import { useCallback, useEffect, useRef, useState } from "react";
import { VaultHttpClient, bytesToBase64 } from "../engine";
import type {
  HubCaseEntry,
  HubCatalogResponse,
  HubRoomSnapshot,
  PhantomKind,
  SessionSummary,
  VaultBranch,
  VaultCase,
  VaultCommit,
  VaultConnectionConfig,
  VaultLock,
  VaultRelease,
  VaultStatus,
} from "../shared";
import type { WorkbenchController } from "./useWorkbench";

const CONFIG_STORAGE_KEY = "med_vault_config";
const DEFAULT_URL = "http://127.0.0.1:8788";
const DEFAULT_TOKEN = "demo-admin-token";

function loadStoredConfig(): VaultConnectionConfig {
  try {
    const raw = localStorage.getItem(CONFIG_STORAGE_KEY);
    if (!raw) return { serverUrl: DEFAULT_URL, token: DEFAULT_TOKEN };
    const parsed = JSON.parse(raw) as Partial<VaultConnectionConfig>;
    return {
      serverUrl: parsed.serverUrl || DEFAULT_URL,
      token: parsed.token ?? DEFAULT_TOKEN,
    };
  } catch {
    return { serverUrl: DEFAULT_URL, token: DEFAULT_TOKEN };
  }
}

function saveStoredConfig(cfg: VaultConnectionConfig): void {
  try {
    localStorage.setItem(CONFIG_STORAGE_KEY, JSON.stringify(cfg));
  } catch {
    return;
  }
}

function triggerFileDownload(bytes: Uint8Array, filename: string): void {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const blob = new Blob([copy], { type: "application/gzip" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}

function sessionSignature(session: SessionSummary | null): string | null {
  if (!session) return null;
  const rois = session.rois
    .map((r) => `${r.id}:${r.name}:${r.visible}:${r.cache_status.generation}`)
    .join(",");
  return `${session.volume.series_description}|${session.undo_depth}|${rois}`;
}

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

export interface VaultController {
  serverUrl: string;
  token: string;
  connected: boolean;
  busy: boolean;
  error: string | null;
  status: VaultStatus | null;
  cases: VaultCase[];
  hubCases: HubCaseEntry[];
  activeRooms: HubRoomSnapshot[];
  selectedCaseId: string;
  selectedBranch: string;
  setSelectedBranch: (branch: string) => void;
  branches: VaultBranch[];
  commits: VaultCommit[];
  locks: VaultLock[];
  releases: VaultRelease[];
  activeCommitId: string | null;
  loadedCaseId: string | null;
  dirty: boolean;
  connect: (url: string, tok: string) => Promise<void>;
  disconnect: () => void;
  refresh: () => Promise<void>;
  selectCase: (caseId: string) => Promise<void>;
  openCommit: (commit: VaultCommit) => Promise<boolean>;
  openCaseLatest: (entry: HubCaseEntry) => Promise<boolean>;
  openLockInViewer: (lock: VaultLock) => Promise<boolean>;
  importNewCase: (input: ImportCaseInput) => Promise<VaultCommit | null>;
  createPhantomCase: (input: CreatePhantomCaseInput) => Promise<VaultCommit | null>;
  saveVersion: (caseId: string, branch: string, message: string) => Promise<void>;
  lockCommit: (commitId: string, reason: string) => Promise<void>;
  createRelease: (releaseId: string, description: string, lockIds: string[]) => Promise<void>;
  downloadLockImage: (lockId: string) => Promise<void>;
  downloadLockLabels: (lockId: string) => Promise<void>;
}

export function useVault(workbench: WorkbenchController): VaultController {
  const initial = loadStoredConfig();
  const [serverUrl, setServerUrl] = useState(initial.serverUrl);
  const [token, setToken] = useState(initial.token);
  const [connected, setConnected] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<VaultStatus | null>(null);
  const [cases, setCases] = useState<VaultCase[]>([]);
  const [hubCases, setHubCases] = useState<HubCaseEntry[]>([]);
  const [activeRooms, setActiveRooms] = useState<HubRoomSnapshot[]>([]);
  const [selectedCaseId, setSelectedCaseId] = useState("pelvis-demo");
  const [selectedBranch, setSelectedBranch] = useState("main");
  const [branches, setBranches] = useState<VaultBranch[]>([]);
  const [commits, setCommits] = useState<VaultCommit[]>([]);
  const [locks, setLocks] = useState<VaultLock[]>([]);
  const [releases, setReleases] = useState<VaultRelease[]>([]);
  const [activeCommitId, setActiveCommitId] = useState<string | null>(null);
  const [loadedCaseId, setLoadedCaseId] = useState<string | null>(null);
  const [savedSig, setSavedSig] = useState<string | null>(null);

  const selectedCaseIdRef = useRef(selectedCaseId);
  selectedCaseIdRef.current = selectedCaseId;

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
        saveStoredConfig({ serverUrl: url, token: tok });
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
      const cfg = loadStoredConfig();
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

  const openCommit = useCallback(
    async (commit: VaultCommit): Promise<boolean> => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const [niftiBytes, rtBytes] = await Promise.all([
          client.downloadCommitNifti(commit.commit_id),
          client.downloadCommitRtstruct(commit.commit_id),
        ]);
        await workbench.loadNifti(niftiBytes);
        const finalSummary =
          rtBytes.length > 0 && commit.rois.length > 0
            ? await workbench.transport.loadRtstructBytes(rtBytes)
            : await workbench.transport.getState();
        workbench.syncSelection(finalSummary);
        setActiveCommitId(commit.commit_id);
        setLoadedCaseId(commit.case_id);
        setSelectedCaseId(commit.case_id);
        setSavedSig(sessionSignature(finalSummary));
        workbench.setStatusMsg(
          `Loaded ${commit.case_id} @ ${commit.commit_id.slice(0, 10)} (${commit.rois.length} ROIs)`
        );
        return true;
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        setError(msg);
        workbench.setStatusMsg(msg);
        return false;
      } finally {
        setBusy(false);
      }
    },
    [serverUrl, token, workbench]
  );

  const openCaseLatest = useCallback(
    async (entry: HubCaseEntry): Promise<boolean> => {
      if (!entry.latest_commit) {
        setError(`Case ${entry.case.case_id} has no commits yet`);
        return false;
      }
      setSelectedCaseId(entry.case.case_id);
      if (connected) {
        const client = new VaultHttpClient(serverUrl, token);
        await loadCaseDetails(client, entry.case.case_id);
      }
      return openCommit(entry.latest_commit);
    },
    [connected, loadCaseDetails, openCommit, serverUrl, token]
  );

  const openLockInViewer = useCallback(
    async (lock: VaultLock): Promise<boolean> => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const [caseBranches, caseCommits] = await Promise.all([
          client.listBranches(lock.case_id),
          client.listCommits(lock.case_id),
        ]);
        setSelectedCaseId(lock.case_id);
        setBranches(caseBranches);
        setCommits(caseCommits);
        const target = caseCommits.find((c) => c.commit_id === lock.commit_id);
        if (!target) {
          setError(`Commit ${lock.commit_id} for lock ${lock.lock_id} not found`);
          return false;
        }
        return await openCommit(target);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
        return false;
      } finally {
        setBusy(false);
      }
    },
    [openCommit, serverUrl, token]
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
        const nextSession = await workbench.transport.dispatch({
          type: "load_phantom",
          kind: input.kind,
        });
        workbench.syncSelection(nextSession);
        const [niftiBytes, rtBytes] = await Promise.all([
          workbench.transport.exportNiftiBytes(),
          workbench.transport.exportRtstructBytes(),
        ]);
        const client = new VaultHttpClient(serverUrl, token);
        const created = await client.uploadCommit(trimmedCase, {
          branch: "main",
          expected_branch_head: null,
          parents: [],
          message: input.message.trim() || `Generated ${input.kind} phantom`,
          modality: nextSession.volume.modality,
          description: input.description.trim() || nextSession.volume.series_description,
          reuse_volume_from_commit: null,
          nifti_gz_b64: bytesToBase64(niftiBytes),
          rtstruct_b64: rtBytes.length > 0 ? bytesToBase64(rtBytes) : null,
          edit_commands: [],
        });
        const hub = await client.getHubCatalog();
        applyHubCatalog(hub);
        setSelectedCaseId(created.case_id);
        setActiveCommitId(created.commit_id);
        setLoadedCaseId(created.case_id);
        setSavedSig(sessionSignature(nextSession));
        await loadCaseDetails(client, created.case_id);
        workbench.setStatusMsg(`Created ${created.case_id}@${created.commit_id.slice(0, 10)}`);
        return created;
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
        return null;
      } finally {
        setBusy(false);
      }
    },
    [applyHubCatalog, loadCaseDetails, serverUrl, token, workbench]
  );

  const saveVersion = useCallback(
    async (caseId: string, branch: string, message: string) => {
      const trimmedCase = caseId.trim();
      const trimmedBranch = branch.trim() || "main";
      const trimmedMsg = message.trim() || "Editor checkpoint";
      if (!trimmedCase) {
        setError("Case ID is required");
        return;
      }
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const branchRef = branches.find(
          (b) => b.case_id === trimmedCase && b.name === trimmedBranch
        );
        const expectedHead = branchRef?.head_commit_id ?? null;
        const reuseCommitId =
          loadedCaseId === trimmedCase && activeCommitId ? activeCommitId : null;
        const parents = reuseCommitId
          ? [reuseCommitId]
          : expectedHead
            ? [expectedHead]
            : [];

        const rtBytes = await workbench.transport.exportRtstructBytes();
        const niftiBytes = reuseCommitId ? null : await workbench.transport.exportNiftiBytes();

        const created = await client.uploadCommit(trimmedCase, {
          branch: trimmedBranch,
          expected_branch_head: expectedHead,
          parents,
          message: trimmedMsg,
          modality: workbench.session?.volume.modality ?? null,
          description: workbench.session?.volume.series_description ?? null,
          reuse_volume_from_commit: reuseCommitId,
          nifti_gz_b64: niftiBytes ? bytesToBase64(niftiBytes) : null,
          rtstruct_b64: rtBytes.length > 0 ? bytesToBase64(rtBytes) : null,
          edit_commands: [],
        });

        setActiveCommitId(created.commit_id);
        setLoadedCaseId(created.case_id);
        setSelectedCaseId(created.case_id);
        setSavedSig(sessionSignature(workbench.session));

        const hub = await client.getHubCatalog();
        applyHubCatalog(hub);
        await loadCaseDetails(client, created.case_id);
        workbench.setStatusMsg(
          `Saved ${created.case_id}@${created.commit_id.slice(0, 10)}`
        );
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        setError(msg);
      } finally {
        setBusy(false);
      }
    },
    [activeCommitId, applyHubCatalog, branches, loadCaseDetails, loadedCaseId, serverUrl, token, workbench]
  );

  const lockCommit = useCallback(
    async (commitId: string, reason: string) => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const lock = await client.createLock(commitId, reason.trim() || "Editor clinical lock");
        const hub = await client.getHubCatalog();
        applyHubCatalog(hub);
        workbench.setStatusMsg(`Locked ${lock.lock_id} into WORM storage`);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusy(false);
      }
    },
    [applyHubCatalog, serverUrl, token, workbench]
  );

  const createRelease = useCallback(
    async (releaseId: string, description: string, lockIds: string[]) => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const rel = await client.createRelease(releaseId.trim(), description.trim(), lockIds);
        const hub = await client.getHubCatalog();
        applyHubCatalog(hub);
        workbench.setStatusMsg(`Created release ${rel.release_id}`);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusy(false);
      }
    },
    [applyHubCatalog, serverUrl, token, workbench]
  );

  const downloadLockImage = useCallback(
    async (lockId: string) => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const bytes = await client.downloadLockImage(lockId);
        triggerFileDownload(bytes, `${lockId}_image.nii.gz`);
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
        triggerFileDownload(bytes, `${lockId}_labels.nii.gz`);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusy(false);
      }
    },
    [serverUrl, token]
  );

  const currentSig = sessionSignature(workbench.session);
  const dirty = Boolean(activeCommitId && savedSig && currentSig && savedSig !== currentSig);

  return {
    serverUrl,
    token,
    connected,
    busy,
    error,
    status,
    cases,
    hubCases,
    activeRooms,
    selectedCaseId,
    selectedBranch,
    setSelectedBranch,
    branches,
    commits,
    locks,
    releases,
    activeCommitId,
    loadedCaseId,
    dirty,
    connect,
    disconnect,
    refresh,
    selectCase,
    openCommit,
    openCaseLatest,
    openLockInViewer,
    importNewCase,
    createPhantomCase,
    saveVersion,
    lockCommit,
    createRelease,
    downloadLockImage,
    downloadLockLabels,
  };
}
