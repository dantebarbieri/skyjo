//! Messages to the people in a room, each with that person's own view.

use skyjo_core::PlayerAction;

use super::Room;
use crate::messages::{PlayerSlotType, ServerMessage, StateDelta};

impl Room {
    // -- Per-player targeted channel methods --

    /// Register a player's message channel (called on connect/reconnect).
    pub fn set_player_tx(&mut self, slot: usize, tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>) {
        if slot < self.player_txs.len() {
            self.player_txs[slot] = Some(tx);
        }
    }

    /// Remove a player's message channel (called on disconnect).
    pub fn remove_player_tx(&mut self, slot: usize) {
        if slot < self.player_txs.len() {
            self.player_txs[slot] = None;
        }
    }

    /// Whether a newer connection replaced the one receiving on `rx`.
    pub fn is_seat_taken_over(
        &self,
        slot: usize,
        rx: &tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    ) -> bool {
        rx.is_closed() && self.player_txs.get(slot).is_some_and(Option::is_some)
    }

    /// Send a pre-serialized message to a specific player.
    pub fn send_to_player(&self, slot: usize, data: Vec<u8>) -> bool {
        if let Some(Some(tx)) = self.player_txs.get(slot) {
            tx.send(data).is_ok()
        } else {
            false
        }
    }

    /// Send a pre-serialized message to all connected players.
    /// `data_fn` receives the player slot index and returns the bytes to send.
    pub fn send_to_all(&self, data_fn: impl Fn(usize) -> Vec<u8>) {
        for (i, tx_opt) in self.player_txs.iter().enumerate() {
            if let Some(tx) = tx_opt {
                let _ = tx.send(data_fn(i));
            }
        }
    }

    /// Broadcast a per-player-filtered game state to all connected players.
    pub fn broadcast_game_state(&self) {
        let game = match &self.game {
            Some(g) => g,
            None => return,
        };

        let deadline = self.turn_deadline_secs();
        let round_ready = self.get_round_ready().cloned();

        for (i, player) in self.players.iter().enumerate() {
            if player.connected && matches!(player.slot_type, PlayerSlotType::Human) {
                let state = game.get_player_state(i);
                let _ = self.broadcast_tx.send((
                    i,
                    ServerMessage::GameState {
                        state,
                        turn_deadline_secs: deadline,
                        round_ready: round_ready.clone(),
                        replay_ref: self.replay_ref(i),
                        bots: self.seat_bots(),
                    },
                ));
            }
        }
    }

    /// Broadcast a message with per-player state to all connected human players.
    /// `make_msg` receives the player index and their filtered game state.
    pub fn broadcast_action(
        &self,
        player: usize,
        action: &PlayerAction,
        is_bot: bool,
        delta: &StateDelta,
    ) {
        let game = match &self.game {
            Some(g) => g,
            None => return,
        };

        let deadline = self.turn_deadline_secs();
        let round_ready = self.get_round_ready().cloned();

        // Broadcast delta to all connected human players
        let mut delta_with_deadline = delta.clone();
        delta_with_deadline.turn_deadline_secs = deadline.map(|d| d as f64);
        for (i, slot) in self.players.iter().enumerate() {
            if slot.connected && matches!(slot.slot_type, PlayerSlotType::Human) {
                let _ = self.broadcast_tx.send((
                    i,
                    ServerMessage::ActionAppliedDelta {
                        player,
                        action: action.clone(),
                        delta: delta_with_deadline.clone(),
                    },
                ));
            }
        }

        for (i, slot) in self.players.iter().enumerate() {
            if slot.connected && matches!(slot.slot_type, PlayerSlotType::Human) {
                let state = game.get_player_state(i);
                let msg = if is_bot {
                    ServerMessage::BotAction {
                        player,
                        action: action.clone(),
                        state,
                        turn_deadline_secs: deadline,
                        round_ready: round_ready.clone(),
                        replay_ref: self.replay_ref(i),
                    }
                } else {
                    ServerMessage::ActionApplied {
                        player,
                        action: action.clone(),
                        state,
                        turn_deadline_secs: deadline,
                        round_ready: round_ready.clone(),
                        replay_ref: self.replay_ref(i),
                    }
                };
                let _ = self.broadcast_tx.send((i, msg));
            }
        }
    }

