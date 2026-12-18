import { useCallback, useEffect, useRef, useState } from "react";
import {
  compactPendingReplayCommands,
  ijkToLpsAxisAligned,
  lpsToIjkAxisAligned,
  type CollabCursor,
  type CollabPeer,
  type EditCommand,
  type ServerWsMessage,
  type SpatialPresence,
  type StageSize,
} from "@medcontour/protocol";
import { CollabSocketClient } from "@medcontour/vault-client";
import type { VaultSyncController } from "./useVaultSync";
import type { WorkbenchController } from "./useWorkbench";

const LOCAL_ONLY_COMMANDS = new Set<EditCommand["type"]>([
  "set_crosshair",
  "set_window_level",
  "set_camera_3d",
  "set_display_flags",
  "set_sdf_debug",
  "set_oblique_plane",
]);

function isSharedEditCommand(cmd: EditCommand): boolean {
  return !LOCAL_ONLY_COMMANDS.has(cmd.type);
}

function buildCrosshairSpatial(workbench: WorkbenchController): SpatialPresence | null {
  const session = workbench.session;
  if (!session) return null;
  const ijk = session.view_state.crosshair_ijk;
  return {
    crosshair_ijk: ijk,
    lps: ijkToLpsAxisAligned(ijk, session.volume),
    plane: null,
    slice_index: null,
  };
}

function ijkEquals(
  a: [number, number, number] | undefined,
  b: [number, number, number] | undefined
): boolean {
  if (!a || !b) return false;
  return a[0] === b[0] && a[1] === b[1] && a[2] === b[2];
}

export interface CollabController {
  liveEnabled: boolean;
  setLiveEnabled: (enabled: boolean) => void;
  liveConnected: boolean;
  selfClientId: string | null;
  selfColor: string;
  roomCaseId: string | null;
  seq: number;
  peers: CollabPeer[];
  remotePeers: CollabPeer[];
  followingClientId: string | null;
  stageRef: React.RefObject<HTMLDivElement | null>;
  stageSize: StageSize;
  error: string | null;
  dispatch: (cmd: EditCommand) => Promise<void>;
  updateCursor: (normX: number, normY: number) => void;
  clearCursor: () => void;
  jumpToPeer: (clientId: string) => void;
  toggleFollow: (clientId: string) => void;
}

