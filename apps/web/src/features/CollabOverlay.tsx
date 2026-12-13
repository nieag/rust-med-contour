import type { CollabPeer } from "../shared";

interface CollabOverlayProps {
  liveConnected: boolean;
  roomCaseId: string | null;
  selfColor: string;
  peers: CollabPeer[];
  remotePeers: CollabPeer[];
}

export function CollabOverlay({
  liveConnected,
  roomCaseId,
  selfColor,
  peers,
  remotePeers,
}: CollabOverlayProps) {
  if (!liveConnected) return null;

  return (
    <div className="collab-overlay">
      <div className="collab-bar">
        <span className="collab-pill">
          <span className="collab-dot" style={{ background: selfColor }} />
          LIVE {roomCaseId ? `· ${roomCaseId}` : ""} · {peers.length} online
        </span>
        {remotePeers.map((peer) => (
          <span key={peer.client_id} className="collab-pill">
            <span className="collab-dot" style={{ background: peer.color }} />
            {peer.actor}
            {peer.active_roi_id !== null ? ` · ROI #${peer.active_roi_id}` : ""}
          </span>
        ))}
      </div>

      {remotePeers.map((peer) => {
        if (!peer.cursor) return null;
        return (
          <div
            key={`cursor-${peer.client_id}`}
            className="collab-cursor"
            style={{
              left: `${peer.cursor.norm_x * 100}%`,
              top: `${peer.cursor.norm_y * 100}%`,
              borderColor: peer.color,
            }}
          >
            <span className="collab-cursor-dot" style={{ background: peer.color }} />
            <span className="collab-cursor-label" style={{ background: peer.color }}>
              {peer.actor}
            </span>
          </div>
        );
      })}
    </div>
  );
}
