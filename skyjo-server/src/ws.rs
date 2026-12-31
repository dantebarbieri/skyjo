use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures::stream::SplitSink;
use futures::{SinkExt, StreamExt};
use tokio::sync::broadcast;

use std::sync::Arc;

use crate::AppStateInner;
use crate::error::ServerError;
use crate::messages::{ClientMessage, PlayerSlotType, ServerMessage, WireFormat};
use crate::persistence::Persistence;
use crate::room::{Room, SharedRoom};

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

fn persist_error(e: crate::persistence::PersistenceError, fallback: &str) -> ServerError {
    match e {
        crate::persistence::PersistenceError::Paused(p) => ServerError::Paused(p.retry_after_ms),
        crate::persistence::PersistenceError::Draining => ServerError::Draining,
        _ => ServerError::InternalError(fallback.to_string()),
    }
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

/// Hand the host role to a connected player if the host stays away for 10 s.
fn schedule_host_promotion(room: SharedRoom) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let mut room_guard = room.lock().await;
        if room_guard.auto_promote_host() {
            room_guard.broadcast_lobby_state();
        }
    });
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

            snapshot_genetic(&mut room_guard, state).await;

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

/// Rated games (§9.3): a seat whose grace has run out forfeits through the
/// ledger, then the default bot plays it out so the others can finish. The
/// player stays the rated participant and is ranked below every non-leaver.
/// While penalties aren't allowed (accounts unhealthy) nothing is forfeited
/// and the grace restarts in full.
async fn rated_takeovers(
    room: &mut crate::room::Room,
    shared: &SharedRoom,
    state: &Arc<AppStateInner>,
) -> Vec<usize> {
    let due = room.disconnected_past_grace();
    if due.is_empty() {
        return due;
    }
    let accounts = state.persistence.accounts().cloned();
    let (Some(accounts), Some(local_ref)) = (accounts, room.game_id) else {
        return Vec::new();
    };
    if !accounts.client().penalties_allowed() {
        for &slot in &due {
            room.restart_disconnect_grace(slot);
            schedule_disconnect_check(shared.clone(), state.clone(), room.disconnect_grace(slot));
        }
        return Vec::new();
    }
    let now = game_accounts::client::unix_now();
    let mut converted = Vec::new();
    for slot in due {
        match state.persistence.record_forfeit(local_ref, slot, now).await {
            Ok(()) => {
                room.convert_seat_to_bot(slot, crate::room::RATED_TAKEOVER_STRATEGY);
                converted.push(slot);
            }
            Err(e) => {
                tracing::warn!(%local_ref, slot, "rated forfeit not recorded, retrying: {e}");
                schedule_disconnect_check(shared.clone(), state.clone(), Duration::from_secs(10));
            }
        }
    }
    converted
}

/// After `delay`, convert players disconnected for longer than the room's
/// disconnect timeout to bots (in game) or kick them (lobby / game over).
/// Skipped while the store is quiesced; release reschedules it.
pub fn schedule_disconnect_check(
    room_clone: SharedRoom,
    state_ref: Arc<AppStateInner>,
    delay: Duration,
) {
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        if state_ref.persistence.gate().is_paused() {
            return;
        }
        let mut room_guard = room_clone.lock().await;
        let timeout = room_guard.effective_disconnect_bot_timeout();
        match room_guard.phase {
            crate::room::RoomPhase::InGame => {
                // Convert disconnected players to bots instead of kicking
                let converted = if room_guard.is_rated() {
                    rated_takeovers(&mut room_guard, &room_clone, &state_ref).await
                } else {
                    room_guard.convert_disconnected_to_bots(timeout)
                };
                for &slot in &converted {
                    let name = room_guard.players[slot].name.clone();
                    // Broadcast conversion notification to all connected players
                    for (i, p) in room_guard.players.iter().enumerate() {
                        if p.connected {
                            let _ = room_guard.broadcast_tx.send((
                                i,
                                ServerMessage::PlayerConvertedToBot {
                                    slot,
                                    name: name.clone(),
                                },
                            ));
                        }
                    }
                }
                if !converted.is_empty() {
                    room_guard.broadcast_game_state();
                    // If it's now a bot's turn, run bot turns
                    if room_guard.is_current_player_bot() {
                        drop(room_guard);
                        let room_clone2 = room_clone.clone();
                        let persistence = state_ref.persistence.clone();
                        tokio::spawn(async move {
                            run_bot_turns_with_persistence(room_clone2, Some(persistence)).await;
                        });
                    }
                }
            }
            _ => {
                // A matchmade lobby keeps its reserved seats until its deadline.
                if room_guard.phase == crate::room::RoomPhase::Lobby
                    && room_guard.matchmaking.is_some()
                {
                    return;
                }
                // In Lobby or GameOver, kick as before
                let timeout = room_guard.idle_seat_timeout();
                let kicked = room_guard.auto_kick_disconnected(timeout);
                for (_, token) in &kicked {
                    if let Some(t) = token {
                        state_ref.lobby.sessions.remove(t);
                    }
                }
                if !kicked.is_empty() {
                    room_guard.broadcast_lobby_state();
                }
            }
        }
    });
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

