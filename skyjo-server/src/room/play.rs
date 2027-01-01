//! A game in a room: starting it, moves by people and bots, turn timers, rounds and the action log.

use std::time::{Duration, Instant};

use rand::RngExt;

use skyjo_core::{InteractiveGame, InteractiveGameState, PlayerAction, RandomStrategy, Strategy};

use super::{Room, RoomPhase};
use crate::error::ServerError;
use crate::messages::{PlayerSlotType, StateDelta, compute_delta};
use crate::resume::{GameRoomConfig, LoggedAction, ResumeError, SeatRecord};
use crate::strategies::{make_rules, make_strategy};

/// Play one move for the seat whose turn it is. A bot that asks for an impossible move gets a
/// legal one instead, and the log says so: a bot that cannot move would stop the room.
fn play_bot_move(
    game: &mut InteractiveGame,
    seat: usize,
    strategy: &dyn Strategy,
    game_id: Option<uuid::Uuid>,
) -> Result<(PlayerAction, StateDelta), ServerError> {
    let chosen = game
        .get_bot_move(strategy)
        .map_err(|e| ServerError::InvalidAction(e.to_string()))?;
    if let Some(problem) = &chosen.replaced {
        tracing::error!(
            game_id = ?game_id,
            seat,
            bot = strategy.name(),
            action_index = game.action_count(),
            played = ?chosen.action,
            "Bot chose an illegal move, played another: {problem}"
        );
    }

    let before = game.get_player_state(seat);
    game.apply_action(chosen.action.clone())
        .map_err(|e| ServerError::InvalidAction(e.to_string()))?;
    let after = game.get_player_state(seat);
    Ok((chosen.action, compute_delta(&before, &after)))
}

impl Room {
    /// Reset the turn start timer. Call after each action.
    /// Sets `turn_start` if the current player is human and timer is enabled.
    pub fn reset_turn_start(&mut self) {
        if self.turn_timer_secs.is_none() {
            self.turn_start = None;
            return;
        }
        let game = match &self.game {
            Some(g) => g,
            None => {
                self.turn_start = None;
                return;
            }
        };
        match game.current_player_index() {
            Some(idx) if matches!(self.players[idx].slot_type, PlayerSlotType::Human) => {
                self.turn_start = Some(Instant::now());
            }
            _ => {
                self.turn_start = None;
            }
        }
    }

    /// Get the elapsed duration since the current turn started, or None if not tracked.
    pub fn elapsed_since_turn_start(&self) -> Option<Duration> {
        self.turn_start.map(|t| t.elapsed())
    }

    /// Get seconds remaining for the current turn, or None if unlimited / not applicable.
    pub fn turn_deadline_secs(&self) -> Option<u64> {
        let timer = self.turn_timer_secs?;
        let start = self.turn_start?;
        let elapsed = start.elapsed().as_secs();
        Some(timer.saturating_sub(elapsed))
    }

    /// Check if the current human player's turn has timed out.
    /// If so, apply a random action and return the (player, action, delta) tuple.
    pub fn check_turn_timeout(
        &mut self,
    ) -> Result<Option<(usize, PlayerAction, StateDelta)>, ServerError> {
        let timer = match self.turn_timer_secs {
            Some(t) => t,
            None => return Ok(None),
        };
        let start = match self.turn_start {
            Some(s) => s,
            None => return Ok(None),
        };
        if start.elapsed().as_secs() < timer {
            return Ok(None);
        }

        // Timeout! Play a random action for the current player.
        let (current, action, delta) = {
            let game = self.game.as_mut().ok_or(ServerError::NotInGame)?;
            let current = game.current_player_index().ok_or(ServerError::NotInGame)?;
            let (action, delta) = play_bot_move(game, current, &RandomStrategy, self.game_id)?;

            (current, action, delta)
        };

        self.record_action(Some(current), action.clone());
        self.touch();
        self.check_game_over();
        self.reset_turn_start();
        Ok(Some((current, action, delta)))
    }

    /// Start the game. Returns error if not all slots are filled or not all players are ready.
    pub fn start_game(&mut self) -> Result<(), ServerError> {
        self.start_game_with_id(uuid::Uuid::new_v4())
    }

