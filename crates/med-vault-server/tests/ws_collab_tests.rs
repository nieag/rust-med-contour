use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use med_core::SlicePlane;
use med_io::{PhantomKind, generate_phantom, write_nifti_gz_bytes, write_rtstruct_bytes};
use med_vault::Vault;
use med_vault_server::{ServerState, WsFrame, build_router, read_frame, write_frame};
use med_vault_types::{
    ActorId, BranchName, CaseId, ClientWsMessage, CollabCursor, CreateLockRequest,
    HubCatalogResponse, LockId, Role, ServerWsMessage, SpatialPresence, UploadCommitRequest,
};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct TestWsClient {
    reader: ReadHalf<TcpStream>,
    writer: WriteHalf<TcpStream>,
}

impl TestWsClient {
    async fn connect(addr: SocketAddr, token: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let mut stream = TcpStream::connect(addr).await?;
        let req = format!(
            "GET /v1/ws HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await?;

        let mut buf = [0u8; 1024];
        let mut collected = Vec::new();
        loop {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                return Err("unexpected EOF during WS handshake".into());
            }
            collected.extend_from_slice(&buf[..n]);
            if collected.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let header_str = String::from_utf8_lossy(&collected);
        assert!(header_str.starts_with("HTTP/1.1 101"));
        assert!(header_str.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));

        let (reader, writer) = tokio::io::split(stream);
        let mut client = Self { reader, writer };
        client
            .send(&ClientWsMessage::Auth {
                token: token.to_string(),
            })
            .await?;
        let auth_resp = client.recv().await?;
        assert!(matches!(auth_resp, ServerWsMessage::AuthOk { .. }));
        Ok(client)
    }

    async fn send(&mut self, msg: &ClientWsMessage) -> Result<(), Box<dyn std::error::Error>> {
        let text = serde_json::to_string(msg)?;
        write_frame(&mut self.writer, &WsFrame::Text(text), true).await?;
        Ok(())
    }

    async fn recv(&mut self) -> Result<ServerWsMessage, Box<dyn std::error::Error>> {
        let frame = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut self.reader))
            .await??
            .ok_or("unexpected WebSocket close")?;
        match frame {
            WsFrame::Text(t) => Ok(serde_json::from_str(&t)?),
            other => Err(format!("unexpected WS frame: {other:?}").into()),
        }
    }

    async fn recv_until<F>(
        &mut self,
        mut pred: F,
    ) -> Result<ServerWsMessage, Box<dyn std::error::Error>>
    where
        F: FnMut(&ServerWsMessage) -> bool,
    {
        for _ in 0..16 {
            let msg = self.recv().await?;
            if pred(&msg) {
                return Ok(msg);
            }
        }
        Err("timed out waiting for expected ServerWsMessage".into())
    }
}

