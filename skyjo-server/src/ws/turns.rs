//! What goes on without a message: bots, turn timers, and seats nobody came back to.

use std::sync::Arc;
use std::time::Duration;

use super::record::{
    commit_pending, extract_player_data, persist_game_completion, persist_game_start,
};
use crate::AppStateInner;
use crate::error::ServerError;
use crate::messages::{PlayerSlotType, ServerMessage};
use crate::persistence::Persistence;
use crate::room::{Room, SharedRoom};
use skyjo_core::genetic_nn;

/// Hand the host role to a connected player if the host stays away for 10 s.
pub(super) fn schedule_host_promotion(room: SharedRoom) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let mut room_guard = room.lock().await;
        if room_guard.auto_promote_host() {
            room_guard.broadcast_lobby_state();
        }
    });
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

/// Keep the Genetic bot's network with a game that has one, so that it plays on with the same one
/// after a restart. Older versions of it by name ("Genetic:Gen 50") are the same bot now.
pub fn snapshot_genetic(room: &mut Room) {
    let has_genetic = room.players.iter().any(|p| {
        matches!(&p.slot_type, PlayerSlotType::Bot { strategy } if strategy.starts_with("Genetic"))
    });
    if has_genetic {
        room.genetic_genome = Some(genetic_nn::network());
        room.genetic_games_trained = genetic_nn::NETWORK_GAMES_TRAINED;
        room.genetic_generation = genetic_nn::NETWORK_GENERATION;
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
