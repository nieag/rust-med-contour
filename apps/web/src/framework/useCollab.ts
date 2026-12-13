import { useCallback, useEffect, useRef, useState } from "react";
import { CollabSocketClient } from "../engine";
import type { CollabPeer, EditCommand, ServerWsMessage } from "../shared";
import type { VaultController } from "./useVault";
import type { WorkbenchController } from "./useWorkbench";

const LOCAL_ONLY_COMMANDS = new Set<EditCommand["type"]>([
  "set_crosshair",
  "set_window_level",
  "set_camera_3d",
  "set_display_flags",
  "set_oblique_plane",
]);

function isSharedEditCommand(cmd: EditCommand): boolean {
  return !LOCAL_ONLY_COMMANDS.has(cmd.type);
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
  error: string | null;
  dispatch: (cmd: EditCommand) => Promise<void>;
  updateCursor: (normX: number, normY: number) => void;
  clearCursor: () => void;
}

export function useCollab(
  workbench: WorkbenchController,
  vault: VaultController
): CollabController {
  const [liveEnabled, setLiveEnabled] = useState(true);
  const [liveConnected, setLiveConnected] = useState(false);
  const [selfClientId, setSelfClientId] = useState<string | null>(null);
  const [selfColor, setSelfColor] = useState("#2dd4bf");
  const [seq, setSeq] = useState(0);
  const [peers, setPeers] = useState<CollabPeer[]>([]);
  const [error, setError] = useState<string | null>(null);

  const socketRef = useRef<CollabSocketClient | null>(null);
  const selfIdRef = useRef<string | null>(null);
  const queueRef = useRef<Promise<void>>(Promise.resolve());
  const lastCursorSentRef = useRef(0);
  const workbenchRef = useRef(workbench);
  const vaultRef = useRef(vault);
  workbenchRef.current = workbench;
  vaultRef.current = vault;

  const activeCaseId = vault.loadedCaseId ?? vault.selectedCaseId;
  const activeCommitId = vault.activeCommitId;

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

  useEffect(() => {
    if (!vault.connected || !liveEnabled || !activeCaseId.trim()) {
      setLiveConnected(false);
      setPeers([]);
      setSelfClientId(null);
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
              for (const pending of msg.pending_commands) {
                if (pending.client_id !== selfIdRef.current) {
                  enqueueRemoteCommand(pending.command);
                }
              }
              break;
            case "command_applied":
              setSeq(msg.seq);
              if (msg.client_id !== selfIdRef.current) {
                enqueueRemoteCommand(msg.command);
              }
              break;
            case "presence_snapshot":
              setPeers(msg.peers);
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
    enqueueRemoteCommand,
    liveEnabled,
    vault.connected,
    vault.serverUrl,
    vault.token,
  ]);

  useEffect(() => {
    if (!liveConnected || !socketRef.current) return;
    socketRef.current.send({
      type: "presence",
      active_roi_id: workbench.selectedRoiId,
      cursor: null,
    });
  }, [liveConnected, workbench.selectedRoiId]);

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
      if (!liveConnected || !socketRef.current) return;
      const now = performance.now();
      if (now - lastCursorSentRef.current < 60) return;
      lastCursorSentRef.current = now;
      socketRef.current.send({
        type: "presence",
        active_roi_id: workbench.selectedRoiId,
        cursor: {
          norm_x: Math.min(1, Math.max(0, normX)),
          norm_y: Math.min(1, Math.max(0, normY)),
        },
      });
    },
    [liveConnected, workbench.selectedRoiId]
  );

  const clearCursor = useCallback(() => {
    if (!liveConnected || !socketRef.current) return;
    socketRef.current.send({
      type: "presence",
      active_roi_id: workbench.selectedRoiId,
      cursor: null,
    });
  }, [liveConnected, workbench.selectedRoiId]);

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
    error,
    dispatch,
    updateCursor,
    clearCursor,
  };
}
