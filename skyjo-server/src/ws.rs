mod record;
mod turns;
mod upgrade;

use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures::stream::SplitSink;
use futures::{SinkExt, StreamExt};
use tokio::sync::broadcast;

use std::sync::Arc;

use crate::AppStateInner;
use crate::error::ServerError;
use crate::messages::{ClientMessage, ServerMessage, WireFormat};
use crate::persistence::Persistence;
use crate::room::SharedRoom;

pub use record::{commit_pending, register_game_start};
pub use turns::{
    after_game_start, run_bot_turns_with_persistence, schedule_disconnect_check,
    schedule_turn_timeout_with_persistence, snapshot_genetic,
};
pub use upgrade::ws_upgrade;

use record::{extract_player_data, persist_game_completion};
use turns::schedule_host_promotion;

/// RFC 6455 close code "Service Restart": sent to every socket on SIGTERM.
pub const WS_CLOSE_SERVICE_RESTART: u16 = 1012;

/// "Try Again Later": the sign-in can't be checked while accounts is unreachable.
pub const WS_CLOSE_TRY_AGAIN: u16 = 1013;

/// Sent to a socket when the same seat connects from another tab or device; the
/// client must not reconnect, or the two would keep replacing each other.
pub const WS_CLOSE_REPLACED: u16 = 4002;

/// Stable machine-readable error code from variant name (strips data payloads).
fn error_code(err: &ServerError) -> String {
    let debug = format!("{:?}", err);
    debug
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect()
}

/// Convert a ServerError into a ServerMessage::Error (or `Paused`, which the
/// client answers by resending).
fn error_msg(err: ServerError) -> ServerMessage {
    if let ServerError::Paused(retry_after_ms) = err {
        return ServerMessage::Paused { retry_after_ms };
    }
    ServerMessage::Error {
        code: error_code(&err),
        message: err.message(),
    }
}

/// `Paused` if the store is quiesced, so the caller rejects before mutating.
fn paused_check(persistence: &Persistence) -> Result<(), ServerError> {
    if persistence.gate().is_paused() {
        let status = persistence.gate().status();
        return Err(ServerError::Paused(status.remaining_ms.clamp(100, 1000)));
    }
    Ok(())
}