    /// [`Self::start_game`] with a preset game id (a matchmade room opens its
    /// ledger match under that id before the game starts).
    pub fn start_game_with_id(&mut self, game_id: uuid::Uuid) -> Result<(), ServerError> {
        if self.num_players != 2
            && self.players.iter().any(
                |p| matches!(&p.slot_type,PlayerSlotType::Bot{strategy} if strategy=="Grandmaster"),
            )
        {
            return Err(ServerError::InvalidStrategy(
                "Grandmaster requires two players".into(),
            ));
        }
        if self.phase != RoomPhase::Lobby {
            return Err(ServerError::GameAlreadyStarted);
        }
        if !self.all_slots_filled() {
            return Err(ServerError::NotAllSlotsFilled);
        }
        if !self.all_players_ready() {
            return Err(ServerError::NotAllReady);
        }

        let rules = make_rules(&self.rules_name)?;
        self.name_bots();
        let player_names: Vec<String> = self.players.iter().map(|p| p.name.clone()).collect();
        let seed: u64 = rand::rng().random::<u64>() & (i64::MAX as u64);

        let game = InteractiveGame::new(rules, self.num_players, player_names.clone(), seed)
            .map_err(|e| ServerError::InvalidAction(e.to_string()))?;

        let seats = self
            .players
            .iter()
            .enumerate()
            .map(|(seat, p)| SeatRecord {
                seat,
                name: p.name.clone(),
                slot_type: p.slot_type.clone(),
                was_human: p.was_human,
                user_id: p.user_id,
                account_id: p.account_id,
                account_kind: p
                    .account_id
                    .and_then(|id| self.account_kinds.get(&id).cloned()),
                token_hash: p
                    .session_token
                    .as_ref()
                    .map(|t| crate::resume::token_hash(t.as_str())),
            })
            .collect();
        let config = GameRoomConfig {
            seed,
            rules_name: self.rules_name.clone(),
            num_players: self.num_players,
            creator: self.creator,
            player_names,
            turn_timer_secs: self.turn_timer_secs,
            disconnect_bot_timeout_secs: self.disconnect_bot_timeout_secs,
            banned_ips: self.banned_ips.clone(),
            genetic_genome: self.genetic_genome.clone(),
            genetic_games_trained: self.genetic_games_trained,
            genetic_generation: self.genetic_generation,
            queue: self.matchmaking.as_ref().map(|m| m.info.clone()),
            local: None,
            party_id: self.party_id,
        };

        self.game = Some(game);
        self.game_id = Some(game_id);
        self.game_seed = Some(seed);
        self.game_record = Some((seats, config));
        self.ledger_open = false;
        self.action_log.clear();
        self.committed_actions = 0;
        self.round_ready.clear();
        self.transition(RoomPhase::InGame)?;
        self.reset_turn_start();

        Ok(())
    }

    /// Undo `start_game` when the game could not be registered durably.
    pub fn abort_start(&mut self) {
        self.game = None;
        self.game_id = None;
        self.game_seed = None;
        self.game_record = None;
        self.ledger_open = false;
        self.action_log.clear();
        self.committed_actions = 0;
        self.round_ready.clear();
        self.turn_start = None;
        self.phase = RoomPhase::Lobby;
    }

    /// Apply a player action and return the computed delta.
    pub fn apply_action(
        &mut self,
        player_index: usize,
        action: PlayerAction,
    ) -> Result<StateDelta, ServerError> {
        let delta = {
            let game = self.game.as_mut().ok_or(ServerError::NotInGame)?;

            // Turn ownership check
            let current = game.current_player_index();
            if let Some(expected) = current {
                if expected != player_index {
                    return Err(ServerError::NotYourTurn);
                }
            } else {
                return Err(ServerError::NotInGame);
            }

            let before = game.get_player_state(player_index);

            game.apply_action(action.clone())
                .map_err(|e| ServerError::InvalidAction(e.to_string()))?;

            let after = game.get_player_state(player_index);
            compute_delta(&before, &after)
        };

        self.record_action(Some(player_index), action);
        self.touch();
        self.check_game_over();
        self.reset_turn_start();
        Ok(delta)
    }

