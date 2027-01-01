//! Writes a game down before anyone sees it: its start, each action, and its end.

use crate::error::ServerError;
use crate::messages::PlayerSlotType;
use crate::persistence::Persistence;
use crate::room::Room;

fn persist_error(e: crate::persistence::PersistenceError, fallback: &str) -> ServerError {
    match e {
        crate::persistence::PersistenceError::Paused(p) => ServerError::Paused(p.retry_after_ms),
        crate::persistence::PersistenceError::Draining => ServerError::Draining,
        _ => ServerError::InternalError(fallback.to_string()),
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

/// Persist a newly started game (in_progress state) with its players atomically.
pub(super) async fn persist_game_start(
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
pub(super) async fn persist_game_completion(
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
pub(super) fn extract_player_data(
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