/// Handle a WebSocket connection for a player in a room.
#[allow(clippy::too_many_arguments)] // WebSocket setup requires all these contextual parameters
pub async fn handle_ws(
    ws: WebSocket,
    state: Arc<AppStateInner>,
    room: SharedRoom,
    room_code: String,
    player_index: usize,
    client_ip: String,
    initial_format: WireFormat,
    user_id: Option<uuid::Uuid>,
    account: Option<game_accounts::Player>,
) {
    let (mut ws_tx, mut ws_rx) = ws.split();
    let accounts = account
        .as_ref()
        .and_then(|_| state.persistence.accounts().cloned());
    let mut account_events = accounts.as_ref().map(|a| a.client().events());

    // Parse IP for rate limiting
    let client_ip_addr: std::net::IpAddr = client_ip
        .parse()
        .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));

    // Wire format: use client's requested format, or default to JSON.
    // Auto-updates if client sends a different frame type later.
    let mut wire_format = initial_format;

    // Mark player as connected and record IP (never exposed to clients)
    let (player_msg_tx, mut player_msg_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let broadcast_rx = {
        let mut room_guard = room.lock().await;
        room_guard.players[player_index].connected = true;
        room_guard.players[player_index].ip = Some(client_ip);
        room_guard.players[player_index].disconnected_at = None;
        room_guard.players[player_index].user_id = user_id;

        // Register per-player targeted channel
        room_guard.set_player_tx(player_index, player_msg_tx);

        // If this player was converted to a bot while disconnected, convert back to human
        let was_reconverted = room_guard.reconnect_bot_to_human(player_index);

        room_guard.touch();

        // A matchmade lobby shows the account's own name once it connects.
        if room_guard.matchmaking.is_some()
            && room_guard.phase == crate::room::RoomPhase::Lobby
            && let Some(name) = account
                .as_ref()
                .and_then(|a| crate::room::validate_player_name(&a.name).ok())
        {
            room_guard.players[player_index].name = name;
            room_guard.name_bots();
            room_guard.broadcast_lobby_state();
        }

        // Send initial state
        let msg = match room_guard.phase {
            crate::room::RoomPhase::Lobby | crate::room::RoomPhase::GameOver => {
                ServerMessage::RoomState {
                    state: room_guard.lobby_state(),
                }
            }
            crate::room::RoomPhase::InGame => match room_guard.get_player_state(player_index) {
                Ok(state) => {
                    let turn_deadline_secs = room_guard.turn_deadline_secs();
                    let round_ready = room_guard.get_round_ready().cloned();
                    ServerMessage::GameState {
                        state,
                        turn_deadline_secs,
                        round_ready,
                        replay_ref: room_guard.replay_ref(player_index),
                        bots: room_guard.seat_bots(),
                    }
                }
                Err(_) => ServerMessage::RoomState {
                    state: room_guard.lobby_state(),
                },
            },
        };
        send_msg(&mut ws_tx, &msg, wire_format).await;

        // Notify others of reconnection
        for (i, slot) in room_guard.players.iter().enumerate() {
            if i != player_index && slot.connected {
                let _ = room_guard
                    .broadcast_tx
                    .send((i, ServerMessage::PlayerReconnected { player_index }));
            }
        }

        // If reconverted from bot, broadcast updated lobby/game state so others see the name change
        if was_reconverted {
            match room_guard.phase {
                crate::room::RoomPhase::InGame => {
                    room_guard.broadcast_game_state();
                }
                _ => {
                    room_guard.broadcast_lobby_state();
                }
            }
        }

        // An absent host keeps a party seat for a long time; don't leave the
        // players who arrive meanwhile without anyone to start the game.
        if room_guard.party_id.is_some()
            && room_guard.phase == crate::room::RoomPhase::Lobby
            && !room_guard.players[room_guard.creator].connected
        {
            schedule_host_promotion(room.clone());
        }

        // Subscribe to broadcast channel
        room_guard.broadcast_tx.subscribe()
    };

    let mut broadcast_rx = broadcast_rx;
    let mut shutdown_rx = state.lobby.shutdown.subscribe();

    // A matchmade room starts once its last human seat connects.
    if accounts.is_some() {
        let state = state.clone();
        let room = room.clone();
        tokio::spawn(async move { crate::matchmaking::maybe_start(&state, &room).await });
    }

    // Main message loop: handle both incoming WS messages and broadcast messages
    loop {
        tokio::select! {
            // Server is restarting: flush queued messages, then close with 1012
            // so the client reconnects promptly to the new instance.
            true = async { shutdown_rx.wait_for(|s| *s).await.is_ok() } => {
                while let Ok((target_player, server_msg)) = broadcast_rx.try_recv() {
                    if target_player == player_index {
                        send_msg(&mut ws_tx, &server_msg, wire_format).await;
                    }
                }
                let _ = ws_tx
                    .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                        code: WS_CLOSE_SERVICE_RESTART,
                        reason: "Server restarting".into(),
                    })))
                    .await;
                break;
            }
            // Account revoked, suspended or its signing key removed: close 4401.
            event = async {
                match account_events.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                let (Some(accounts), Some(player)) = (accounts.as_ref(), account.as_ref()) else {
                    continue;
                };
                let close = match event {
                    Ok(envelope) => crate::accounts::should_close(
                        accounts.client().verifier(),
                        player,
                        Some(&envelope),
                    ),
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        crate::accounts::should_close(accounts.client().verifier(), player, None)
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        account_events = None;
                        false
                    }
                };
                if close {
                    let _ = ws_tx
                        .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                            code: game_accounts::auth::REVOKED_CLOSE_CODE,
                            reason: "Account session revoked".into(),
                        })))
                        .await;
                    break;
                }
            }
            // Incoming WebSocket message from client
            msg = ws_rx.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        wire_format = WireFormat::Json;
                        if !state.rate_limiter.check(
                            client_ip_addr,
                            "ws_message",
                            &crate::rate_limit::limits::WS_MESSAGE,
                        ) {
                            let _ = send_msg(
                                &mut ws_tx,
                                &ServerMessage::Error {
                                    code: "RateLimited".into(),
                                    message: "Too many messages".into(),
                                },
                                wire_format,
                            )
                            .await;
                            continue;
                        }
                        let response = handle_client_message(
                            &text,
                            &state,
                            &room,
                            &room_code,
                            player_index,
                        ).await;

                        if let Some(msg) = response {
                            send_msg(&mut ws_tx, &msg, wire_format).await;
                        }
                    }
                    Some(Ok(Message::Binary(data))) => {
                        wire_format = WireFormat::MessagePack;
                        if !state.rate_limiter.check(
                            client_ip_addr,
                            "ws_message",
                            &crate::rate_limit::limits::WS_MESSAGE,
                        ) {
                            let _ = send_msg(
                                &mut ws_tx,
                                &ServerMessage::Error {
                                    code: "RateLimited".into(),
                                    message: "Too many messages".into(),
                                },
                                wire_format,
                            )
                            .await;
                            continue;
                        }
                        let client_msg: ClientMessage = match rmp_serde::from_slice(&data) {
                            Ok(m) => m,
                            Err(e) => {
                                let err = ServerMessage::Error {
                                    code: "invalid_message".to_string(),
                                    message: format!("Failed to parse MessagePack message: {e}"),
                                };
                                send_msg(&mut ws_tx, &err, wire_format).await;
                                continue;
                            }
                        };
                        let response = handle_parsed_message(
                            client_msg,
                            &state,
                            &room,
                            &room_code,
                            player_index,
                        ).await;

                        if let Some(msg) = response {
                            send_msg(&mut ws_tx, &msg, wire_format).await;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        break;
                    }
                    _ => {}
                }
            }
            // Broadcast message for this player
            msg = broadcast_rx.recv() => {
                match msg {
                    Ok((target_player, server_msg)) => {
                        if target_player == player_index {
                            send_msg(&mut ws_tx, &server_msg, wire_format).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!("Player {player_index} lagged {n} messages");
                        // Update lag count in room
                        {
                            let mut room_guard = room.lock().await;
                            room_guard.increment_broadcast_lag(player_index);
                        }
                        // Send fresh state to catch up
                        let room_guard = room.lock().await;
                        if let Ok(state) = room_guard.get_player_state(player_index) {
                            let turn_deadline_secs = room_guard.turn_deadline_secs();
                            let round_ready = room_guard.get_round_ready().cloned();
                            let bots = room_guard.seat_bots();
                            let replay_ref = room_guard.replay_ref(player_index);
                            drop(room_guard);
                            send_msg(&mut ws_tx, &ServerMessage::GameState { state, turn_deadline_secs, round_ready, replay_ref, bots }, wire_format).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        break;
                    }
                }
            }
            // Per-player targeted message (pre-serialized bytes)
            msg = player_msg_rx.recv() => {
                match msg {
                    Some(data) => {
                        let send_result = match wire_format {
                            WireFormat::Json => {
                                match String::from_utf8(data) {
                                    Ok(text) => ws_tx.send(Message::Text(text.into())).await,
                                    Err(e) => {
                                        tracing::warn!(
                                            "Failed to send targeted JSON message to player {player_index}: invalid UTF-8: {e}"
                                        );
                                        continue;
                                    }
                                }
                            }
                            WireFormat::MessagePack => {
                                ws_tx.send(Message::Binary(data.into())).await
                            }
                        };
                        if send_result.is_err() {
                            break;
                        }
                    }
                    None => {
                        // Sender dropped — room is cleaning up
                        break;
                    }
                }
            }
        }
    }

    // Player disconnected
    {
        let mut room_guard = room.lock().await;
        if room_guard.is_seat_taken_over(player_index, &player_msg_rx) {
            // The seat is still connected, through the newer socket.
            drop(room_guard);
            let _ = ws_tx
                .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                    code: WS_CLOSE_REPLACED,
                    reason: "Opened somewhere else".into(),
                })))
                .await;
            return;
        }
        room_guard.players[player_index].connected = false;
        room_guard.players[player_index].disconnected_at = Some(std::time::Instant::now());
        room_guard.remove_player_tx(player_index);
        room_guard.touch();

        // Notify others
        for (i, slot) in room_guard.players.iter().enumerate() {
            if i != player_index && slot.connected {
                let _ = room_guard
                    .broadcast_tx
                    .send((i, ServerMessage::PlayerLeft { player_index }));
            }
        }

        // Schedule auto-promote host if the disconnected player was the host
        if player_index == room_guard.creator {
            schedule_host_promotion(room.clone());
        }

        // Schedule auto-kick or bot-conversion check for this player
        for delay in room_guard.disconnect_check_schedule() {
            schedule_disconnect_check(room.clone(), state.clone(), delay);
        }
    }

    tracing::info!("Player {player_index} disconnected from room {room_code}");
}