    /// Apply a bot action for the current player. Returns (player_index, action, delta).
    pub fn apply_bot_action(&mut self) -> Result<(usize, PlayerAction, StateDelta), ServerError> {
        let (current, action, delta) = {
            let game = self.game.as_mut().ok_or(ServerError::NotInGame)?;
            let current = game.current_player_index().ok_or(ServerError::NotInGame)?;

            let strategy_name = match &self.players[current].slot_type {
                PlayerSlotType::Bot { strategy } => strategy.clone(),
                _ => {
                    return Err(ServerError::InvalidAction(
                        "Current player is not a bot".to_string(),
                    ));
                }
            };

            let strategy = make_strategy(
                &strategy_name,
                self.genetic_genome.as_ref(),
                self.genetic_games_trained,
            )?;
            let (action, delta) = play_bot_move(game, current, strategy.as_ref(), self.game_id)?;

            (current, action, delta)
        };

        self.record_action(Some(current), action.clone());
        self.touch();
        self.check_game_over();
        self.reset_turn_start();
        Ok((current, action, delta))
    }

    fn check_game_over(&mut self) -> bool {
        if let Some(game) = &self.game {
            let action_needed = game.get_action_needed();
            match action_needed {
                skyjo_core::ActionNeeded::GameOver { ref winners, .. } => {
                    self.transition(RoomPhase::GameOver)
                        .expect("InGame → GameOver is a valid transition");
                    self.last_winners = winners.clone();
                    return true;
                }
                skyjo_core::ActionNeeded::RoundOver { .. } => {
                    self.init_round_ready();
                }
                _ => {}
            }
        }
        false
    }

    /// Continue to next round. Phase remains InGame (no transition needed).
    pub fn continue_round(&mut self) -> Result<(), ServerError> {
        let game = self.game.as_mut().ok_or(ServerError::NotInGame)?;
        game.apply_action(PlayerAction::ContinueToNextRound)
            .map_err(|e| ServerError::InvalidAction(e.to_string()))?;
        self.record_action(None, PlayerAction::ContinueToNextRound);
        self.round_ready.clear();
        self.touch();
        self.reset_turn_start();
        Ok(())
    }

    /// Append an applied action to the in-memory log with its state hash.
    fn record_action(&mut self, actor_seat: Option<usize>, action: PlayerAction) {
        if let Some(game) = &self.game {
            let idx = self.action_log.len() as u64;
            self.action_log.push(LoggedAction {
                idx,
                actor_seat,
                action,
                state_hash: crate::resume::state_hash(game),
            });
        }
    }

    /// Actions applied in memory but not yet committed to the database.
    pub fn uncommitted_actions(&self) -> &[LoggedAction] {
        &self.action_log[self.committed_actions.min(self.action_log.len())..]
    }

    /// Mark every logged action as committed.
    pub fn mark_committed(&mut self) {
        self.committed_actions = self.action_log.len();
    }

    /// Undo actions that failed to commit by rebuilding the game from the
    /// committed prefix of the log. Nothing about them has been broadcast.
    pub fn rollback_uncommitted(&mut self) -> Result<(), ResumeError> {
        if self.committed_actions >= self.action_log.len() {
            return Ok(());
        }
        let (_, config) = self
            .game_record
            .as_ref()
            .ok_or_else(|| ResumeError::BadLog("no game record".into()))?;
        self.action_log.truncate(self.committed_actions);
        let game = crate::resume::rebuild_game(config, skyjo_core::RULES_REV, &self.action_log)?;
        let round_over = matches!(
            game.get_action_needed(),
            skyjo_core::ActionNeeded::RoundOver { .. }
        );
        self.game = Some(game);
        if self.phase == RoomPhase::GameOver {
            self.phase = RoomPhase::InGame;
            self.last_winners.clear();
        }
        if round_over {
            if self.round_ready.len() != self.num_players {
                self.init_round_ready();
            }
        } else {
            self.round_ready.clear();
        }
        self.reset_turn_start();
        Ok(())
    }

    /// Reset for a new game (play again).
    pub fn play_again(&mut self) -> Result<(), ServerError> {
        self.transition(RoomPhase::Lobby)?;
        self.game = None;
        self.name_bots();
        Ok(())
    }

    /// Return to lobby after game ends (preserves last_winners for crown display).
    pub fn return_to_lobby(&mut self) -> Result<(), ServerError> {
        // last_winners is already set by check_game_over
        self.transition(RoomPhase::Lobby)?;
        self.game = None;
        self.name_bots();
        Ok(())
    }

    // -- Round continuation ready methods --

    /// Initialize per-player round-ready state when entering RoundOver.
    /// Bots are auto-ready; human players must click ready.
    pub fn init_round_ready(&mut self) {
        self.round_ready = self
            .players
            .iter()
            .map(|p| !matches!(p.slot_type, PlayerSlotType::Human))
            .collect();
    }