#[test]
fn websocket_live_collab_presence_late_join_and_lock_notifications() -> TestResult {
    let rt = tokio::runtime::Runtime::new()?;
    let dir = TempDir::new()?;
    let vault = Arc::new(Vault::open(dir.path())?);
    let _ = vault.ensure_bootstrap_admin(Some("admin-ws-token"))?;

    let alice_tok = vault.create_api_token(&ActorId::new("alice")?, Role::Editor, "alice")?;
    let bob_tok = vault.create_api_token(&ActorId::new("bob")?, Role::Editor, "bob")?;
    let charlie_tok = vault.create_api_token(&ActorId::new("charlie")?, Role::Editor, "charlie")?;
    let viewer_tok = vault.create_api_token(&ActorId::new("viewer")?, Role::Viewer, "viewer")?;
    let reviewer_tok =
        vault.create_api_token(&ActorId::new("reviewer")?, Role::Reviewer, "reviewer")?;

    let addr = rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let local_addr = listener.local_addr()?;
        let app = build_router(ServerState::new(Arc::clone(&vault)));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok::<_, std::io::Error>(local_addr)
    })?;

    let case_id = CaseId::new("pelvis-live")?;

    rt.block_on(async {
        let mut alice = TestWsClient::connect(addr, &alice_tok).await?;
        let mut bob = TestWsClient::connect(addr, &bob_tok).await?;
        let mut viewer = TestWsClient::connect(addr, &viewer_tok).await?;

        alice
            .send(&ClientWsMessage::JoinRoom {
                case_id: case_id.clone(),
                base_commit_id: None,
            })
            .await?;
        let st_a = alice
            .recv_until(|m| matches!(m, ServerWsMessage::RoomState { .. }))
            .await?;
        assert!(matches!(st_a, ServerWsMessage::RoomState { seq: 0, .. }));

        bob.send(&ClientWsMessage::JoinRoom {
            case_id: case_id.clone(),
            base_commit_id: None,
        })
        .await?;
        let _ = bob
            .recv_until(|m| matches!(m, ServerWsMessage::RoomState { .. }))
            .await?;

        viewer
            .send(&ClientWsMessage::JoinRoom {
                case_id: case_id.clone(),
                base_commit_id: None,
            })
            .await?;
        let _ = viewer
            .recv_until(|m| matches!(m, ServerWsMessage::RoomState { .. }))
            .await?;

        let cmd = serde_json::json!({
            "type": "create_roi",
            "name": "Live_GTV",
            "color": [245, 76, 76, 255],
            "rt_type": "gtv",
            "backend": "contour"
        });
        viewer
            .send(&ClientWsMessage::ApplyCommand {
                command: cmd.clone(),
            })
            .await?;
        let err_msg = viewer
            .recv_until(|m| matches!(m, ServerWsMessage::Error { .. }))
            .await?;
        assert!(matches!(err_msg, ServerWsMessage::Error { .. }));

        alice
            .send(&ClientWsMessage::ApplyCommand { command: cmd })
            .await?;
        let bob_cmd = bob
            .recv_until(|m| matches!(m, ServerWsMessage::CommandApplied { .. }))
            .await?;
        assert!(matches!(
            bob_cmd,
            ServerWsMessage::CommandApplied { seq: 1, .. }
        ));
        let viewer_cmd = viewer
            .recv_until(|m| matches!(m, ServerWsMessage::CommandApplied { .. }))
            .await?;
        assert!(matches!(
            viewer_cmd,
            ServerWsMessage::CommandApplied { seq: 1, .. }
        ));

        alice
            .send(&ClientWsMessage::Presence {
                active_roi_id: Some(1),
                cursor: Some(CollabCursor {
                    norm_x: 0.42,
                    norm_y: 0.73,
                }),
                spatial: Some(SpatialPresence {
                    crosshair_ijk: [32, 34, 18],
                    lps: [10.5, -12.0, 24.0],
                    plane: Some(SlicePlane::Axial),
                    slice_index: Some(18),
                }),
            })
            .await?;
        let bob_pres = bob
            .recv_until(|m| {
                matches!(
                    m,
                    ServerWsMessage::PresenceSnapshot { peers, .. }
                    if peers.iter().any(|p| p.cursor.is_some() && p.spatial.is_some())
                )
            })
            .await?;
        match &bob_pres {
            ServerWsMessage::PresenceSnapshot { peers, .. } => {
                let alice_peer = peers
                    .iter()
                    .find(|p| p.actor.as_str() == "alice")
                    .ok_or("missing alice peer")?;
                let spatial = alice_peer.spatial.ok_or("missing spatial presence")?;
                assert_eq!(spatial.crosshair_ijk, [32, 34, 18]);
                assert_eq!(spatial.plane, Some(SlicePlane::Axial));
                assert_eq!(spatial.slice_index, Some(18));
            }
            _ => return Err("expected PresenceSnapshot".into()),
        }

        let mut charlie = TestWsClient::connect(addr, &charlie_tok).await?;
        charlie
            .send(&ClientWsMessage::JoinRoom {
                case_id: case_id.clone(),
                base_commit_id: None,
            })
            .await?;
        let late_state = charlie
            .recv_until(|m| matches!(m, ServerWsMessage::RoomState { .. }))
            .await?;
        match late_state {
            ServerWsMessage::RoomState {
                seq,
                pending_commands,
                peers,
                ..
            } => {
                assert_eq!(seq, 1);
                assert_eq!(pending_commands.len(), 1);
                assert!(peers.len() >= 4);
            }
            other => return Err(format!("expected RoomState, got {other:?}").into()),
        }

        let (volume, mut rois) = generate_phantom(PhantomKind::Pelvis)?;
        let nifti_bytes = write_nifti_gz_bytes(&volume)?;
        let rt_bytes = write_rtstruct_bytes(&volume, &mut rois)?;

        let base_url = format!("http://{addr}");
        let upload_req = UploadCommitRequest {
            branch: BranchName::new("main")?,
            expected_branch_head: None,
            parents: vec![],
            message: "Checkpoint live session".into(),
            modality: Some("CT".into()),
            description: Some("Live pelvis".into()),
            reuse_volume_from_commit: None,
            nifti_gz_b64: Some(STANDARD.encode(&nifti_bytes)),
            rtstruct_b64: Some(STANDARD.encode(&rt_bytes)),
            edit_commands: vec![],
        };
        let alice_tok_c = alice_tok.clone();
        let base_url_c = base_url.clone();
        let commit: med_vault_types::CommitRecord = tokio::task::spawn_blocking(move || {
            let http = reqwest::blocking::Client::builder().no_proxy().build()?;
            http.post(format!("{base_url_c}/v1/cases/pelvis-live/commits/upload"))
                .bearer_auth(&alice_tok_c)
                .json(&upload_req)
                .send()?
                .json()
        })
        .await??;

        let bob_branch = bob
            .recv_until(|m| matches!(m, ServerWsMessage::BranchUpdated { .. }))
            .await?;
        assert!(matches!(bob_branch, ServerWsMessage::BranchUpdated { .. }));

        let base_url_hub = base_url.clone();
        let lock_req = CreateLockRequest {
            commit_id: commit.commit_id.clone(),
            reason: "Live WS lock".into(),
            lock_id: Some(LockId::new("lock_ws_v1")?),
        };
        let _lock: med_vault_types::LockRecord = tokio::task::spawn_blocking(move || {
            let http = reqwest::blocking::Client::builder().no_proxy().build()?;
            http.post(format!("{base_url}/v1/locks"))
                .bearer_auth(&reviewer_tok)
                .json(&lock_req)
                .send()?
                .json()
        })
        .await??;

        let alice_lock = alice
            .recv_until(|m| matches!(m, ServerWsMessage::VersionLocked { .. }))
            .await?;
        assert!(matches!(alice_lock, ServerWsMessage::VersionLocked { .. }));

        let hub_tok = alice_tok.clone();
        let hub: HubCatalogResponse = tokio::task::spawn_blocking(move || {
            let http = reqwest::blocking::Client::builder().no_proxy().build()?;
            http.get(format!("{base_url_hub}/v1/hub"))
                .bearer_auth(&hub_tok)
                .send()?
                .json()
        })
        .await??;
        assert!(hub.status.cases >= 1);
        let hub_entry = hub
            .cases
            .iter()
            .find(|c| c.case.case_id == case_id)
            .ok_or("missing case in /v1/hub")?;
        assert!(hub_entry.commit_count >= 1);
        assert!(hub_entry.latest_commit.is_some());
        assert!(hub_entry.lock_count >= 1);
        assert!(hub_entry.active_peers.len() >= 2);
        let room_snap = hub
            .active_rooms
            .iter()
            .find(|r| r.case_id == case_id)
            .ok_or("missing active room in /v1/hub")?;
        assert!(room_snap.peer_count >= 2);

        let mut dave = TestWsClient::connect(addr, &charlie_tok).await?;
        dave.send(&ClientWsMessage::JoinRoom {
            case_id: case_id.clone(),
            base_commit_id: None,
        })
        .await?;
        let post_commit_state = dave
            .recv_until(|m| matches!(m, ServerWsMessage::RoomState { .. }))
            .await?;
        match post_commit_state {
            ServerWsMessage::RoomState {
                pending_commands,
                base_commit_id,
                ..
            } => {
                assert!(pending_commands.is_empty());
                assert_eq!(base_commit_id, Some(commit.commit_id));
            }
            other => return Err(format!("expected RoomState, got {other:?}").into()),
        }

        Ok::<_, Box<dyn std::error::Error>>(())
    })?;

    Ok(())
}
