//! People who lose their connection: how long a seat waits, bots that stand in, and coming back.

use std::time::{Duration, Instant};

use super::{PARTY_LOBBY_GRACE, RATED_IDLE_GRACE, RATED_TURN_GRACE, Room, RoomPhase};
use crate::error::ServerError;
use crate::messages::PlayerSlotType;

impl Room {
    /// Convert disconnected human players to bots after the given timeout.
    /// Only applies during InGame phase. Returns the list of converted slot indices.
    pub fn convert_disconnected_to_bots(&mut self, timeout: Duration) -> Vec<usize> {
        let mut converted = Vec::new();
        for i in 0..self.num_players {
            if let PlayerSlotType::Human = self.players[i].slot_type
                && let Some(dc_at) = self.players[i].disconnected_at
                && dc_at.elapsed() >= timeout
            {
                self.convert_seat_to_bot(i, "Random");
                converted.push(i);
            }
        }
        converted
    }

    /// Hand a human seat to a bot until the player reconnects.
    pub fn convert_seat_to_bot(&mut self, i: usize, strategy: &str) {
        self.players[i].slot_type = PlayerSlotType::Bot {
            strategy: strategy.to_string(),
        };
        if !self.players[i].name.ends_with(" (Bot)") {
            self.players[i].name.push_str(" (Bot)");
        }
        self.players[i].was_human = true;
        // Bots are auto-ready for round continuation
        if i < self.round_ready.len() {
            self.round_ready[i] = true;
        }
        self.touch();
    }

    /// Whether this is a rated queue game (§9.3 forfeit rules apply).
    pub fn is_rated(&self) -> bool {
        self.matchmaking.as_ref().is_some_and(|m| m.info.rated)
    }

    /// How long a disconnected human keeps their seat. Rated games use the
    /// §9.3 grace: 120 s while it's their turn, 300 s otherwise.
    pub fn disconnect_grace(&self, slot: usize) -> Duration {
        if !self.is_rated() {
            return self.effective_disconnect_bot_timeout();
        }
        let their_turn = self.game.as_ref().and_then(|g| g.current_player_index()) == Some(slot);
        if their_turn {
            RATED_TURN_GRACE
        } else {
            RATED_IDLE_GRACE
        }
    }

    /// When to run the disconnect check after a player drops: once per grace
    /// that could apply to them.
    pub fn disconnect_check_schedule(&self) -> Vec<Duration> {
        if self.is_rated() {
            vec![RATED_TURN_GRACE, RATED_IDLE_GRACE]
        } else if self.party_id.is_some() {
            // The game may start or end before they return.
            vec![self.effective_disconnect_bot_timeout(), PARTY_LOBBY_GRACE]
        } else {
            vec![self.effective_disconnect_bot_timeout()]
        }
    }

    /// Disconnected humans whose grace has run out.
    pub fn disconnected_past_grace(&self) -> Vec<usize> {
        (0..self.num_players)
            .filter(|&i| matches!(self.players[i].slot_type, PlayerSlotType::Human))
            .filter(|&i| {
                self.players[i]
                    .disconnected_at
                    .is_some_and(|t| t.elapsed() >= self.disconnect_grace(i))
            })
            .collect()
    }

    /// Restart a disconnected player's grace in full (rated games while
    /// penalties aren't allowed).
    pub fn restart_disconnect_grace(&mut self, slot: usize) {
        if let Some(t) = self.players[slot].disconnected_at.as_mut() {
            *t = Instant::now();
        }
    }

    /// Reconvert a bot-converted player back to human on reconnection.
    /// Returns true if the player was reconverted.
    pub fn reconnect_bot_to_human(&mut self, player_index: usize) -> bool {
        if !self.players[player_index].was_human {
            return false;
        }
        self.players[player_index].slot_type = PlayerSlotType::Human;
        if let Some(name) = self.players[player_index].name.strip_suffix(" (Bot)") {
            self.players[player_index].name = name.to_string();
        }
        self.players[player_index].was_human = false;
        // Reconnected human must re-confirm readiness for round continuation
        if player_index < self.round_ready.len() {
            self.round_ready[player_index] = false;
        }
        self.touch();
        true
    }

    /// Set the disconnect-to-bot timeout (lobby only, creator only).
    pub fn set_disconnect_bot_timeout(&mut self, secs: Option<u32>) -> Result<(), ServerError> {
        if self.phase != RoomPhase::Lobby {
            return Err(ServerError::NotInLobby);
        }
        if let Some(s) = secs
            && !(10..=300).contains(&s)
        {
            return Err(ServerError::InvalidDisconnectTimeout);
        }
        self.disconnect_bot_timeout_secs = secs;
        self.reset_ready();
        self.touch();
        Ok(())
    }

