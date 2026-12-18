use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use med_vault_types::{
    ActorId, BranchName, CaseId, CollabCursor, CommitId, HubRoomSnapshot, LockId, PeerPresence,
    PendingCommand, ReleaseId, ServerWsMessage, SpatialPresence,
};
use tokio::sync::broadcast;

const MAX_PENDING_COMMANDS: usize = 2000;
const ROOM_CHANNEL_CAPACITY: usize = 512;
const PEER_COLORS: [&str; 6] = [
    "#2dd4bf", "#f59e0b", "#38bdf8", "#f472b6", "#a78bfa", "#34d399",
];

#[derive(Debug)]
struct CaseRoom {
    base_commit_id: Option<CommitId>,
    seq: u64,
    pending_commands: Vec<PendingCommand>,
    peers: BTreeMap<String, PeerPresence>,
    tx: broadcast::Sender<ServerWsMessage>,
}

impl CaseRoom {
    fn new(base_commit_id: Option<CommitId>) -> Self {
        let (tx, _) = broadcast::channel(ROOM_CHANNEL_CAPACITY);
        Self {
            base_commit_id,
            seq: 0,
            pending_commands: Vec::new(),
            peers: BTreeMap::new(),
            tx,
        }
    }

    fn peer_list(&self) -> Vec<PeerPresence> {
        self.peers.values().cloned().collect()
    }
}

/// Thread-safe in-memory hub managing Excalidraw-style live collaboration rooms per case.
#[derive(Debug)]
pub struct RoomHub {
    rooms: Mutex<HashMap<CaseId, CaseRoom>>,
    next_client: AtomicU64,
}

impl Default for RoomHub {
    fn default() -> Self {
        Self::new()
    }
}

impl RoomHub {
    pub fn new() -> Self {
        Self {
            rooms: Mutex::new(HashMap::new()),
            next_client: AtomicU64::new(1),
        }
    }

    /// Allocates a unique client ID and deterministic collaborator display color.
    pub fn next_identity(&self) -> (String, String) {
        let id_num = self.next_client.fetch_add(1, Ordering::Relaxed);
        let color = PEER_COLORS[(id_num as usize) % PEER_COLORS.len()].to_string();
        (format!("c_{id_num}"), color)
    }

    /// Joins `case_id`, returning the current `RoomState` snapshot and broadcast receiver.
    pub fn join_room(
        &self,
        case_id: &CaseId,
        base_commit_id: Option<CommitId>,
        peer: PeerPresence,
    ) -> (ServerWsMessage, broadcast::Receiver<ServerWsMessage>) {
        let mut guard = match self.rooms.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let room = guard
            .entry(case_id.clone())
            .or_insert_with(|| CaseRoom::new(base_commit_id.clone()));
        if room.base_commit_id.is_none() && base_commit_id.is_some() {
            room.base_commit_id = base_commit_id;
        }
        room.peers.insert(peer.client_id.clone(), peer);
        let rx = room.tx.subscribe();
        let peers = room.peer_list();
        let state = ServerWsMessage::RoomState {
            case_id: case_id.clone(),
            base_commit_id: room.base_commit_id.clone(),
            seq: room.seq,
            peers: peers.clone(),
            pending_commands: room.pending_commands.clone(),
        };
        let _ = room.tx.send(ServerWsMessage::PresenceSnapshot {
            case_id: case_id.clone(),
            peers,
        });
        (state, rx)
    }

    /// Removes `client_id` from `case_id` and broadcasts updated peer presence.
    pub fn leave_room(&self, case_id: &CaseId, client_id: &str) {
        let mut guard = match self.rooms.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(room) = guard.get_mut(case_id) {
            room.peers.remove(client_id);
            let peers = room.peer_list();
            let _ = room.tx.send(ServerWsMessage::PresenceSnapshot {
                case_id: case_id.clone(),
                peers,
            });
            if room.peers.is_empty() && room.pending_commands.is_empty() {
                guard.remove(case_id);
            }
        }
    }

    /// Appends a live `EditCommand` to the room buffer and broadcasts it to all peers.
    pub fn apply_command(
        &self,
        case_id: &CaseId,
        client_id: &str,
        actor: &ActorId,
        command: serde_json::Value,
    ) {
        let mut guard = match self.rooms.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(room) = guard.get_mut(case_id) else {
            return;
        };
        room.seq += 1;
        if command.get("type").and_then(|v| v.as_str()) == Some("load_phantom") {
            room.pending_commands.clear();
        }
        let timestamp_ms = unix_now_ms();
        let pending = PendingCommand {
            seq: room.seq,
            client_id: client_id.to_string(),
            actor: actor.clone(),
            command: command.clone(),
            timestamp_ms,
        };
        if room.pending_commands.len() >= MAX_PENDING_COMMANDS {
            room.pending_commands.remove(0);
        }
        room.pending_commands.push(pending);
        let _ = room.tx.send(ServerWsMessage::CommandApplied {
            case_id: case_id.clone(),
            seq: room.seq,
            client_id: client_id.to_string(),
            actor: actor.clone(),
            command,
            timestamp_ms,
        });
    }

