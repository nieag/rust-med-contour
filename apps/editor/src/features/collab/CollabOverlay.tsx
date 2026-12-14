import {
  projectPeerToQuad,
  type CollabPeer,
  type SessionSummary,
  type StageSize,
} from "@medcontour/protocol";
import styles from "./CollabOverlay.module.css";

interface CollabOverlayProps {
  liveConnected: boolean;
  roomCaseId: string | null;
  selfColor: string;
  peers: CollabPeer[];
  remotePeers: CollabPeer[];
  session: SessionSummary | null;
  stageSize: StageSize;
  followingClientId: string | null;
  onJumpToPeer: (clientId: string) => void;
  onToggleFollow: (clientId: string) => void;
}

export function CollabOverlay({
  liveConnected,
  roomCaseId,
  selfColor,
  peers,
  remotePeers,
  session,
  stageSize,
  followingClientId,
  onJumpToPeer,
  onToggleFollow,
}: CollabOverlayProps) {
  if (!liveConnected) return null;

  const projectedPeers = remotePeers.map((peer) => ({
    peer,
    projected:
      session && peer.spatial
        ? projectPeerToQuad(peer.spatial, session.volume, session.view_state, stageSize)
        : null,
  }));

  return (
    <div className={styles.overlay}>
      <svg className={styles.spatialSvg} viewBox="0 0 1000 1000" preserveAspectRatio="none">
        {projectedPeers.map(({ peer, projected }) => {
          const outline = projected?.beacon3d?.sliceOutlineNorm;
          if (!outline || outline.length !== 4) return null;
          const pts = outline.map(([x, y]) => `${x * 1000},${y * 1000}`).join(" ");
          return (
            <polygon
              key={`slice-3d-${peer.client_id}`}
              points={pts}
              fill={peer.color}
              fillOpacity={0.1}
              stroke={peer.color}
              strokeWidth={1.6}
              strokeDasharray="5 3"
              vectorEffect="non-scaling-stroke"
            />
          );
        })}
      </svg>

      <div className={styles.bar}>
        <span className={styles.pill}>
          <span className="collab-dot" style={{ background: selfColor }} />
          LIVE {roomCaseId ? `· ${roomCaseId}` : ""} · {peers.length} online
        </span>
        {remotePeers.map((peer) => {
          const isFollowing = followingClientId === peer.client_id;
          const ijkText = peer.spatial ? `[${peer.spatial.crosshair_ijk.join(",")}]` : "";
          return (
            <span key={peer.client_id} className={styles.pill}>
              <span className="collab-dot" style={{ background: peer.color }} />
              {peer.actor}
              {peer.active_roi_id !== null ? ` · ROI #${peer.active_roi_id}` : ""}
              {ijkText ? ` · ${ijkText}` : ""}
              {peer.spatial && (
                <>
                  <button
                    type="button"
                    className={styles.pillBtn}
                    onClick={() => onJumpToPeer(peer.client_id)}
                  >
                    Jump
                  </button>
                  <button
                    type="button"
                    className={`${styles.pillBtn} ${isFollowing ? styles.pillBtnActive : ""}`}
                    onClick={() => onToggleFollow(peer.client_id)}
                  >
                    {isFollowing ? "Following" : "Follow"}
                  </button>
                </>
              )}
            </span>
          );
        })}
      </div>

      {projectedPeers.map(({ peer, projected }) => {
        if (!projected) return null;
        return (
          <div key={`spatial-${peer.client_id}`}>
            {projected.mprMarkers.map((marker) => {
              const depthLabel =
                marker.sliceDelta === 0
                  ? ""
                  : marker.sliceDelta > 0
                    ? ` ↑+${marker.sliceDelta}`
                    : ` ↓${marker.sliceDelta}`;
              return (
                <div
                  key={`mpr-${peer.client_id}-${marker.plane}`}
                  className={`${styles.mprReticle} ${marker.onActiveSlice ? "" : styles.offSlice}`}
                  style={{
                    left: `${marker.normX * 100}%`,
                    top: `${marker.normY * 100}%`,
                    borderColor: peer.color,
                  }}
                >
                  <span className={styles.mprRing} style={{ borderColor: peer.color }} />
                  <span className={styles.mprTag} style={{ background: peer.color }}>
                    {peer.actor}
                    {depthLabel}
                  </span>
                </div>
              );
            })}

            {projected.beacon3d && peer.spatial && (
              <div
                className={styles.beacon3d}
                style={{
                  left: `${projected.beacon3d.normX * 100}%`,
                  top: `${projected.beacon3d.normY * 100}%`,
                }}
              >
                <span
                  className={styles.pin3d}
                  style={{
                    background: peer.color,
                    boxShadow: `0 0 8px ${peer.color}`,
                  }}
                />
                <span className={styles.mprTag} style={{ background: peer.color }}>
                  {peer.actor} [{peer.spatial.lps.map((v) => Math.round(v)).join(",")}]
                </span>
              </div>
            )}
          </div>
        );
      })}

      {remotePeers.map((peer) => {
        if (!peer.cursor) return null;
        return (
          <div
            key={`cursor-${peer.client_id}`}
            className={styles.cursor}
            style={{
              left: `${peer.cursor.norm_x * 100}%`,
              top: `${peer.cursor.norm_y * 100}%`,
              borderColor: peer.color,
            }}
          >
            <span className={styles.cursorDot} style={{ background: peer.color }} />
            <span className={styles.cursorLabel} style={{ background: peer.color }}>
              {peer.actor}
            </span>
          </div>
        );
      })}
    </div>
  );
}