    /// Get the effective disconnect-to-bot timeout in seconds.
    pub fn effective_disconnect_bot_timeout(&self) -> Duration {
        Duration::from_secs(self.disconnect_bot_timeout_secs.unwrap_or(60) as u64)
    }

    /// How long a disconnected player keeps their seat outside a game.
    pub fn idle_seat_timeout(&self) -> Duration {
        if self.party_id.is_some() && self.phase == RoomPhase::Lobby {
            PARTY_LOBBY_GRACE
        } else {
            self.effective_disconnect_bot_timeout()
        }
    }

    /// Credit a store quiesce like downtime: shift the turn clock, disconnect
    /// grace and reap clocks forward by `paused` so no one loses time to it.
    pub fn credit_pause(&mut self, paused: Duration) {
        if let Some(t) = self.turn_start.as_mut() {
            *t += paused;
        }
        for p in &mut self.players {
            if let Some(t) = p.disconnected_at.as_mut() {
                *t += paused;
            }
        }
        self.last_activity += paused;
    }

    /// Remaining grace for each disconnected human, for rescheduling the
    /// disconnect check after a pause.
    pub fn disconnect_check_delays(&self) -> Vec<Duration> {
        (0..self.num_players)
            .filter(|&i| matches!(self.players[i].slot_type, PlayerSlotType::Human))
            .filter_map(|i| {
                let t = self.players[i].disconnected_at?;
                Some(self.disconnect_grace(i).saturating_sub(t.elapsed()))
            })
            .collect()
    }

    /// Update the measured latency for a player.
    pub fn update_player_latency(&mut self, slot: usize, latency_ms: u32) {
        if slot < self.num_players {
            self.players[slot].latency_ms = Some(latency_ms);
        }
    }

