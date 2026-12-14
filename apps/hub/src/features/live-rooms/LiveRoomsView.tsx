import type { HubCatalogController } from "../../framework";
import styles from "./LiveRoomsView.module.css";

interface LiveRoomsViewProps {
  hub: HubCatalogController;
}

export function LiveRoomsView({ hub }: LiveRoomsViewProps) {
  return (
    <div className={styles.panelScroll}>
      <div className={styles.grid}>
        {hub.activeRooms.length === 0 ? (
          <div className={styles.empty}>
            No active WebSocket editing rooms right now. Open any case in the Editor to start a
            live session.
          </div>
        ) : (
          hub.activeRooms.map((room) => {
            const entry = hub.hubCases.find((c) => c.case.case_id === room.case_id) ?? null;
            return (
              <div key={room.case_id} className={styles.card}>
                <div className={styles.cardTop}>
                  <div className={styles.titleRow}>
                    <span className="collab-dot" style={{ background: "#2dd4bf" }} />
                    <code>{room.case_id}</code>
                    <span className="badge badge-voxel">{room.peer_count} online</span>
                  </div>
                  <button
                    type="button"
                    className="btn btn-active"
                    disabled={!entry?.latest_commit || hub.busy}
                    onClick={() => {
                      if (entry?.latest_commit) {
                        hub.openInEditor({
                          caseId: entry.case.case_id,
                          commitId: entry.latest_commit.commit_id,
                        });
                      }
                    }}
                  >
                    Join in Editor
                  </button>
                </div>
                <div className="vault-stats">
                  {room.peer_actors.map((actor, idx) => (
                    <span key={`${actor}-${idx}`} className="cache-pill">
                      {actor}
                    </span>
                  ))}
                </div>
                <div className={styles.metaLine}>
                  Uncommitted live commands: {room.pending_commands}
                </div>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