async fn handle_client_message(
    text: &str,
    state: &Arc<AppStateInner>,
    room: &SharedRoom,
    room_code: &str,
    player_index: usize,
) -> Option<ServerMessage> {
    let msg: ClientMessage = match serde_json::from_str(text) {
        Ok(m) => m,
        Err(e) => {
            return Some(ServerMessage::Error {
                code: "invalid_message".to_string(),
                message: format!("Failed to parse message: {e}"),
            });
        }
    };

    handle_parsed_message(msg, state, room, room_code, player_index).await
}

async fn handle_parsed_message(
    msg: ClientMessage,
    state: &Arc<AppStateInner>,
    room: &SharedRoom,
    room_code: &str,
    player_index: usize,
) -> Option<ServerMessage> {
    let host_or_config = matches!(
        msg,
        ClientMessage::ConfigureSlot { .. }
            | ClientMessage::SetRules { .. }
            | ClientMessage::SetNumPlayers { .. }
            | ClientMessage::KickPlayer { .. }
            | ClientMessage::BanPlayer { .. }
            | ClientMessage::StartGame
            | ClientMessage::PlayAgain
            | ClientMessage::ReturnToLobby
            | ClientMessage::SetTurnTimer { .. }
            | ClientMessage::SetDisconnectTimeout { .. }
            | ClientMessage::PromoteHost { .. }
    );
    if host_or_config && room.lock().await.matchmaking.is_some() {
        return Some(error_msg(ServerError::MatchmadeRoom));
    }
    match msg {
        ClientMessage::Ping => Some(ServerMessage::Pong),

        ClientMessage::RequestFullState => {
            let room_guard = room.lock().await;
            match room_guard.get_player_state(player_index) {
                Ok(state) => {
                    let turn_deadline_secs = room_guard.turn_deadline_secs();
                    let round_ready = room_guard.get_round_ready().cloned();
                    Some(ServerMessage::GameState {
                        state,
                        turn_deadline_secs,
                        round_ready,
                        replay_ref: room_guard.replay_ref(player_index),
                        bots: room_guard.seat_bots(),
                    })
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::ConfigureSlot { slot, player_type } => {
            let mut room_guard = room.lock().await;

            if player_index != room_guard.creator {
                return Some(error_msg(ServerError::NotHost));
            }

            match room_guard.configure_slot(slot, &player_type) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::SetRules { rules } => {
            let mut room_guard = room.lock().await;

            if player_index != room_guard.creator {
                return Some(error_msg(ServerError::NotHost));
            }

            match room_guard.set_rules(&rules) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::SetNumPlayers { num_players } => {
            let mut room_guard = room.lock().await;

            if player_index != room_guard.creator {
                return Some(error_msg(ServerError::NotHost));
            }

            match room_guard.set_num_players(num_players) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::KickPlayer { slot } => {
            let mut room_guard = room.lock().await;

            if player_index != room_guard.creator {
                return Some(error_msg(ServerError::NotHost));
            }

            match room_guard.kick_player(slot) {
                Ok(token) => {
                    // Clean up the kicked player's session
                    if let Some(t) = token {
                        state.lobby.sessions.remove(&t);
                    }
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::BanPlayer { slot } => {
            let mut room_guard = room.lock().await;

            if player_index != room_guard.creator {
                return Some(error_msg(ServerError::NotHost));
            }

            match room_guard.ban_player(slot) {
                Ok(token) => {
                    if let Some(t) = token {
                        state.lobby.sessions.remove(&t);
                    }
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::StartGame => {
            let mut room_guard = room.lock().await;

            if player_index != room_guard.creator {
                return Some(error_msg(ServerError::NotHost));
            }
            if let Err(e) = paused_check(&state.persistence) {
                return Some(error_msg(e));
            }

            snapshot_genetic(&mut room_guard);

            match room_guard.start_game() {
                Ok(()) => {
                    if let Err(e) = register_game_start(&mut room_guard, &state.persistence).await {
                        return Some(error_msg(e));
                    }
                    after_game_start(room_guard, state, room, room_code).await;
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::Action { action } => {
            if let Err(e) = paused_check(&state.persistence) {
                return Some(error_msg(e));
            }
            let mut room_guard = room.lock().await;

            // Capture timing before applying
            let elapsed_before = room_guard.elapsed_since_turn_start();

            if let Some(elapsed) = elapsed_before
                && elapsed < Duration::from_millis(100)
            {
                tracing::warn!(
                    room = %room_code,
                    player = player_index,
                    elapsed_ms = elapsed.as_millis(),
                    "suspiciously_fast_action"
                );
            }

            match room_guard.apply_action(player_index, action.clone()) {
                Ok(delta) => {
                    tracing::info!(
                        room = %room_code,
                        player = player_index,
                        action = ?action,
                        elapsed_since_turn_start_ms = elapsed_before.map(|d| d.as_millis()),
                        "action_applied"
                    );

                    if let Err(e) = commit_pending(&mut room_guard, &state.persistence).await {
                        return Some(error_msg(e));
                    }
                    room_guard.broadcast_action(player_index, &action, false, &delta);

                    // Check if game just ended
                    let game_over_data = if room_guard.phase == crate::room::RoomPhase::GameOver {
                        room_guard.game_id.map(|id| {
                            let history = room_guard.game.as_ref().map(|g| g.build_history());
                            let players = extract_player_data(&room_guard);
                            (id, history, players)
                        })
                    } else {
                        None
                    };

                    // Schedule bot turns if the next player is a bot
                    if room_guard.is_current_player_bot() {
                        drop(room_guard);
                        let room_clone = room.clone();
                        let persistence_clone = state.persistence.clone();
                        tokio::spawn(async move {
                            run_bot_turns_with_persistence(room_clone, Some(persistence_clone))
                                .await;
                        });
                    } else {
                        drop(room_guard);
                        schedule_turn_timeout_with_persistence(
                            room.clone(),
                            Some(state.persistence.clone()),
                        );
                    }

                    // Persist game completion in background
                    if let Some((game_id, history, players)) = game_over_data {
                        let persistence = state.persistence.clone();
                        tokio::spawn(async move {
                            persist_game_completion(
                                &persistence,
                                game_id,
                                history.as_ref(),
                                &players,
                            )
                            .await;
                        });
                    }

                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::SetReady { ready } => {
            let mut room_guard = room.lock().await;

            match room_guard.set_ready(player_index, ready) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::ReadyForNextRound | ClientMessage::ContinueRound => {
            handle_round_ready(player_index, state, room).await
        }

        ClientMessage::PlayAgain => {
            let mut room_guard = room.lock().await;

            if player_index != room_guard.creator {
                return Some(error_msg(ServerError::NotHost));
            }

            match room_guard.play_again() {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::ReturnToLobby => {
            let mut room_guard = room.lock().await;

            match room_guard.return_to_lobby() {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::SetTurnTimer { secs } => {
            let mut room_guard = room.lock().await;

            if player_index != room_guard.creator {
                return Some(error_msg(ServerError::NotHost));
            }

            match room_guard.set_turn_timer(secs) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::SetDisconnectTimeout { secs } => {
            let mut room_guard = room.lock().await;

            if player_index != room_guard.creator {
                return Some(error_msg(ServerError::NotHost));
            }

            match room_guard.set_disconnect_bot_timeout(secs) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }

        ClientMessage::PromoteHost { slot } => {
            let mut room_guard = room.lock().await;

            if player_index != room_guard.creator {
                return Some(error_msg(ServerError::NotHost));
            }

            match room_guard.promote_host(slot) {
                Ok(()) => {
                    room_guard.broadcast_lobby_state();
                    None
                }
                Err(e) => Some(error_msg(e)),
            }
        }
    }
}

/// Handle a player signaling readiness for the next round.
/// Shared by `ReadyForNextRound` and `ContinueRound` (backward compat).
async fn handle_round_ready(
    player_index: usize,
    state: &Arc<AppStateInner>,
    room: &SharedRoom,
) -> Option<ServerMessage> {
    if let Err(e) = paused_check(&state.persistence) {
        return Some(error_msg(e));
    }
    let mut room_guard = room.lock().await;

    match room_guard.set_round_ready(player_index) {
        Ok(all_ready) => {
            if all_ready {
                match room_guard.continue_round() {
                    Ok(()) => {
                        if let Err(e) = commit_pending(&mut room_guard, &state.persistence).await {
                            return Some(error_msg(e));
                        }
                        room_guard.broadcast_game_state();

                        if room_guard.is_current_player_bot() {
                            drop(room_guard);
                            let room_clone = room.clone();
                            let persistence_clone = state.persistence.clone();
                            tokio::spawn(async move {
                                run_bot_turns_with_persistence(room_clone, Some(persistence_clone))
                                    .await;
                            });
                        } else {
                            drop(room_guard);
                            schedule_turn_timeout_with_persistence(
                                room.clone(),
                                Some(state.persistence.clone()),
                            );
                        }

                        None
                    }
                    Err(e) => Some(error_msg(e)),
                }
            } else {
                // Not all ready yet — broadcast updated round_ready state
                room_guard.broadcast_game_state();
                None
            }
        }
        Err(e) => Some(error_msg(e)),
    }
}

async fn send_msg(tx: &mut SplitSink<WebSocket, Message>, msg: &ServerMessage, format: WireFormat) {
    let ws_msg = match format {
        WireFormat::Json => match serde_json::to_string(msg) {
            Ok(json) => Message::Text(json.into()),
            Err(_) => return,
        },
        WireFormat::MessagePack => match rmp_serde::to_vec_named(msg) {
            Ok(bytes) => Message::Binary(bytes.into()),
            Err(_) => return,
        },
    };
    let _ = tx.send(ws_msg).await;
}