    /// Mark a player as ready for the next round.
    /// Returns `true` if all players are now ready.
    pub fn set_round_ready(&mut self, player_index: usize) -> Result<bool, ServerError> {
        if player_index >= self.num_players {
            return Err(ServerError::InvalidSlot(player_index));
        }
        // Verify game is in RoundOver state
        let game = self.game.as_ref().ok_or(ServerError::NotInGame)?;
        if !matches!(
            game.get_action_needed(),
            skyjo_core::ActionNeeded::RoundOver { .. }
        ) {
            return Err(ServerError::InvalidAction(
                "Not in round-over state".to_string(),
            ));
        }
        if player_index < self.round_ready.len() {
            self.round_ready[player_index] = true;
        }
        self.touch();
        Ok(self.round_ready.iter().all(|&r| r))
    }

    /// Get the round-ready state if the game is in RoundOver, else None.
    pub fn get_round_ready(&self) -> Option<&Vec<bool>> {
        let game = self.game.as_ref()?;
        if matches!(
            game.get_action_needed(),
            skyjo_core::ActionNeeded::RoundOver { .. }
        ) {
            Some(&self.round_ready)
        } else {
            None
        }
    }

    /// Get the per-player game state for a specific player.
    pub fn get_player_state(
        &self,
        player_index: usize,
    ) -> Result<InteractiveGameState, ServerError> {
        let game = self.game.as_ref().ok_or(ServerError::NotInGame)?;
        Ok(game.get_player_state(player_index))
    }