export function useCollab(
  workbench: WorkbenchController,
  vault: VaultSyncController
): CollabController {
  const [liveEnabled, setLiveEnabled] = useState(true);
  const [liveConnected, setLiveConnected] = useState(false);
  const [selfClientId, setSelfClientId] = useState<string | null>(null);
  const [selfColor, setSelfColor] = useState("#2dd4bf");
  const [seq, setSeq] = useState(0);
  const [peers, setPeers] = useState<CollabPeer[]>([]);
  const [followingClientId, setFollowingClientId] = useState<string | null>(null);
  const [stageSize, setStageSize] = useState<StageSize>({ width: 960, height: 640 });
  const [error, setError] = useState<string | null>(null);

  const stageRef = useRef<HTMLDivElement | null>(null);
  const socketRef = useRef<CollabSocketClient | null>(null);
  const selfIdRef = useRef<string | null>(null);
  const queueRef = useRef<Promise<void>>(Promise.resolve());
  const lastCursorSentRef = useRef(0);
  const lastCursorRef = useRef<CollabCursor | null>(null);
  const followingRef = useRef<string | null>(null);
  const lastFollowedIjkRef = useRef<[number, number, number] | null>(null);
  const workbenchRef = useRef(workbench);
  const vaultRef = useRef(vault);
  workbenchRef.current = workbench;
  vaultRef.current = vault;
  followingRef.current = followingClientId;

  const activeCaseId = vault.loadedCaseId ?? vault.selectedCaseId;
  const activeCommitId = vault.activeCommitId;
  const crosshairKey = workbench.session?.view_state.crosshair_ijk.join(",") ?? "";

  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const syncSize = () => {
      const rect = el.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0) {
        setStageSize({ width: rect.width, height: rect.height });
      }
    };
    syncSize();
    const observer = new ResizeObserver(syncSize);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const syncFollowFromPeers = useCallback((nextPeers: CollabPeer[]) => {
    const targetId = followingRef.current;
    if (!targetId) return;
    const target = nextPeers.find((p) => p.client_id === targetId);
    if (!target) {
      setFollowingClientId(null);
      lastFollowedIjkRef.current = null;
      return;
    }
    if (!target.spatial) return;
    const volume = workbenchRef.current.session?.volume;
    const targetIjk = volume
      ? lpsToIjkAxisAligned(target.spatial.lps, volume)
      : target.spatial.crosshair_ijk;
    if (ijkEquals(lastFollowedIjkRef.current ?? undefined, targetIjk)) return;
    lastFollowedIjkRef.current = targetIjk;
    const currentIjk = workbenchRef.current.session?.view_state.crosshair_ijk;
    if (!ijkEquals(currentIjk, targetIjk)) {
      void workbenchRef.current.dispatch({ type: "set_crosshair", ijk: targetIjk });
    }
  }, []);

  const enqueueRemoteCommand = useCallback((rawCmd: unknown) => {
    const cmd = rawCmd as EditCommand;
    queueRef.current = queueRef.current
      .then(async () => {
        const next = await workbenchRef.current.transport.dispatch(cmd);
        workbenchRef.current.syncSelection(next);
      })
      .catch((err) => {
        setError(err instanceof Error ? err.message : String(err));
      });
  }, []);

  const enqueueRemoteBatch = useCallback((rawCommands: readonly unknown[]) => {
    const compacted = compactPendingReplayCommands(rawCommands as EditCommand[]);
    if (compacted.length === 0) return;
    queueRef.current = queueRef.current
      .then(async () => {
        if (compacted.length > 1) {
          workbenchRef.current.setStatusMsg(`Syncing live room (0/${compacted.length})...`);
        }
        const next = await workbenchRef.current.transport.dispatchBatch(
          compacted,
          (done, total) => {
            workbenchRef.current.setStatusMsg(`Syncing live room (${done}/${total})...`);
          }
        );
        if (next) {
          workbenchRef.current.syncSelection(next);
        }
        if (compacted.length > 1) {
          workbenchRef.current.setStatusMsg(null);
        }
      })
      .catch((err) => {
        setError(err instanceof Error ? err.message : String(err));
      });
  }, []);

  useEffect(() => {
    if (!vault.connected || !liveEnabled || !activeCaseId.trim()) {
      setLiveConnected(false);
      setPeers([]);
      setSelfClientId(null);
      setFollowingClientId(null);
      selfIdRef.current = null;
      return;
    }

    let disposed = false;
    let reconnectTimer: number | null = null;
    let client: CollabSocketClient | null = null;

    const connectSocket = () => {
      if (disposed) return;
      client = new CollabSocketClient(vault.serverUrl, {
        onOpen: () => {
          if (disposed || !client) return;
          client.send({ type: "auth", token: vault.token });
        },
        onMessage: (msg: ServerWsMessage) => {
          if (disposed || !client) return;
          switch (msg.type) {
            case "auth_ok":
              selfIdRef.current = msg.client_id;
              setSelfClientId(msg.client_id);
              setSelfColor(msg.color);
              setLiveConnected(true);
              setError(null);
              client.send({
                type: "join_room",
                case_id: activeCaseId,
                base_commit_id: activeCommitId,
              });
              break;
            case "room_state":
              setSeq(msg.seq);
              setPeers(msg.peers);
              syncFollowFromPeers(msg.peers);
              enqueueRemoteBatch(
                msg.pending_commands
                  .filter((pending) => pending.client_id !== selfIdRef.current)
                  .map((pending) => pending.command)
              );
              break;
            case "command_applied":
              setSeq(msg.seq);
              if (msg.client_id !== selfIdRef.current) {
                enqueueRemoteCommand(msg.command);
              }
              break;
            case "presence_snapshot":
              setPeers(msg.peers);
              syncFollowFromPeers(msg.peers);
              break;
            case "branch_updated":
              setSeq(0);
              void vaultRef.current.refresh();
              workbenchRef.current.setStatusMsg(
                `${msg.author} saved ${msg.case_id}@${msg.head_commit_id.slice(0, 10)}`
              );
              break;
            case "version_locked":
              void vaultRef.current.refresh();
              workbenchRef.current.setStatusMsg(
                `${msg.locked_by} locked ${msg.lock_id} into WORM storage`
              );
              break;
            case "release_created":
              void vaultRef.current.refresh();
              break;
            case "error":
              setError(msg.message);
              break;
            case "pong":
              break;
          }
        },
        onError: (detail) => {
          if (!disposed) {
            setError(detail);
          }
        },
        onClose: () => {
          if (disposed) return;
          setLiveConnected(false);
          setPeers([]);
          socketRef.current = null;
          reconnectTimer = window.setTimeout(connectSocket, 2000);
        },
      });
      socketRef.current = client;
      client.connect();
    };

    connectSocket();

    return () => {
      disposed = true;
      if (reconnectTimer !== null) {
        window.clearTimeout(reconnectTimer);
      }
      if (client) {
        client.close();
      }
      socketRef.current = null;
      setLiveConnected(false);
    };
  }, [
    activeCaseId,
    activeCommitId,
    enqueueRemoteBatch,
    enqueueRemoteCommand,
    liveEnabled,
    syncFollowFromPeers,
    vault.connected,
    vault.serverUrl,
    vault.token,
  ]);

  useEffect(() => {
    if (!liveConnected || !socketRef.current) return;
    socketRef.current.send({
      type: "presence",
      active_roi_id: workbenchRef.current.selectedRoiId,
      cursor: lastCursorRef.current,
      spatial: buildCrosshairSpatial(workbenchRef.current),
    });
  }, [liveConnected, workbench.selectedRoiId, crosshairKey]);

  const dispatch = useCallback(
    async (cmd: EditCommand) => {
      await workbench.dispatch(cmd);
      if (liveConnected && socketRef.current && isSharedEditCommand(cmd)) {
        socketRef.current.send({ type: "apply_command", command: cmd });
      }
    },
    [liveConnected, workbench]
  );

  const updateCursor = useCallback(
    (normX: number, normY: number) => {
      const clamped: CollabCursor = {
        norm_x: Math.min(1, Math.max(0, normX)),
        norm_y: Math.min(1, Math.max(0, normY)),
      };
      lastCursorRef.current = clamped;
      if (!liveConnected || !socketRef.current) return;
      const now = performance.now();
      if (now - lastCursorSentRef.current < 60) return;
      lastCursorSentRef.current = now;

      const in3dQuadrant = clamped.norm_x >= 0.5 && clamped.norm_y >= 0.5;
      if (in3dQuadrant) {
        socketRef.current.send({
          type: "presence",
          active_roi_id: workbenchRef.current.selectedRoiId,
          cursor: clamped,
          spatial: buildCrosshairSpatial(workbenchRef.current),
        });
        return;
      }

      const activeSocket = socketRef.current;
      const roiId = workbenchRef.current.selectedRoiId;
      void workbenchRef.current
        .pickQuad(clamped.norm_x, clamped.norm_y)
        .then((pick) => {
          if (socketRef.current !== activeSocket) return;
          const spatial: SpatialPresence | null =
            pick.hit && pick.ijk && pick.lps
              ? {
                  crosshair_ijk: pick.ijk,
                  lps: pick.lps,
                  plane: pick.plane,
                  slice_index: pick.slice_index,
                }
              : buildCrosshairSpatial(workbenchRef.current);
          activeSocket.send({
            type: "presence",
            active_roi_id: roiId,
            cursor: clamped,
            spatial,
          });
        })
        .catch(() => {
          if (socketRef.current !== activeSocket) return;
          activeSocket.send({
            type: "presence",
            active_roi_id: roiId,
            cursor: clamped,
            spatial: buildCrosshairSpatial(workbenchRef.current),
          });
        });
    },
    [liveConnected]
  );

  const clearCursor = useCallback(() => {
    lastCursorRef.current = null;
    if (!liveConnected || !socketRef.current) return;
    socketRef.current.send({
      type: "presence",
      active_roi_id: workbenchRef.current.selectedRoiId,
      cursor: null,
      spatial: buildCrosshairSpatial(workbenchRef.current),
    });
  }, [liveConnected]);

  const jumpToPeer = useCallback(
    (clientId: string) => {
      const target = peers.find((p) => p.client_id === clientId);
      if (!target?.spatial) return;
      const volume = workbenchRef.current.session?.volume;
      const targetIjk = volume
        ? lpsToIjkAxisAligned(target.spatial.lps, volume)
        : target.spatial.crosshair_ijk;
      lastFollowedIjkRef.current = targetIjk;
      void workbenchRef.current.dispatch({ type: "set_crosshair", ijk: targetIjk });
      workbenchRef.current.setStatusMsg(
        `Jumped to ${target.actor} at IJK [${targetIjk.join(", ")}]`
      );
    },
    [peers]
  );

  const toggleFollow = useCallback(
    (clientId: string) => {
      if (followingRef.current === clientId) {
        setFollowingClientId(null);
        lastFollowedIjkRef.current = null;
        return;
      }
      setFollowingClientId(clientId);
      jumpToPeer(clientId);
    },
    [jumpToPeer]
  );

  const remotePeers = peers.filter((p) => p.client_id !== selfClientId);

  return {
    liveEnabled,
    setLiveEnabled,
    liveConnected,
    selfClientId,
    selfColor,
    roomCaseId: activeCaseId || null,
    seq,
    peers,
    remotePeers,
    followingClientId,
    stageRef,
    stageSize,
    error,
    dispatch,
    updateCursor,
    clearCursor,
    jumpToPeer,
    toggleFollow,
  };
}
