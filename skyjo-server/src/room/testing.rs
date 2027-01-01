//! Rooms for the tests of this module.

use skyjo_core::RandomStrategy;

use super::{Room, RoomPhase};

/// Create a basic 2-player room in Lobby phase.
pub(super) fn test_room() -> Room {
    Room::new("TEST1".to_string(), "Alice".to_string(), 2, None, 0, 0)
}

/// Create a room with all slots filled (1 human creator + 1 bot).
pub(super) fn filled_room() -> Room {
    let mut room = test_room();
    room.configure_slot(1, "Bot:Random").unwrap();
    room
}

/// Create a room in InGame phase (2 players: human + bot).
/// Note: Uses a non-deterministic seed via Room::start_game().
/// This is acceptable because bot strategies always produce valid moves
/// regardless of board state, and the tests verify state transitions
/// rather than specific game outcomes.
pub(super) fn ingame_room() -> Room {
    let mut room = filled_room();
    room.start_game().unwrap();
    room
}

// ========================================================================
// Helpers
// ========================================================================

/// Play bot+human turns using RandomStrategy logic until the round ends
/// (either round-over needing continue, or game-over).
pub(super) fn play_until_round_over(room: &mut Room) {
    let random_strategy = RandomStrategy;
    for _ in 0..1000 {
        if room.phase != RoomPhase::InGame {
            return;
        }
        {
            let game = match room.game.as_ref() {
                Some(g) => g,
                None => return,
            };
            let action_needed = game.get_action_needed();
            match action_needed {
                skyjo_core::ActionNeeded::GameOver { .. }
                | skyjo_core::ActionNeeded::RoundOver { .. } => return,
                _ => {}
            }
        }
        if room.is_current_player_bot() {
            room.apply_bot_action().unwrap();
        } else {
            let game = room.game.as_mut().unwrap();
            let current = game.current_player_index().unwrap();
            let action = game.get_bot_action(&random_strategy).unwrap();
            room.apply_action(current, action).unwrap();
        }
    }
}

/// Play until the game is fully over (GameOver phase).
/// Panics if the game doesn't reach GameOver within 10000 iterations.
pub(super) fn play_until_game_over(room: &mut Room) {
    let random_strategy = RandomStrategy;
    for i in 0..10000 {
        if room.phase == RoomPhase::GameOver {
            return;
        }
        {
            let game = match room.game.as_ref() {
                Some(g) => g,
                None => return,
            };
            let action_needed = game.get_action_needed();
            match action_needed {
                skyjo_core::ActionNeeded::GameOver { .. } => return,
                skyjo_core::ActionNeeded::RoundOver { .. } => {
                    // Need to drop the borrow before calling continue_round
                }
                _ => {}
            }
            // Check if we need to continue round (re-check after drop)
        }
        // Re-check for RoundOver outside the borrow
        {
            let is_round_over = room.game.as_ref().is_some_and(|g| {
                matches!(
                    g.get_action_needed(),
                    skyjo_core::ActionNeeded::RoundOver { .. }
                )
            });
            if is_round_over {
                room.continue_round().unwrap();
                continue;
            }
        }
        if room.is_current_player_bot() {
            room.apply_bot_action().unwrap();
        } else {
            let game = room.game.as_mut().unwrap();
            let current = game.current_player_index().unwrap();
            let action = game.get_bot_action(&random_strategy).unwrap();
            room.apply_action(current, action).unwrap();
        }
        if i == 9999 {
            panic!("play_until_game_over: game did not reach GameOver within 10000 iterations");
        }
    }
}