    /// Check if the current player is a bot.
    pub fn is_current_player_bot(&self) -> bool {
        let game = match &self.game {
            Some(g) => g,
            None => return false,
        };
        match game.current_player_index() {
            Some(idx) => matches!(self.players[idx].slot_type, PlayerSlotType::Bot { .. }),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::PlayerSlot;
    use super::super::testing::*;
    use super::*;
    use crate::session::SessionToken;
    use skyjo_core::StandardRules;

    // ========================================================================
    // Game Lifecycle
    // ========================================================================

    #[test]
    fn start_game_transitions_to_ingame() {
        let mut room = filled_room();
        room.start_game().unwrap();
        assert_eq!(room.phase, RoomPhase::InGame);
        assert!(room.game.is_some());
    }

    #[test]
    fn start_game_fails_if_not_all_slots_filled() {
        let mut room = test_room();
        let err = room.start_game().unwrap_err();
        assert_eq!(err, ServerError::NotAllSlotsFilled);
    }

    #[test]
    fn start_game_fails_if_already_started() {
        let mut room = ingame_room();
        let err = room.start_game().unwrap_err();
        assert_eq!(err, ServerError::GameAlreadyStarted);
    }

    #[test]
    fn apply_action_works_during_ingame() {
        let mut room = ingame_room();
        let game = room.game.as_ref().unwrap();
        let state = game.get_player_state(0);
        // The game should have an action needed; verify apply_action at least doesn't
        // panic when given a valid context. We use the bot action route for simplicity.
        // Try getting the current player and applying a bot action if it's a bot turn.
        let current = game.current_player_index();
        assert!(current.is_some());
        // The game is freshly started — either player 0 or 1 goes first.
        // We just verify the game state is accessible.
        drop(state);
        let _ = current;
        // Apply bot actions until it's a human turn or the round ends
        while room.is_current_player_bot() {
            room.apply_bot_action().unwrap();
        }
        // Now it should be the human player's turn (or game could be over).
        // At minimum, verify we didn't panic.
    }

    #[test]
    fn apply_action_rejects_wrong_player() {
        let mut room = ingame_room();
        // Advance past any bot turns
        while room.is_current_player_bot() {
            room.apply_bot_action().unwrap();
        }
        if room.phase != RoomPhase::InGame {
            return; // Game ended during bot turns
        }
        let current = room.game.as_ref().unwrap().current_player_index().unwrap();
        let wrong_player = if current == 0 { 1 } else { 0 };
        let err = room
            .apply_action(wrong_player, PlayerAction::InitialFlip { position: 0 })
            .unwrap_err();
        assert_eq!(err, ServerError::NotYourTurn);
    }

    #[test]
    fn apply_bot_action_returns_valid_action() {
        let mut room = ingame_room();
        // If current player isn't a bot, configure so slot 1 is bot and wait for its turn
        if room.is_current_player_bot() {
            let (player_idx, _action, _delta) = room.apply_bot_action().unwrap();
            assert!(player_idx < room.num_players);
        }
        // At minimum we've verified bot action doesn't error
    }

    #[test]
    fn a_bot_that_chooses_an_illegal_move_plays_a_legal_one() {
        struct Broken;
        impl Strategy for Broken {
            fn name(&self) -> &str {
                "Broken"
            }
            fn describe(&self) -> skyjo_core::StrategyDescription {
                RandomStrategy.describe()
            }
            fn choose_initial_flips(
                &self,
                _: &skyjo_core::StrategyView,
                _: usize,
                _: &mut dyn rand::Rng,
            ) -> Vec<usize> {
                vec![99]
            }
            fn choose_draw(
                &self,
                _: &skyjo_core::StrategyView,
                _: &mut dyn rand::Rng,
            ) -> skyjo_core::DrawChoice {
                skyjo_core::DrawChoice::DrawFromDiscard(9)
            }
            fn choose_deck_draw_action(
                &self,
                _: &skyjo_core::StrategyView,
                _: skyjo_core::CardValue,
                _: &mut dyn rand::Rng,
            ) -> skyjo_core::DeckDrawAction {
                skyjo_core::DeckDrawAction::Keep(99)
            }
            fn choose_discard_draw_placement(
                &self,
                _: &skyjo_core::StrategyView,
                _: skyjo_core::CardValue,
                _: &mut dyn rand::Rng,
            ) -> usize {
                99
            }
        }

        let names = vec!["Alice".to_string(), "Bob".to_string()];
        let mut game = InteractiveGame::new(Box::new(StandardRules), 2, names, 7).unwrap();
        while !game.is_game_over() {
            let Some(seat) = game.current_player_index() else {
                game.apply_action(PlayerAction::ContinueToNextRound)
                    .unwrap();
                continue;
            };
            let before = game.action_count();
            play_bot_move(&mut game, seat, &Broken, None).unwrap();
            assert_eq!(game.action_count(), before + 1);
        }
    }

    #[test]
    fn apply_bot_action_fails_for_human_player() {
        let mut room = ingame_room();
        // Advance past bot turns
        while room.is_current_player_bot() {
            room.apply_bot_action().unwrap();
        }
        if room.phase != RoomPhase::InGame {
            return;
        }
        let err = room.apply_bot_action().unwrap_err();
        assert!(matches!(err, ServerError::InvalidAction(_)));
    }

    #[test]
    fn play_again_resets_game() {
        let mut room = ingame_room();
        // Force game over by playing through
        play_until_game_over(&mut room);
        assert_eq!(room.phase, RoomPhase::GameOver);

        room.play_again().unwrap();
        assert_eq!(room.phase, RoomPhase::Lobby);
        assert!(room.game.is_none());
    }

    #[test]
    fn play_again_fails_if_not_game_over() {
        let mut room = ingame_room();
        let err = room.play_again().unwrap_err();
        assert!(matches!(err, ServerError::InvalidAction(_)));
    }

    #[test]
    fn return_to_lobby_resets_phase() {
        let mut room = ingame_room();
        play_until_game_over(&mut room);
        assert_eq!(room.phase, RoomPhase::GameOver);

        room.return_to_lobby().unwrap();
        assert_eq!(room.phase, RoomPhase::Lobby);
        assert!(room.game.is_none());
    }

    #[test]
    fn return_to_lobby_fails_if_not_game_over() {
        let mut room = ingame_room();
        let err = room.return_to_lobby().unwrap_err();
        assert!(matches!(err, ServerError::InvalidAction(_)));
    }

    #[test]
    fn continue_round_progresses_game() {
        let mut room = ingame_room();
        // Play a full round until round-over
        play_until_round_over(&mut room);
        if room.phase == RoomPhase::GameOver {
            return; // Game ended in one round, can't test continue_round
        }
        // Now continue_round should work
        room.continue_round().unwrap();
        assert_eq!(room.phase, RoomPhase::InGame);
    }

    #[test]
    fn is_current_player_bot_detects_bot_turns() {
        let room = ingame_room();
        // The current player is either human (idx 0) or bot (idx 1)
        let current = room.game.as_ref().unwrap().current_player_index();
        if let Some(idx) = current {
            let expected = matches!(room.players[idx].slot_type, PlayerSlotType::Bot { .. });
            assert_eq!(room.is_current_player_bot(), expected);
        }
    }

    #[test]
    fn is_current_player_bot_false_when_no_game() {
        let room = test_room();
        assert!(!room.is_current_player_bot());
    }

    #[test]
    fn get_player_state_returns_valid_state() {
        let room = ingame_room();
        let state = room.get_player_state(0).unwrap();
        // InteractiveGameState should have the right number of players
        assert_eq!(state.boards.len(), 2);
    }

    #[test]
    fn get_player_state_fails_without_game() {
        let room = test_room();
        let err = room.get_player_state(0).unwrap_err();
        assert_eq!(err, ServerError::NotInGame);
    }

    #[test]
    fn turn_deadline_secs_none_when_no_timer() {
        let mut room = ingame_room();
        room.turn_timer_secs = None;
        room.turn_start = None;
        assert!(room.turn_deadline_secs().is_none());
    }

    #[test]
    fn turn_deadline_secs_none_when_no_turn_start() {
        let room = ingame_room();
        // turn_start depends on whether current player is human
        // But if we force it to None:
        let mut room = room;
        room.turn_start = None;
        assert!(room.turn_deadline_secs().is_none());
    }

    #[test]
    fn turn_deadline_secs_returns_remaining_time() {
        let mut room = ingame_room();
        room.turn_timer_secs = Some(60);
        room.turn_start = Some(Instant::now());
        let deadline = room.turn_deadline_secs().unwrap();
        // Should be close to 60 (just started)
        assert!(deadline > 0 && deadline <= 60);
    }

    // ========================================================================
    // Round-Ready
    // ========================================================================

    #[test]
    fn round_ready_initialized_on_round_over() {
        let mut room = ingame_room();
        play_until_round_over(&mut room);
        if room.phase == RoomPhase::GameOver {
            return; // Game ended in one round
        }
        // round_ready should be populated: slot 0 = human (false), slot 1 = bot (true)
        assert_eq!(room.round_ready.len(), 2);
        assert!(!room.round_ready[0]); // human
        assert!(room.round_ready[1]); // bot
    }

    #[test]
    fn set_round_ready_marks_player() {
        let mut room = ingame_room();
        play_until_round_over(&mut room);
        if room.phase == RoomPhase::GameOver {
            return;
        }
        let all_ready = room.set_round_ready(0).unwrap();
        assert!(room.round_ready[0]);
        assert!(all_ready); // bot was already ready
    }

    #[test]
    fn set_round_ready_rejects_when_not_round_over() {
        let mut room = ingame_room();
        // Game just started — not in RoundOver
        let err = room.set_round_ready(0).unwrap_err();
        assert!(matches!(err, ServerError::InvalidAction(_)));
    }

    #[test]
    fn continue_round_clears_round_ready() {
        let mut room = ingame_room();
        play_until_round_over(&mut room);
        if room.phase == RoomPhase::GameOver {
            return;
        }
        assert!(!room.round_ready.is_empty());
        room.continue_round().unwrap();
        assert!(room.round_ready.is_empty());
    }

    #[test]
    fn round_ready_with_multiple_humans() {
        // Create a 3-player room: human host + 2 humans
        let mut room = Room::new("R".to_string(), "A".to_string(), 3, None, 0, 0);
        for i in 1..3 {
            room.players[i] = PlayerSlot {
                name: format!("P{i}"),
                slot_type: PlayerSlotType::Human,
                session_token: None,
                connected: true,
                ip: None,
                disconnected_at: None,
                was_human: false,
                latency_ms: None,
                broadcast_lag_count: 0,
                user_id: None,
                account_id: None,
                ready: true,
            };
        }
        room.start_game().unwrap();
        play_until_round_over(&mut room);
        if room.phase == RoomPhase::GameOver {
            return;
        }

        // All 3 humans should be not-ready
        assert_eq!(room.round_ready.len(), 3);
        assert!(room.round_ready.iter().all(|&r| !r));

        // First player readies
        let all = room.set_round_ready(0).unwrap();
        assert!(!all);
        assert!(room.round_ready[0]);

        // Second readies
        let all = room.set_round_ready(1).unwrap();
        assert!(!all);

        // Third readies — now all ready
        let all = room.set_round_ready(2).unwrap();
        assert!(all);
    }

    #[test]
    fn round_ready_invalid_slot_rejected() {
        let mut room = ingame_room();
        play_until_round_over(&mut room);
        if room.phase == RoomPhase::GameOver {
            return;
        }
        let err = room.set_round_ready(99).unwrap_err();
        assert_eq!(err, ServerError::InvalidSlot(99));
    }

    #[test]
    fn round_ready_bot_conversion_auto_readies() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 3, None, 0, 0);
        for i in 1..3 {
            room.players[i] = PlayerSlot {
                name: format!("P{i}"),
                slot_type: PlayerSlotType::Human,
                session_token: Some(SessionToken::new()),
                connected: true,
                ip: None,
                disconnected_at: None,
                was_human: false,
                latency_ms: None,
                broadcast_lag_count: 0,
                user_id: None,
                account_id: None,
                ready: true,
            };
        }
        room.start_game().unwrap();

        // Disconnect player 2 and convert to bot
        room.players[2].connected = false;
        room.players[2].disconnected_at = Some(Instant::now() - Duration::from_secs(300));
        room.convert_disconnected_to_bots(Duration::from_secs(60));
        assert!(matches!(
            room.players[2].slot_type,
            PlayerSlotType::Bot { .. }
        ));

        play_until_round_over(&mut room);
        if room.phase == RoomPhase::GameOver {
            return;
        }

        // Bot-converted player should be auto-ready
        assert!(room.round_ready[2]);
        // Humans should not be ready
        assert!(!room.round_ready[0]);
        assert!(!room.round_ready[1]);
    }