/// Schedule a turn timeout check, with optional persistence for game-over handling.
///
/// Sleeps for the current turn's remaining time, so a rescheduled check (after
/// a quiesce release) fires when the credited deadline passes. While the store
/// is quiesced the check does nothing; release reschedules it.
pub fn schedule_turn_timeout_with_persistence(room: SharedRoom, persistence: Option<Persistence>) {
    tokio::spawn(async move {
        let remaining_secs = {
            let room_guard = room.lock().await;
            match room_guard.turn_deadline_secs() {
                Some(s) => s,
                None => return,
            }
        };

        // Sleep for the remaining time + 1s buffer for timing jitter
        tokio::time::sleep(Duration::from_secs(remaining_secs + 1)).await;

        if persistence.as_ref().is_some_and(|p| p.gate().is_paused()) {
            return;
        }

        let mut room_guard = room.lock().await;

        // Check and apply timeout
        match room_guard.check_turn_timeout() {
            Ok(Some((player, action, delta))) => {
                if let Some(p) = &persistence
                    && let Err(e) = commit_pending(&mut room_guard, p).await
                {
                    if matches!(e, ServerError::Paused(_)) {
                        // Quiesced mid-check; release reschedules the timeout.
                        return;
                    }
                    // Rolled back; try the timeout again shortly.
                    drop(room_guard);
                    schedule_turn_timeout_with_persistence(room.clone(), persistence.clone());
                    return;
                }
                room_guard.broadcast_timeout_action(player, &action, &delta);

                // Check if the timeout action ended the game
                let game_over_data = if room_guard.phase == crate::room::RoomPhase::GameOver {
                    room_guard.game_id.map(|id| {
                        let history = room_guard.game.as_ref().map(|g| g.build_history());
                        let players = extract_player_data(&room_guard);
                        (id, history, players)
                    })
                } else {
                    None
                };

                // If the next player is a bot, run bot turns
                if room_guard.is_current_player_bot() {
                    drop(room_guard);
                    let room_clone = room.clone();
                    let p = persistence.clone();
                    tokio::spawn(async move {
                        run_bot_turns_with_persistence(room_clone, p).await;
                    });
                } else {
                    // Schedule next timeout for the next human player
                    drop(room_guard);
                    schedule_turn_timeout_with_persistence(room.clone(), persistence.clone());
                }

                // Persist game completion if it ended
                if let Some((game_id, history, players)) = game_over_data
                    && let Some(persistence) = &persistence
                {
                    let persistence = persistence.clone();
                    tokio::spawn(async move {
                        persist_game_completion(&persistence, game_id, history.as_ref(), &players)
                            .await;
                    });
                }
            }
            Ok(None) => {
                // No timeout — turn was already completed or timer not active
            }
            Err(e) => {
                tracing::error!("Turn timeout check failed: {e}");
            }
        }
    });
}

