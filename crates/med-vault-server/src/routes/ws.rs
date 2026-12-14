use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use hyper_util::rt::TokioIo;
use med_vault_types::{CaseId, ClientWsMessage, PeerPresence, Role, ServerWsMessage, VaultError};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::broadcast;

use crate::ServerState;
use crate::auth::{ApiError, run_blocking};
use crate::ws_proto::{WsFrame, compute_accept_key, read_frame, write_frame};

pub async fn ws_upgrade(
    State(state): State<ServerState>,
    req: Request,
) -> Result<Response, ApiError> {
    let is_ws = req
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let Some(ws_key) = req
        .headers()
        .get("sec-websocket-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return Err(ApiError(VaultError::InvalidInput(
            "missing Sec-WebSocket-Key header".into(),
        )));
    };
    if !is_ws {
        return Err(ApiError(VaultError::InvalidInput(
            "expected Upgrade: websocket".into(),
        )));
    }
    let accept = compute_accept_key(&ws_key);
    let on_upgrade = hyper::upgrade::on(req);
    tokio::spawn(async move {
        if let Ok(upgraded) = on_upgrade.await {
            handle_ws_connection(TokioIo::new(upgraded), state).await;
        }
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header("sec-websocket-accept", accept)
        .body(Body::empty())
        .map_err(|e| ApiError(VaultError::Transport(e.to_string())))
}

async fn handle_ws_connection<S>(stream: S, state: ServerState)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(stream);

    let principal = loop {
        match read_frame(&mut reader).await {
            Ok(Some(WsFrame::Ping(data))) => {
                if write_frame(&mut writer, &WsFrame::Pong(data), false)
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Ok(Some(WsFrame::Text(txt))) => match serde_json::from_str::<ClientWsMessage>(&txt) {
                Ok(ClientWsMessage::Auth { token }) => {
                    let vault = Arc::clone(&state.vault);
                    match run_blocking(move || vault.authenticate_token(&token)).await {
                        Ok(p) => break p,
                        Err(err) => {
                            let _ = send_ws_json(
                                &mut writer,
                                &ServerWsMessage::Error {
                                    message: err.0.to_string(),
                                },
                            )
                            .await;
                            let _ = write_frame(&mut writer, &WsFrame::Close, false).await;
                            return;
                        }
                    }
                }
                _ => {
                    let _ = send_ws_json(
                        &mut writer,
                        &ServerWsMessage::Error {
                            message: "first WebSocket message must be auth".into(),
                        },
                    )
                    .await;
                    let _ = write_frame(&mut writer, &WsFrame::Close, false).await;
                    return;
                }
            },
            _ => return,
        }
    };

    let (client_id, color) = state.rooms.next_identity();
    let auth_msg = ServerWsMessage::AuthOk {
        client_id: client_id.clone(),
        actor: principal.actor.clone(),
        role: principal.role,
        color: color.clone(),
    };
    if send_ws_json(&mut writer, &auth_msg).await.is_err() {
        return;
    }

    let mut current_room: Option<(CaseId, broadcast::Receiver<ServerWsMessage>)> = None;

    loop {
        tokio::select! {
            room_res = recv_room(&mut current_room) => {
                match room_res {
                    Ok(msg) => {
                        if send_ws_json(&mut writer, &msg).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        current_room = None;
                    }
                }
            }
            frame_res = read_frame(&mut reader) => {
                match frame_res {
                    Ok(Some(WsFrame::Close)) | Ok(None) | Err(_) => break,
                    Ok(Some(WsFrame::Ping(data))) => {
                        if write_frame(&mut writer, &WsFrame::Pong(data), false).await.is_err() {
                            break;
                        }
                    }
                    Ok(Some(WsFrame::Pong(_))) | Ok(Some(WsFrame::Binary(_))) => {}
                    Ok(Some(WsFrame::Text(txt))) => {
                        let parsed = match serde_json::from_str::<ClientWsMessage>(&txt) {
                            Ok(m) => m,
                            Err(err) => {
                                let _ = send_ws_json(
                                    &mut writer,
                                    &ServerWsMessage::Error {
                                        message: format!("invalid message: {err}"),
                                    },
                                ).await;
                                continue;
                            }
                        };
                        match parsed {
                            ClientWsMessage::Auth { .. } => {}
                            ClientWsMessage::Ping => {
                                if send_ws_json(&mut writer, &ServerWsMessage::Pong).await.is_err() {
                                    break;
                                }
                            }
                            ClientWsMessage::LeaveRoom => {
                                if let Some((ref old_cid, _)) = current_room {
                                    state.rooms.leave_room(old_cid, &client_id);
                                }
                                current_room = None;
                            }
                            ClientWsMessage::JoinRoom { case_id, base_commit_id } => {
                                if let Some((ref old_cid, _)) = current_room {
                                    state.rooms.leave_room(old_cid, &client_id);
                                }
                                let peer = PeerPresence {
                                    client_id: client_id.clone(),
                                    actor: principal.actor.clone(),
                                    color: color.clone(),
                                    active_roi_id: None,
                                    cursor: None,
                                    spatial: None,
                                };
                                let (snapshot, rx) =
                                    state.rooms.join_room(&case_id, base_commit_id, peer);
                                current_room = Some((case_id, rx));
                                if send_ws_json(&mut writer, &snapshot).await.is_err() {
                                    break;
                                }
                            }
                            ClientWsMessage::ApplyCommand { command } => {
                                if !principal.role.has_at_least(Role::Editor) {
                                    let _ = send_ws_json(
                                        &mut writer,
                                        &ServerWsMessage::Error {
                                            message: "forbidden: editor role required".into(),
                                        },
                                    ).await;
                                    continue;
                                }
                                if let Some((ref cid, _)) = current_room {
                                    state.rooms.apply_command(
                                        cid,
                                        &client_id,
                                        &principal.actor,
                                        command,
                                    );
                                } else {
                                    let _ = send_ws_json(
                                        &mut writer,
                                        &ServerWsMessage::Error {
                                            message: "must join a room before applying commands".into(),
                                        },
                                    ).await;
                                }
                            }
                            ClientWsMessage::Presence {
                                active_roi_id,
                                cursor,
                                spatial,
                            } => {
                                if let Some((ref cid, _)) = current_room {
                                    state.rooms.update_presence(
                                        cid,
                                        &client_id,
                                        active_roi_id,
                                        cursor,
                                        spatial,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some((ref cid, _)) = current_room {
        state.rooms.leave_room(cid, &client_id);
    }
}

async fn recv_room(
    room: &mut Option<(CaseId, broadcast::Receiver<ServerWsMessage>)>,
) -> Result<ServerWsMessage, broadcast::error::RecvError> {
    match room {
        Some((_, rx)) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn send_ws_json<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &ServerWsMessage,
) -> std::io::Result<()> {
    let text = serde_json::to_string(msg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_frame(writer, &WsFrame::Text(text), false).await
}
