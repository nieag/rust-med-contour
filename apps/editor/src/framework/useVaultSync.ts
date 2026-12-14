import { useCallback, useEffect, useRef, useState } from "react";
import {
  parseEditorLaunchUrl,
  type HubCatalogResponse,
  type SessionSummary,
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
  loadVaultConfig,
  saveVaultConfig,
  triggerFileDownload,
} from "@medcontour/vault-client";
import type { WorkbenchController } from "./useWorkbench";

function sessionSignature(session: SessionSummary | null): string | null {
  if (!session) return null;
  const rois = session.rois
    .map((r) => `${r.id}:${r.name}:${r.visible}:${r.cache_status.generation}`)
    .join(",");
  return `${session.volume.series_description}|${session.undo_depth}|${rois}`;
}

export interface VaultSyncController {
  serverUrl: string;
  token: string;
  connected: boolean;
  busy: boolean;
  error: string | null;
  status: VaultStatus | null;
  cases: VaultCase[];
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
  saveVersion: (caseId: string, branch: string, message: string) => Promise<void>;
  lockCommit: (commitId: string, reason: string) => Promise<void>;
  createRelease: (releaseId: string, description: string, lockIds: string[]) => Promise<void>;
  downloadLockImage: (lockId: string) => Promise<void>;
  downloadLockLabels: (lockId: string) => Promise<void>;
}

export function useVaultSync(workbench: WorkbenchController): VaultSyncController {
  const initialCfg = loadVaultConfig();
  const launchParams =
    typeof window !== "undefined" ? parseEditorLaunchUrl(window.location.search) : {};
  const initialServer = launchParams.serverUrl ?? initialCfg.serverUrl;

  const [serverUrl, setServerUrl] = useState(initialServer);
  const [token, setToken] = useState(initialCfg.token);
  const [connected, setConnected] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<VaultStatus | null>(null);
  const [cases, setCases] = useState<VaultCase[]>([]);
  const [selectedCaseId, setSelectedCaseId] = useState(launchParams.caseId ?? "pelvis-demo");
  const [selectedBranch, setSelectedBranch] = useState(launchParams.branch ?? "main");
  const [branches, setBranches] = useState<VaultBranch[]>([]);
  const [commits, setCommits] = useState<VaultCommit[]>([]);
  const [locks, setLocks] = useState<VaultLock[]>([]);
  const [releases, setReleases] = useState<VaultRelease[]>([]);
  const [activeCommitId, setActiveCommitId] = useState<string | null>(null);
  const [loadedCaseId, setLoadedCaseId] = useState<string | null>(null);
  const [savedSig, setSavedSig] = useState<string | null>(null);

  const selectedCaseIdRef = useRef(selectedCaseId);
  selectedCaseIdRef.current = selectedCaseId;
  const pendingLaunchRef = useRef(launchParams);
  const launchHandledRef = useRef(false);
  const hasEngineSession = workbench.session !== null;

  const applyHubCatalog = useCallback((hub: HubCatalogResponse) => {
    setStatus(hub.status);
    setCases(hub.cases.map((e) => e.case));
    setLocks(hub.locks);
    setReleases(hub.releases);
  }, []);

  const loadCaseDetails = useCallback(async (client: VaultHttpClient, caseId: string) => {
    if (!caseId.trim()) {
      setBranches([]);
      setCommits([]);
      return [] as VaultCommit[];
    }
    const [caseBranches, caseCommits] = await Promise.all([
      client.listBranches(caseId),
      client.listCommits(caseId),
    ]);
    setBranches(caseBranches);
    setCommits(caseCommits);
    return caseCommits;
  }, []);

  const openCommitWith = useCallback(
    async (url: string, tok: string, commit: VaultCommit): Promise<boolean> => {
      setBusy(true);
      setError(null);
      try {
        const client = new VaultHttpClient(url, tok);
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
    [workbench]
  );

  const openCommit = useCallback(
    async (commit: VaultCommit): Promise<boolean> => openCommitWith(serverUrl, token, commit),
    [openCommitWith, serverUrl, token]
  );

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
      const cfg = loadVaultConfig();
      const targetUrl = pendingLaunchRef.current.serverUrl ?? cfg.serverUrl;
      if (!active) return;
      await connectWith(targetUrl, cfg.token, true);
    };
    void boot();
    return () => {
      active = false;
    };
  }, [connectWith]);

  useEffect(() => {
    if (launchHandledRef.current || !connected || !hasEngineSession) return;
    const launch = pendingLaunchRef.current;
    if (!launch.caseId && !launch.commitId) {
      launchHandledRef.current = true;
      return;
    }
    launchHandledRef.current = true;
    const targetCase = launch.caseId ?? selectedCaseIdRef.current;
    const targetCommitId = launch.commitId;
    const loadFromLaunch = async () => {
      try {
        const client = new VaultHttpClient(serverUrl, token);
        const caseCommits = targetCase
          ? await loadCaseDetails(client, targetCase)
          : commits;
        const target = targetCommitId
          ? caseCommits.find((c) => c.commit_id === targetCommitId)
          : caseCommits[caseCommits.length - 1];
        if (target) {
          await openCommitWith(serverUrl, token, target);
        }
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      }
    };
    void loadFromLaunch();
  }, [commits, connected, hasEngineSession, loadCaseDetails, openCommitWith, serverUrl, token]);

  const connect = useCallback(
    async (url: string, tok: string) => {
      await connectWith(url, tok, false);
    },
    [connectWith]
  );

  const disconnect = useCallback(() => {
    setConnected(false);
    setStatus(null);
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
    saveVersion,
    lockCommit,
    createRelease,
    downloadLockImage,
    downloadLockLabels,
  };
}