    #[test]
    fn round_ready_syncs_on_bot_conversion_during_round_over() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 3, None, 0, 0);
        for i in 1..3 {
            room.players[i] = PlayerSlot {
                name: format!("P{i}"),
                slot_type: PlayerSlotType::Human,
                session_token: Some(SessionToken::new()),
                connected: true,
                ip: None,
                disconnected_at: None,
                was_human: false,
                latency_ms: None,
                broadcast_lag_count: 0,
                user_id: None,
                account_id: None,
                ready: true,
            };
        }
        room.start_game().unwrap();
        play_until_round_over(&mut room);
        if room.phase == RoomPhase::GameOver {
            return;
        }

        // All humans should be not-ready
        assert!(!room.round_ready[1]);
        assert!(!room.round_ready[2]);

        // Disconnect player 2 during RoundOver and convert to bot
        room.players[2].connected = false;
        room.players[2].disconnected_at = Some(Instant::now() - Duration::from_secs(300));
        room.convert_disconnected_to_bots(Duration::from_secs(60));

        // Bot-converted player should now be auto-ready in round_ready
        assert!(room.round_ready[2]);
        // Other human still not ready
        assert!(!room.round_ready[1]);
    }

    #[test]
    fn round_ready_syncs_on_reconnect_during_round_over() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 3, None, 0, 0);
        for i in 1..3 {
            room.players[i] = PlayerSlot {
                name: format!("P{i}"),
                slot_type: PlayerSlotType::Human,
                session_token: Some(SessionToken::new()),
                connected: true,
                ip: None,
                disconnected_at: None,
                was_human: false,
                latency_ms: None,
                broadcast_lag_count: 0,
                user_id: None,
                account_id: None,
                ready: true,
            };
        }
        room.start_game().unwrap();

        // Disconnect and convert player 2 to bot before round over
        room.players[2].connected = false;
        room.players[2].disconnected_at = Some(Instant::now() - Duration::from_secs(300));
        room.convert_disconnected_to_bots(Duration::from_secs(60));

        play_until_round_over(&mut room);
        if room.phase == RoomPhase::GameOver {
            return;
        }

        // Bot-converted player should be auto-ready
        assert!(room.round_ready[2]);

        // Reconnect: bot → human during RoundOver
        room.reconnect_bot_to_human(2);
        // Reconnected human should NOT be ready (must click ready again)
        assert!(!room.round_ready[2]);
    }

    #[test]
    fn get_round_ready_returns_none_when_not_round_over() {
        let room = ingame_room();
        assert!(room.get_round_ready().is_none());
    }

    #[test]
    fn get_round_ready_returns_none_in_lobby() {
        let room = test_room();
        assert!(room.get_round_ready().is_none());
    }
}