    /// Increment the broadcast lag counter for a player.
    pub fn increment_broadcast_lag(&mut self, slot: usize) {
        if slot < self.num_players {
            self.players[slot].broadcast_lag_count += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::PlayerSlot;
    use super::super::testing::*;
    use super::*;
    use crate::session::SessionToken;

    // ========================================================================
    // Disconnect-to-Bot Conversion
    // ========================================================================

    #[test]
    fn disconnect_converts_to_bot_after_timeout() {
        let mut room = ingame_room();
        // Simulate player 0 disconnecting long ago
        room.players[0].connected = false;
        room.players[0].disconnected_at = Some(Instant::now() - Duration::from_secs(300));

        let converted = room.convert_disconnected_to_bots(Duration::from_secs(60));
        assert_eq!(converted, vec![0]);
        assert!(
            matches!(room.players[0].slot_type, PlayerSlotType::Bot { ref strategy } if strategy == "Random")
        );
        assert!(room.players[0].name.ends_with(" (Bot)"));
        assert!(room.players[0].was_human);
    }

    #[test]
    fn rated_rooms_use_turn_aware_grace() {
        let mut room = ingame_room();
        room.matchmaking = Some(crate::matchmaking::Matchmade::resumed(
            &crate::matchmaking::QueueInfo {
                request_id: uuid::Uuid::new_v4(),
                pool: "skyjo:ffa".into(),
                rated: true,
                variant: String::new(),
                turn_secs: 60,
            },
        ));
        let current = room.game.as_ref().unwrap().current_player_index().unwrap();
        let other = (current + 1) % room.num_players;
        assert_eq!(room.disconnect_grace(current), RATED_TURN_GRACE);
        assert_eq!(room.disconnect_grace(other), RATED_IDLE_GRACE);
        assert_eq!(
            room.disconnect_check_schedule(),
            vec![RATED_TURN_GRACE, RATED_IDLE_GRACE]
        );

        // 150 s away: past the turn grace, not the idle grace.
        for slot in [current, other] {
            room.players[slot].connected = false;
            room.players[slot].disconnected_at = Some(Instant::now() - Duration::from_secs(150));
        }
        assert_eq!(room.disconnected_past_grace(), vec![current]);

        room.restart_disconnect_grace(current);
        assert!(room.disconnected_past_grace().is_empty());

        // Casual rooms keep the configured timeout.
        room.matchmaking.as_mut().unwrap().info.rated = false;
        assert_eq!(
            room.disconnect_grace(current),
            room.effective_disconnect_bot_timeout()
        );
    }

    #[test]
    fn bot_converted_player_can_rejoin() {
        let mut room = ingame_room();
        let original_name = room.players[0].name.clone();
        let token = SessionToken::new();
        room.players[0].session_token = Some(token.clone());

        // Convert to bot
        room.players[0].connected = false;
        room.players[0].disconnected_at = Some(Instant::now() - Duration::from_secs(300));
        room.convert_disconnected_to_bots(Duration::from_secs(60));
        assert!(room.players[0].was_human);

        // Simulate reconnection
        let reconverted = room.reconnect_bot_to_human(0);
        assert!(reconverted);
        assert_eq!(room.players[0].slot_type, PlayerSlotType::Human);
        assert!(!room.players[0].was_human);
        assert_eq!(room.players[0].name, original_name);
    }

    #[test]
    fn disconnect_in_lobby_still_kicks() {
        let mut room = Room::new("R".to_string(), "Alice".to_string(), 3, None, 0, 0);
        room.players[0].connected = true;
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
            slot_type: PlayerSlotType::Human,
            session_token: Some(SessionToken::new()),
            connected: false,
            ip: None,
            disconnected_at: Some(Instant::now() - Duration::from_secs(300)),
            was_human: false,
            latency_ms: None,
            broadcast_lag_count: 0,
            user_id: None,
            account_id: None,
            ready: false,
        };
        // In lobby phase, auto_kick_disconnected should kick, not convert to bot
        assert_eq!(room.phase, RoomPhase::Lobby);
        let kicked = room.auto_kick_disconnected(Duration::from_secs(60));
        assert_eq!(kicked.len(), 1);
        assert_eq!(room.players[1].slot_type, PlayerSlotType::Empty);
    }

    #[test]
    fn disconnect_bot_timeout_configurable() {
        let mut room = test_room();
        // Default is None
        assert_eq!(room.disconnect_bot_timeout_secs, None);
        assert_eq!(
            room.effective_disconnect_bot_timeout(),
            Duration::from_secs(60)
        );

        // Set custom
        room.set_disconnect_bot_timeout(Some(120)).unwrap();
        assert_eq!(room.disconnect_bot_timeout_secs, Some(120));
        assert_eq!(
            room.effective_disconnect_bot_timeout(),
            Duration::from_secs(120)
        );

        // Reject out of range
        assert!(room.set_disconnect_bot_timeout(Some(5)).is_err());
        assert!(room.set_disconnect_bot_timeout(Some(301)).is_err());

        // None resets to default
        room.set_disconnect_bot_timeout(None).unwrap();
        assert_eq!(room.disconnect_bot_timeout_secs, None);
    }

    #[test]
    fn disconnect_bot_timeout_rejects_during_game() {
        let mut room = ingame_room();
        let err = room.set_disconnect_bot_timeout(Some(120)).unwrap_err();
        assert_eq!(err, ServerError::NotInLobby);
    }

    #[test]
    fn conversion_preserves_session_token() {
        let mut room = ingame_room();
        let token = SessionToken::new();
        room.players[0].session_token = Some(token.clone());
        room.players[0].connected = false;
        room.players[0].disconnected_at = Some(Instant::now() - Duration::from_secs(300));

        room.convert_disconnected_to_bots(Duration::from_secs(60));
        // Session token should still be present
        assert_eq!(
            room.players[0].session_token.as_ref().unwrap().as_str(),
            token.as_str()
        );
    }

    #[test]
    fn convert_skips_recently_disconnected() {
        let mut room = ingame_room();
        room.players[0].connected = false;
        room.players[0].disconnected_at = Some(Instant::now());

        let converted = room.convert_disconnected_to_bots(Duration::from_secs(60));
        assert!(converted.is_empty());
        assert_eq!(room.players[0].slot_type, PlayerSlotType::Human);
    }

    #[test]
    fn reconnect_non_converted_player_is_noop() {
        let mut room = ingame_room();
        // Player 0 is Human, was_human is false
        assert!(!room.players[0].was_human);
        let result = room.reconnect_bot_to_human(0);
        assert!(!result);
        assert_eq!(room.players[0].slot_type, PlayerSlotType::Human);
    }

    // ========================================================================
    // Connection Quality Indicators
    // ========================================================================

    #[test]
    fn update_player_latency() {
        let mut room = test_room();
        room.update_player_latency(0, 42);
        assert_eq!(room.players[0].latency_ms, Some(42));
        assert_eq!(room.players[1].latency_ms, None);
    }

    #[test]
    fn increment_broadcast_lag() {
        let mut room = test_room();
        room.increment_broadcast_lag(0);
        room.increment_broadcast_lag(0);
        assert_eq!(room.players[0].broadcast_lag_count, 2);
        assert_eq!(room.players[1].broadcast_lag_count, 0);
    }

    #[test]
    fn out_of_bounds_latency_update_no_panic() {
        let mut room = test_room();
        room.update_player_latency(99, 100); // Should not panic
    }
}
