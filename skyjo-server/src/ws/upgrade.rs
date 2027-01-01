//! Who may open a socket: with a session token, or with a first `Hello` from an account.

use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::AppState;
use crate::error::ServerError;
use crate::visitor::Visitor;
use crate::ws;

#[derive(Deserialize)]
pub struct WsQuery {
    /// Room session token. Optional only when accounts are enabled: account
    /// seats authenticate with a first-frame `Hello` instead.
    #[serde(default)]
    token: Option<String>,
    /// Wire format preference: "json" (default) or "msgpack"
    #[serde(default)]
    format: Option<String>,
    /// Optional JWT access token for associating the connection with an authenticated user.
    #[serde(default)]
    access_token: Option<String>,
}

pub async fn ws_upgrade(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Query(query): Query<WsQuery>,
    Visitor(ip): Visitor,
    ws: WebSocketUpgrade,
) -> Result<Response, ServerError> {
    let client_ip = ip.to_string();
    let Some(token) = query.token.as_deref() else {
        return ws_upgrade_hello(state, code, query, client_ip, ws).await;
    };
    // Authenticate session token
    let (room_code, player_index) = state
        .lobby
        .get_session(token)
        .ok_or(ServerError::Unauthorized)?;

    if room_code != code {
        return Err(ServerError::Unauthorized);
    }

    let room = state
        .lobby
        .get_room(&code)
        .ok_or(ServerError::RoomNotFound)?;

    // Check IP ban
    {
        let room_guard = room.lock().await;
        if room_guard.is_ip_banned(&client_ip) {
            return Err(ServerError::Banned);
        }
    }

    let initial_format = wire_format(&query);

    // Optionally extract authenticated user_id from JWT access token
    let user_id = query
        .access_token
        .as_deref()
        .and_then(|token| crate::auth::validate_access_token(token, &state.jwt_secret).ok())
        .map(|auth_user| auth_user.id);

    Ok(ws.on_upgrade(move |socket| async move {
        ws::handle_ws(
            socket,
            state,
            room,
            room_code,
            player_index,
            client_ip,
            initial_format,
            user_id,
            None,
        )
        .await;
    }))
}

fn wire_format(query: &WsQuery) -> crate::messages::WireFormat {
    match query.format.as_deref() {
        Some("msgpack" | "messagepack") => crate::messages::WireFormat::MessagePack,
        _ => crate::messages::WireFormat::Json,
    }
}

/// Accounts WebSocket admission (design §8.2): upgrade without a room token,
/// then require `{"type":"Hello","token":...}` as the first frame within 5 s.
async fn ws_upgrade_hello(
    state: AppState,
    code: String,
    query: WsQuery,
    client_ip: String,
    ws: WebSocketUpgrade,
) -> Result<Response, ServerError> {
    let Some(accounts) = state.persistence.accounts().cloned() else {
        // Accounts disabled: same rejection as a missing required query field.
        return Ok((
            StatusCode::BAD_REQUEST,
            "Failed to deserialize query string: missing field `token`",
        )
            .into_response());
    };
    let room = state
        .lobby
        .get_room(&code)
        .ok_or(ServerError::RoomNotFound)?;
    if room.lock().await.is_ip_banned(&client_ip) {
        return Err(ServerError::Banned);
    }
    let initial_format = wire_format(&query);

    Ok(ws.on_upgrade(move |mut socket| async move {
        use axum::extract::ws::{CloseFrame, Message};
        let first_frame = async {
            loop {
                match socket.recv().await {
                    Some(Ok(Message::Text(text))) => return Some(text.to_string()),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => return None,
                }
            }
        };
        let admitted = crate::accounts::admit_hello(&accounts, &room, first_frame).await;
        let (seat, player) = match admitted {
            Ok(admitted) => admitted,
            Err(e) => {
                tracing::info!(room = %code, "Accounts Hello rejected: {e}");
                let (code, reason) = if e == ServerError::AccountsUnreachable {
                    (ws::WS_CLOSE_TRY_AGAIN, "Accounts is reconnecting")
                } else {
                    (game_accounts::auth::REVOKED_CLOSE_CODE, "Unauthorized")
                };
                let _ = socket
                    .send(Message::Close(Some(CloseFrame {
                        code,
                        reason: reason.into(),
                    })))
                    .await;
                return;
            }
        };
        room.lock()
            .await
            .note_account_kind(player.id, crate::accounts::player_kind(&player));
        let welcome = crate::messages::ServerMessage::Welcome { seat };
        if let Ok(text) = serde_json::to_string(&welcome)
            && socket.send(Message::Text(text.into())).await.is_err()
        {
            return;
        }
        ws::handle_ws(
            socket,
            state,
            room,
            code,
            seat,
            client_ip,
            initial_format,
            None,
            Some(player),
        )
        .await;
    }))
}