/// Run consecutive bot turns, optionally persisting game-over.
pub async fn run_bot_turns_with_persistence(room: SharedRoom, persistence: Option<Persistence>) {
    loop {
        // Delay for natural pacing
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Some(p) = &persistence {
            p.gate().wait_unpaused().await;
        }

        let mut room_guard = room.lock().await;

        if !room_guard.is_current_player_bot() {
            // Human player's turn — schedule timeout
            drop(room_guard);
            schedule_turn_timeout_with_persistence(room.clone(), persistence.clone());
            break;
        }

        match room_guard.apply_bot_action() {
            Ok((bot_player, action, delta)) => {
                if let Some(p) = &persistence
                    && let Err(e) = commit_pending(&mut room_guard, p).await
                {
                    // Rolled back; the next loop iteration retries the turn
                    // (after the quiesce lifts, if that was the cause).
                    drop(room_guard);
                    if !matches!(e, ServerError::Paused(_)) {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    continue;
                }
                room_guard.broadcast_action(bot_player, &action, true, &delta);

                // Check if game just ended
                if room_guard.phase == crate::room::RoomPhase::GameOver {
                    if let (Some(persistence), Some(game_id)) = (&persistence, room_guard.game_id) {
                        let history = room_guard.game.as_ref().map(|g| g.build_history());
                        let players = extract_player_data(&room_guard);
                        let persistence = persistence.clone();
                        drop(room_guard);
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
                    break;
                }
            }
            Err(e) => {
                tracing::error!("Bot action failed: {e}");
                break;
            }
        }
    }
}

/// Commit the room's not-yet-durable actions (and, at game end, the replay
/// bundle) before anything about them is broadcast. On failure the actions are
/// rolled back so clients never see state that would be lost in a restart.
pub async fn commit_pending(room: &mut Room, persistence: &Persistence) -> Result<(), ServerError> {
    let Some(local_ref) = room.game_id else {
        return Ok(());
    };
    let pending = room.uncommitted_actions().to_vec();
    if pending.is_empty() {
        return Ok(());
    }

    let bundle = if room.phase == crate::room::RoomPhase::GameOver {
        room.game_record.as_ref().and_then(|(seats, config)| {
            match crate::resume::build_replay_bundle(
                config,
                seats,
                skyjo_core::RULES_REV,
                &room.action_log,
            )
            .map_err(|e| e.to_string())
            .and_then(|b| crate::resume::encode_bundle(&b).map_err(|e| e.to_string()))
            {
                Ok(bytes) => Some(bytes),
                Err(e) => {
                    tracing::error!(%local_ref, "failed to build replay bundle: {e}");
                    None
                }
            }
        })
    } else {
        None
    };

    let game_over = room.phase == crate::room::RoomPhase::GameOver;
    let history = match (&room.game_record, persistence.accounts()) {
        (Some((seats, _)), Some(_)) if game_over => {
            crate::accounts::history_eligible(seats, room.action_log.iter().map(|a| a.actor_seat))
        }
        _ => false,
    };
    let result = if (bundle.is_some() && room.ledger_open) || history {
        let (final_scores, rounds) = match room.game.as_ref() {
            Some(g) => match g.get_action_needed() {
                skyjo_core::ActionNeeded::GameOver { final_scores, .. } => {
                    (final_scores, g.build_history().rounds.len())
                }
                _ => (Vec::new(), 0),
            },
            None => (Vec::new(), 0),
        };
        persistence
            .commit_game_actions_with_result(
                local_ref,
                &pending,
                crate::persistence::FinalCommit {
                    bundle: bundle.as_deref(),
                    final_scores: &final_scores,
                    rounds,
                    moves: room.action_log.len() as u64,
                    ledger: room.ledger_open,
                    history: room
                        .game_record
                        .as_ref()
                        .filter(|_| history)
                        .map(|(s, c)| (s.as_slice(), c)),
                },
            )
            .await
    } else {
        persistence
            .commit_game_actions(local_ref, &pending, bundle.as_deref())
            .await
    };

    match result {
        Ok(()) => {
            room.mark_committed();
            Ok(())
        }
        Err(e) => {
            if matches!(e, crate::persistence::PersistenceError::Paused(_)) {
                tracing::info!(%local_ref, "store quiesced; action rolled back for retry");
            } else {
                tracing::error!(%local_ref, "failed to commit game actions: {e}");
            }
            if let Err(re) = room.rollback_uncommitted() {
                tracing::error!(%local_ref, "rollback after failed commit failed: {re}");
            }
            Err(persist_error(
                e,
                "Could not save the action; please try again",
            ))
        }
    }
}

/// Snapshot the genetic genome into the room if any bot uses a Genetic strategy.
pub async fn snapshot_genetic(room_guard: &mut Room, state: &Arc<AppStateInner>) {
    let has_genetic = room_guard.players.iter().any(|p| {
        matches!(&p.slot_type, PlayerSlotType::Bot { strategy } if strategy.starts_with("Genetic"))
    });
    if !has_genetic {
        return;
    }
    let genetic = state.genetic.lock().await;
    // "Genetic" (latest) uses the best genome; "Genetic:<name>" a saved one.
    room_guard.genetic_genome = Some(genetic.best_genome.clone());
    room_guard.genetic_games_trained = genetic.total_games_trained;
    room_guard.genetic_generation = genetic.generation;

    let saved_name: Option<String> = room_guard.players.iter().find_map(|p| {
        if let PlayerSlotType::Bot { strategy } = &p.slot_type {
            strategy.strip_prefix("Genetic:").map(|s| s.to_string())
        } else {
            None
        }
    });
    if let Some(name) = saved_name
        && let Some((genome, games)) = genetic.get_saved_genome(&name)
    {
        room_guard.genetic_genome = Some(genome);
        room_guard.genetic_games_trained = games;
    }
}

/// After a registered start: broadcast, kick off the first turn and persist
/// the game's stats record in the background.
pub async fn after_game_start(
    room_guard: tokio::sync::MutexGuard<'_, Room>,
    state: &Arc<AppStateInner>,
    room: &SharedRoom,
    room_code: &str,
) {
    room_guard.broadcast_game_state();

    // A party player who was already absent gets the in-game grace from here.
    if room_guard.party_id.is_some()
        && room_guard
            .players
            .iter()
            .any(|p| p.disconnected_at.is_some())
    {
        let delay = room_guard.effective_disconnect_bot_timeout();
        schedule_disconnect_check(room.clone(), state.clone(), delay);
    }

    let game_id = room_guard.game_id;
    let game_seed = room_guard.game_seed;
    let rules_name = room_guard.rules_name.clone();
    let room_code_owned = room_code.to_string();
    let players = extract_player_data(&room_guard);
    let seat_accounts: Vec<(usize, uuid::Uuid)> = room_guard
        .game_record
        .as_ref()
        .map(|(seats, _)| {
            seats
                .iter()
                .filter_map(|s| s.account_id.map(|a| (s.seat, a)))
                .collect()
        })
        .unwrap_or_default();

    if room_guard.is_current_player_bot() {
        drop(room_guard);
        let room_clone = room.clone();
        let persistence_clone = state.persistence.clone();
        tokio::spawn(async move {
            run_bot_turns_with_persistence(room_clone, Some(persistence_clone)).await;
        });
    } else {
        drop(room_guard);
        schedule_turn_timeout_with_persistence(room.clone(), Some(state.persistence.clone()));
    }

    if let (Some(gid), Some(seed)) = (game_id, game_seed) {
        let persistence = state.persistence.clone();
        tokio::spawn(async move {
            persist_game_start(
                &persistence,
                gid,
                &room_code_owned,
                &rules_name,
                seed,
                &players,
            )
            .await;
            if !seat_accounts.is_empty()
                && let Err(e) = persistence
                    .set_game_player_accounts(gid, &seat_accounts)
                    .await
            {
                tracing::error!(game_id = %gid, "Failed to bind player accounts: {e}");
            }
        });
    }
}

/// Register a freshly started game's durable record. On failure the start is undone.
pub async fn register_game_start(
    room: &mut Room,
    persistence: &Persistence,
) -> Result<(), ServerError> {
    let (Some(local_ref), Some(_)) = (room.game_id, room.game_record.as_ref()) else {
        return Ok(());
    };
    let mut open = None;
    if let Some(accounts) = persistence.accounts() {
        // Bots play under their profiled bot accounts (design §8.2).
        let bot_strategies: Vec<(usize, String)> = room
            .game_record
            .as_ref()
            .map(|(seats, _)| {
                seats
                    .iter()
                    .filter_map(|s| match &s.slot_type {
                        PlayerSlotType::Bot { strategy } if s.account_id.is_none() => {
                            Some((s.seat, strategy.clone()))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (seat, strategy) in bot_strategies {
            let account = accounts.bot_account(&strategy).await;
            if let Some((seats, _)) = room.game_record.as_mut() {
                seats[seat].account_id = account;
            }
        }
        if let Some((seats, config)) = room.game_record.as_ref() {
            open = crate::accounts::build_open(local_ref, &room.code, seats, config);
        }
    }
    let (seats, config) = room
        .game_record
        .as_ref()
        .expect("checked above that the game record exists");
    let opened = open.is_some();
    let result = match open {
        Some(open) => {
            persistence
                .create_game_room_with_ledger(local_ref, &room.code, seats, config, open)
                .await
        }
        None => {
            persistence
                .create_game_room(local_ref, &room.code, seats, config)
                .await
        }
    };
    if let Err(e) = result {
        tracing::error!(%local_ref, "failed to register game start: {e}");
        room.abort_start();
        return Err(persist_error(
            e,
            "Could not start the game; please try again",
        ));
    }
    room.ledger_open = opened;
    Ok(())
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

/// Persist a newly started game (in_progress state) with its players atomically.
async fn persist_game_start(
    persistence: &Persistence,
    game_id: uuid::Uuid,
    room_code: &str,
    rules_name: &str,
    seed: u64,
    players: &[(usize, String, Option<uuid::Uuid>, Option<String>)],
) {
    let player_refs: Vec<(usize, &str, Option<uuid::Uuid>, Option<&str>)> = players
        .iter()
        .map(|(idx, name, user_id, strategy)| (*idx, name.as_str(), *user_id, strategy.as_deref()))
        .collect();

    if let Err(e) = persistence
        .save_game_with_players(
            game_id,
            room_code,
            rules_name,
            Some(seed as i64),
            &player_refs,
        )
        .await
    {
        tracing::error!(game_id = %game_id, "Failed to persist game start: {e}");
    }
}

/// Save full game history and mark as completed.
async fn persist_game_completion(
    persistence: &Persistence,
    game_id: uuid::Uuid,
    history: Option<&skyjo_core::GameHistory>,
    _players: &[(usize, String, Option<uuid::Uuid>, Option<String>)],
) {
    if let Some(history) = history {
        // Only mark as completed if history save succeeds
        match persistence
            .save_game_history(game_id, &history.rules_name, history)
            .await
        {
            Ok(()) => {
                if let Err(e) = persistence.update_game_state(game_id, "completed").await {
                    tracing::error!(game_id = %game_id, "Failed to mark game as completed: {e}");
                }
            }
            Err(e) => {
                tracing::error!(game_id = %game_id, "Failed to persist game history: {e}");
                // Don't mark as completed — game stays in_progress for retry
            }
        }
    } else {
        // No history available — game had no rounds; leave as in_progress for investigation
        tracing::warn!(game_id = %game_id, "persist_game_completion called with no history — leaving as in_progress");
    }
}

/// Extract player data from a room for persistence.
fn extract_player_data(
    room: &crate::room::Room,
) -> Vec<(usize, String, Option<uuid::Uuid>, Option<String>)> {
    room.players
        .iter()
        .enumerate()
        .take(room.num_players)
        .filter(|(_, p)| p.slot_type != PlayerSlotType::Empty)
        .map(|(idx, p)| {
            let strategy = match &p.slot_type {
                PlayerSlotType::Bot { strategy } => Some(strategy.clone()),
                _ => None,
            };
            (idx, p.name.clone(), p.user_id, strategy)
        })
        .collect()
}