    /// Broadcast a timeout action to all connected human players.
    pub fn broadcast_timeout_action(
        &self,
        player: usize,
        action: &PlayerAction,
        delta: &StateDelta,
    ) {
        let game = match &self.game {
            Some(g) => g,
            None => return,
        };

        // Broadcast delta to all connected human players
        let mut delta_with_deadline = delta.clone();
        delta_with_deadline.turn_deadline_secs = self.turn_deadline_secs().map(|d| d as f64);
        for (i, slot) in self.players.iter().enumerate() {
            if slot.connected && matches!(slot.slot_type, PlayerSlotType::Human) {
                let _ = self.broadcast_tx.send((
                    i,
                    ServerMessage::ActionAppliedDelta {
                        player,
                        action: action.clone(),
                        delta: delta_with_deadline.clone(),
                    },
                ));
            }
        }

        let deadline = self.turn_deadline_secs();
        let round_ready = self.get_round_ready().cloned();

        for (i, slot) in self.players.iter().enumerate() {
            if slot.connected && matches!(slot.slot_type, PlayerSlotType::Human) {
                let state = game.get_player_state(i);
                let msg = ServerMessage::TimeoutAction {
                    player,
                    action: action.clone(),
                    state,
                    turn_deadline_secs: deadline,
                    round_ready: round_ready.clone(),
                    replay_ref: self.replay_ref(i),
                };
                let _ = self.broadcast_tx.send((i, msg));
            }
        }
    }

    /// Broadcast a lobby state update to all connected players.
    pub fn broadcast_lobby_state(&self) {
        let state = self.lobby_state();
        for (i, slot) in self.players.iter().enumerate() {
            if slot.connected {
                let _ = self.broadcast_tx.send((
                    i,
                    ServerMessage::RoomState {
                        state: state.clone(),
                    },
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;

    // ========================================================================
    // Per-player channel infrastructure
    // ========================================================================

    #[test]
    fn per_player_channel_setup() {
        let mut room = test_room();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        room.set_player_tx(0, tx);
        assert!(room.player_txs[0].is_some());
        assert!(room.player_txs[1].is_none());
    }

    #[test]
    fn per_player_channel_send() {
        let mut room = test_room();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        room.set_player_tx(0, tx);
        assert!(room.send_to_player(0, b"hello".to_vec()));
        assert_eq!(rx.try_recv().unwrap(), b"hello");
    }

    #[test]
    fn per_player_channel_disconnect() {
        let mut room = test_room();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        room.set_player_tx(0, tx);
        room.remove_player_tx(0);
        assert!(room.player_txs[0].is_none());
    }

    #[test]
    fn per_player_channel_works_for_seats_added_in_the_lobby() {
        let mut room = test_room();
        room.set_num_players(3).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        room.set_player_tx(2, tx);
        assert!(room.send_to_player(2, b"hello".to_vec()));
    }

    #[test]
    fn newer_connection_takes_over_a_seat() {
        let mut room = test_room();
        let (tx, mut first) = tokio::sync::mpsc::unbounded_channel();
        room.set_player_tx(0, tx);
        assert!(!room.is_seat_taken_over(0, &first));
        let (tx, second) = tokio::sync::mpsc::unbounded_channel();
        room.set_player_tx(0, tx);
        assert!(first.try_recv().is_err());
        assert!(room.is_seat_taken_over(0, &first));
        assert!(!room.is_seat_taken_over(0, &second));
        room.remove_player_tx(0);
        assert!(!room.is_seat_taken_over(0, &second));
    }

    #[test]
    fn send_to_disconnected_player_returns_false() {
        let room = test_room();
        assert!(!room.send_to_player(0, b"hello".to_vec()));
    }

    #[test]
    fn send_to_all_delivers_per_player_data() {
        let mut room = test_room();
        let (tx0, mut rx0) = tokio::sync::mpsc::unbounded_channel();
        let (tx1, mut rx1) = tokio::sync::mpsc::unbounded_channel();
        room.set_player_tx(0, tx0);
        room.set_player_tx(1, tx1);
        room.send_to_all(|i| format!("msg-{i}").into_bytes());
        assert_eq!(rx0.try_recv().unwrap(), b"msg-0");
        assert_eq!(rx1.try_recv().unwrap(), b"msg-1");
    }

    #[test]
    fn set_player_tx_out_of_bounds_no_panic() {
        let mut room = test_room();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        room.set_player_tx(99, tx); // Should not panic
    }

    #[test]
    fn send_to_player_out_of_bounds_returns_false() {
        let room = test_room();
        assert!(!room.send_to_player(99, b"hello".to_vec()));
    }

    #[test]
    fn player_txs_initialized_correctly() {
        let room = test_room();
        assert_eq!(room.player_txs.len(), 2);
        assert!(room.player_txs.iter().all(|tx| tx.is_none()));
    }
}