    /// Updates a peer's active ROI, normalized pointer position, or 3D spatial state and broadcasts presence.
    pub fn update_presence(
        &self,
        case_id: &CaseId,
        client_id: &str,
        active_roi_id: Option<u32>,
        cursor: Option<CollabCursor>,
        spatial: Option<SpatialPresence>,
    ) {
        let mut guard = match self.rooms.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(room) = guard.get_mut(case_id) else {
            return;
        };
        if let Some(peer) = room.peers.get_mut(client_id) {
            peer.active_roi_id = active_roi_id;
            peer.cursor = cursor;
            if spatial.is_some() {
                peer.spatial = spatial;
            }
            let peers = room.peer_list();
            let _ = room.tx.send(ServerWsMessage::PresenceSnapshot {
                case_id: case_id.clone(),
                peers,
            });
        }
    }

    /// Clears pending uncommitted commands after a vault commit and notifies room peers.
    pub fn notify_branch_updated(
        &self,
        case_id: &CaseId,
        branch: &BranchName,
        head_commit_id: &CommitId,
        author: &ActorId,
    ) {
        let mut guard = match self.rooms.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(room) = guard.get_mut(case_id) {
            room.base_commit_id = Some(head_commit_id.clone());
            room.pending_commands.clear();
            let _ = room.tx.send(ServerWsMessage::BranchUpdated {
                case_id: case_id.clone(),
                branch: branch.clone(),
                head_commit_id: head_commit_id.clone(),
                author: author.clone(),
            });
        }
    }

    /// Broadcasts a WORM lockdown notification to peers viewing `case_id`.
    pub fn notify_version_locked(
        &self,
        case_id: &CaseId,
        lock_id: &LockId,
        commit_id: &CommitId,
        locked_by: &ActorId,
    ) {
        let guard = match self.rooms.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(room) = guard.get(case_id) {
            let _ = room.tx.send(ServerWsMessage::VersionLocked {
                case_id: case_id.clone(),
                lock_id: lock_id.clone(),
                commit_id: commit_id.clone(),
                locked_by: locked_by.clone(),
            });
        }
    }

    /// Broadcasts a new release notification to all active rooms.
    pub fn notify_release_created(
        &self,
        release_id: &ReleaseId,
        created_by: &ActorId,
        lock_count: usize,
    ) {
        let guard = match self.rooms.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        for room in guard.values() {
            let _ = room.tx.send(ServerWsMessage::ReleaseCreated {
                release_id: release_id.clone(),
                created_by: created_by.clone(),
                lock_count,
            });
        }
    }

    /// Returns a sorted snapshot of active collaboration rooms with peers or buffered commands.
    pub fn active_room_snapshots(&self) -> Vec<HubRoomSnapshot> {
        let guard = match self.rooms.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut out: Vec<HubRoomSnapshot> = guard
            .iter()
            .filter(|(_, room)| !room.peers.is_empty() || !room.pending_commands.is_empty())
            .map(|(case_id, room)| HubRoomSnapshot {
                case_id: case_id.clone(),
                peer_count: room.peers.len(),
                peer_actors: room.peers.values().map(|p| p.actor.clone()).collect(),
                pending_commands: room.pending_commands.len(),
            })
            .collect();
        out.sort_by(|a, b| a.case_id.as_str().cmp(b.case_id.as_str()));
        out
    }
}

fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_phantom_compacts_prior_pending_commands() {
        let hub = RoomHub::new();
        let Ok(case_id) = CaseId::new("pelvis-demo") else {
            panic!("invalid CaseId");
        };
        let Ok(actor) = ActorId::new("tester") else {
            panic!("invalid ActorId");
        };
        let peer = PeerPresence {
            client_id: "c_1".to_string(),
            actor: actor.clone(),
            color: "#2dd4bf".to_string(),
            active_roi_id: None,
            cursor: None,
            spatial: None,
        };
        let _ = hub.join_room(&case_id, None, peer);

        hub.apply_command(
            &case_id,
            "c_1",
            &actor,
            serde_json::json!({ "type": "set_crosshair", "ijk": [10, 20, 30] }),
        );
        hub.apply_command(
            &case_id,
            "c_1",
            &actor,
            serde_json::json!({ "type": "undo" }),
        );
        hub.apply_command(
            &case_id,
            "c_1",
            &actor,
            serde_json::json!({ "type": "load_phantom", "kind": "Pelvis" }),
        );
        hub.apply_command(
            &case_id,
            "c_1",
            &actor,
            serde_json::json!({ "type": "redo" }),
        );

        let peer2 = PeerPresence {
            client_id: "c_2".to_string(),
            actor,
            color: "#f59e0b".to_string(),
            active_roi_id: None,
            cursor: None,
            spatial: None,
        };
        let (state, _rx) = hub.join_room(&case_id, None, peer2);
        if let ServerWsMessage::RoomState {
            pending_commands,
            seq,
            ..
        } = state
        {
            assert_eq!(seq, 4);
            assert_eq!(pending_commands.len(), 2);
            assert_eq!(
                pending_commands[0].command.get("type").and_then(|v| v.as_str()),
                Some("load_phantom")
            );
            assert_eq!(
                pending_commands[1].command.get("type").and_then(|v| v.as_str()),
                Some("redo")
            );
        } else {
            panic!("expected RoomState");
        }
    }
}
