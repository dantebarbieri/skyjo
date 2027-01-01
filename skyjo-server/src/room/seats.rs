//! Who sits where before a game: joining, bots, kicking, the host and who is ready.

use std::time::Duration;

use super::{MAX_PLAYERS, PlayerSlot, Room, RoomPhase};
use crate::bot_names::{pick_bot_name, same_name};
use crate::error::ServerError;
use crate::messages::PlayerSlotType;
use crate::strategies::make_strategy;
use skyjo_core::strategies::Grandmaster;

impl Room {
    /// Find the next available slot for a new player.
    /// Prefers empty slots, falls back to the first bot slot.
    pub fn next_available_slot(&self) -> Option<usize> {
        // Prefer empty slots
        self.players
            .iter()
            .position(|p| p.slot_type == PlayerSlotType::Empty)
            .or_else(|| {
                // Fall back to first bot slot
                self.players
                    .iter()
                    .position(|p| matches!(p.slot_type, PlayerSlotType::Bot { .. }))
            })
    }

    /// Configure a player slot (creator only).
    pub fn configure_slot(&mut self, slot: usize, player_type: &str) -> Result<(), ServerError> {
        if slot >= self.num_players {
            return Err(ServerError::InvalidSlot(slot));
        }
        if self.phase != RoomPhase::Lobby {
            return Err(ServerError::NotInLobby);
        }

        match player_type {
            "Empty" => {
                // Can't empty the creator slot
                if slot == self.creator {
                    return Err(ServerError::CannotModifyCreator);
                }
                self.players[slot] = PlayerSlot {
                    name: String::new(),
                    slot_type: PlayerSlotType::Empty,
                    session_token: None,
                    connected: false,
                    ip: None,
                    disconnected_at: None,
                    was_human: false,
                    latency_ms: None,
                    broadcast_lag_count: 0,
                    user_id: None,
                    account_id: None,
                    ready: false,
                };
            }
            s if s.starts_with("Bot:") => {
                let strategy = &s[4..];
                if strategy == "Grandmaster" && !Grandmaster::TABLES.contains(&self.num_players) {
                    return Err(ServerError::InvalidStrategy(
                        Grandmaster::REQUIREMENT.into(),
                    ));
                }
                // Validate strategy name (Genetic variants are valid even without genome at config time)
                if !strategy.starts_with("Genetic") {
                    make_strategy(strategy, None, 0)?;
                }
                // A bot that only changes strategy keeps its name.
                let name = if self.is_regular_bot(slot) {
                    std::mem::take(&mut self.players[slot].name)
                } else {
                    String::new()
                };
                // If this slot had a human, disconnect them
                self.players[slot] = PlayerSlot {
                    name,
                    slot_type: PlayerSlotType::Bot {
                        strategy: strategy.to_string(),
                    },
                    session_token: None,
                    connected: false,
                    ip: None,
                    disconnected_at: None,
                    was_human: false,
                    latency_ms: None,
                    broadcast_lag_count: 0,
                    user_id: None,
                    account_id: None,
                    ready: false,
                };
            }
            _ => {
                return Err(ServerError::InvalidAction(format!(
                    "Unknown player type: {player_type}"
                )));
            }
        }

        self.name_bots();
        self.reset_ready();
        Ok(())
    }

    /// Whether this seat is a bot of its own, not one standing in for a player.
    fn is_regular_bot(&self, slot: usize) -> bool {
        let p = &self.players[slot];
        matches!(p.slot_type, PlayerSlotType::Bot { .. }) && !p.was_human
    }

    /// Give every bot a name nobody else at the table has. Bots that already
    /// have one keep it. Returns whether any name changed.
    ///
    /// Only for the lobby: a running game's record holds the names it started with.
    pub fn name_bots(&mut self) -> bool {
        let mut changed = false;
        for i in 0..self.players.len() {
            if !self.is_regular_bot(i) {
                continue;
            }
            let name = &self.players[i].name;
            // Rooms saved before bots had names use "Bot (<strategy>)".
            let unnamed = name.is_empty() || name.starts_with("Bot (");
            let others: Vec<&str> = self
                .players
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, p)| p.name.as_str())
                .collect();
            if unnamed || others.iter().any(|o| same_name(o, name)) {
                self.players[i].name = pick_bot_name(&others);
                changed = true;
            }
        }
        changed
    }

    /// Change the number of player slots. Can add or remove slots from the end.
    /// Cannot reduce below the number of non-empty slots.
    pub fn set_num_players(&mut self, num_players: usize) -> Result<(), ServerError> {
        if self.phase != RoomPhase::Lobby {
            return Err(ServerError::NotInLobby);
        }
        if !(2..=MAX_PLAYERS).contains(&num_players) {
            return Err(ServerError::InvalidNumPlayers);
        }

        self.validate_bot_seats(num_players)?;
        if num_players > self.num_players {
            self.add_empty_seats(num_players);
        } else if num_players < self.num_players {
            // Remove slots from the end, but only if they're empty
            for i in (num_players..self.num_players).rev() {
                if self.players[i].slot_type != PlayerSlotType::Empty {
                    return Err(ServerError::SlotOccupied);
                }
            }
            self.players.truncate(num_players);
        }

        self.num_players = num_players;
        self.reset_ready();
        self.touch();
        Ok(())
    }

    pub(super) fn validate_bot_seats(&self, n: usize) -> Result<(), ServerError> {
        if !Grandmaster::TABLES.contains(&n)
            && self.players.iter().any(
                |p| matches!(&p.slot_type,PlayerSlotType::Bot{strategy} if strategy=="Grandmaster"),
            )
        {
            return Err(ServerError::InvalidStrategy(
                Grandmaster::REQUIREMENT.into(),
            ));
        }
        Ok(())
    }

    fn add_empty_seats(&mut self, num_players: usize) {
        for _ in self.num_players..num_players {
            self.players.push(PlayerSlot {
                name: String::new(),
                slot_type: PlayerSlotType::Empty,
                session_token: None,
                connected: false,
                ip: None,
                disconnected_at: None,
                was_human: false,
                latency_ms: None,
                broadcast_lag_count: 0,
                user_id: None,
                account_id: None,
                ready: false,
            });
        }
        self.player_txs.resize(num_players, None);
        self.num_players = num_players;
    }

    /// The seat a new player takes in the lobby. A full party room grows by one
    /// seat, up to [`MAX_PLAYERS`], so the link works for everyone it is sent to.
    pub fn seat_for_join(&mut self) -> Option<usize> {
        let slot = self.next_available_slot();
        if slot.is_some() || self.party_id.is_none() || self.num_players >= MAX_PLAYERS {
            return slot;
        }
        self.add_empty_seats(self.num_players + 1);
        Some(self.num_players - 1)
    }

    /// Kick a player from the room. Returns their session token so the lobby can clean it up.
    pub fn kick_player(&mut self, slot: usize) -> Result<Option<String>, ServerError> {
        if self.phase != RoomPhase::Lobby {
            return Err(ServerError::NotInLobby);
        }
        if slot >= self.num_players {
            return Err(ServerError::InvalidSlot(slot));
        }
        if slot == self.creator {
            return Err(ServerError::CannotModifyCreator);
        }
        if self.players[slot].slot_type == PlayerSlotType::Empty {
            return Err(ServerError::SlotEmpty);
        }

        let token = self.players[slot]
            .session_token
            .as_ref()
            .map(|t| t.to_string());

        // Send kick notification to the player being kicked
        let _ = self.broadcast_tx.send((
            slot,
            crate::messages::ServerMessage::Kicked {
                reason: "You were kicked by the room host".to_string(),
            },
        ));

        // Reset the slot
        self.players[slot] = PlayerSlot {
            name: String::new(),
            slot_type: PlayerSlotType::Empty,
            session_token: None,
            connected: false,
            ip: None,
            disconnected_at: None,
            was_human: false,
            latency_ms: None,
            broadcast_lag_count: 0,
            user_id: None,
            account_id: None,
            ready: false,
        };

        self.touch();
        Ok(token)
    }

    /// Ban a player by slot. Internally bans their IP (never exposed to clients).
    /// Returns error if trying to ban the creator or if IPs match.
    pub fn ban_player(&mut self, slot: usize) -> Result<Option<String>, ServerError> {
        if slot >= self.num_players {
            return Err(ServerError::InvalidSlot(slot));
        }
        if slot == self.creator {
            return Err(ServerError::CannotModifyCreator);
        }

        let player_ip = self.players[slot].ip.clone();
        let creator_ip = self.players[self.creator].ip.clone();

        // Prevent host from banning their own IP (e.g., same network/localhost)
        if let (Some(p_ip), Some(c_ip)) = (&player_ip, &creator_ip)
            && p_ip == c_ip
        {
            return Err(ServerError::CannotBanSameIp);
        }

        // Ban the IP if we have one
        if let Some(ref ip) = player_ip
            && !self.banned_ips.contains(ip)
        {
            self.banned_ips.push(ip.clone());
        }

        // Kick the player (reuse kick logic)
        self.kick_player(slot)
    }

    /// Check if all required slots are filled (human or bot).
    pub fn all_slots_filled(&self) -> bool {
        self.players
            .iter()
            .all(|p| p.slot_type != PlayerSlotType::Empty)
    }

    /// Promote another player to host.
    pub fn promote_host(&mut self, slot: usize) -> Result<(), ServerError> {
        if slot >= self.num_players {
            return Err(ServerError::InvalidSlot(slot));
        }
        if !matches!(self.players[slot].slot_type, PlayerSlotType::Human) {
            return Err(ServerError::InvalidAction(
                "Can only promote human players".to_string(),
            ));
        }
        self.creator = slot;
        self.touch();
        Ok(())
    }

    /// Auto-promote host: find the next connected human player.
    pub fn auto_promote_host(&mut self) -> bool {
        if self.players[self.creator].connected {
            return false; // Host is still connected
        }
        // Find next connected human
        for i in 0..self.num_players {
            if i != self.creator
                && self.players[i].connected
                && matches!(self.players[i].slot_type, PlayerSlotType::Human)
            {
                self.creator = i;
                self.touch();
                return true;
            }
        }
        false
    }

    /// Auto-kick players who have been disconnected for longer than the timeout.
    /// Returns the list of kicked slot indices and their session tokens.
    pub fn auto_kick_disconnected(&mut self, timeout: Duration) -> Vec<(usize, Option<String>)> {
        let mut kicked = Vec::new();
        for i in 0..self.num_players {
            if let Some(dc_at) = self.players[i].disconnected_at
                && dc_at.elapsed() >= timeout
                && matches!(self.players[i].slot_type, PlayerSlotType::Human)
            {
                let token = self.players[i]
                    .session_token
                    .as_ref()
                    .map(|t| t.to_string());
                // Send kick notification
                let _ = self.broadcast_tx.send((
                    i,
                    crate::messages::ServerMessage::Kicked {
                        reason: "Disconnected for too long".to_string(),
                    },
                ));
                self.players[i] = PlayerSlot {
                    name: String::new(),
                    slot_type: PlayerSlotType::Empty,
                    session_token: None,
                    connected: false,
                    ip: None,
                    disconnected_at: None,
                    was_human: false,
                    latency_ms: None,
                    broadcast_lag_count: 0,
                    user_id: None,
                    account_id: None,
                    ready: false,
                };
                kicked.push((i, token));
            }
        }
        if !kicked.is_empty() {
            self.touch();
        }
        kicked
    }

    // -- Lobby ready-up methods --

    /// Set a player's lobby ready state.
    pub fn set_ready(&mut self, player_index: usize, ready: bool) -> Result<(), ServerError> {
        if self.phase != RoomPhase::Lobby {
            return Err(ServerError::NotInLobby);
        }
        if player_index >= self.num_players {
            return Err(ServerError::InvalidSlot(player_index));
        }
        if !matches!(self.players[player_index].slot_type, PlayerSlotType::Human) {
            return Err(ServerError::InvalidAction(
                "Only human players can ready up".to_string(),
            ));
        }
        self.players[player_index].ready = ready;
        self.touch();
        Ok(())
    }

    /// Reset all human players' ready state to false.
    /// Called when lobby settings change.
    pub(super) fn reset_ready(&mut self) {
        for player in &mut self.players {
            if matches!(player.slot_type, PlayerSlotType::Human) {
                player.ready = false;
            }
        }
    }

    /// Check if all players are ready to start.
    /// Host (creator) and bots are always considered ready.
    pub fn all_players_ready(&self) -> bool {
        self.players.iter().enumerate().all(|(i, p)| {
            i == self.creator || !matches!(p.slot_type, PlayerSlotType::Human) || p.ready
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;
    use crate::messages::SeatBot;
    use crate::session::SessionToken;
    use std::time::Instant;

    #[test]
    fn grandmaster_resize_checks_both_directions() {
        let mut room = test_room();
        room.set_num_players(2).unwrap();
        room.configure_slot(1, "Bot:Grandmaster").unwrap();
        room.set_num_players(3).unwrap();
        assert!(room.set_num_players(4).is_err());
        room.set_num_players(8).unwrap();
        assert!(room.set_num_players(7).is_err());
        assert_eq!(room.num_players, 8);
        room.configure_slot(1, "Bot:Greedy").unwrap();
        room.set_num_players(4).unwrap();
        assert!(room.configure_slot(1, "Bot:Grandmaster").is_err());
    }

    #[test]
    fn configure_slot_to_bot() {
        let mut room = test_room();
        room.configure_slot(1, "Bot:Greedy").unwrap();
        assert_eq!(
            room.players[1].slot_type,
            PlayerSlotType::Bot {
                strategy: "Greedy".to_string()
            }
        );
        assert_eq!(room.players[1].name, "Mia");
    }

    fn names(room: &Room) -> Vec<&str> {
        room.players.iter().map(|p| p.name.as_str()).collect()
    }

    #[test]
    fn bots_with_the_same_strategy_get_different_names() {
        let mut room = Room::new("TEST1".to_string(), "mia".to_string(), 8, None, 0, 0);
        for slot in 1..8 {
            room.configure_slot(slot, "Bot:Greedy").unwrap();
        }
        assert_eq!(
            names(&room),
            ["mia", "Leo", "Zoe", "Max", "Eva", "Sam", "Ivy", "Kai"]
        );
    }

    #[test]
    fn bot_keeps_its_name_when_its_strategy_or_other_seats_change() {
        let mut room = Room::new("TEST1".to_string(), "Alice".to_string(), 3, None, 0, 0);
        room.configure_slot(1, "Bot:Greedy").unwrap();
        room.configure_slot(2, "Bot:Greedy").unwrap();
        room.configure_slot(1, "Empty").unwrap();
        room.configure_slot(2, "Bot:Random").unwrap();
        assert_eq!(names(&room), ["Alice", "", "Leo"]);
    }

    #[test]
    fn bot_names_last_through_a_game_resume_and_rematch() {
        let mut room = Room::new("TEST1".to_string(), "Alice".to_string(), 3, None, 0, 0);
        room.configure_slot(1, "Bot:Greedy").unwrap();
        room.configure_slot(2, "Bot:Greedy").unwrap();
        room.start_game().unwrap();
        let (seats, config) = room.game_record.clone().unwrap();
        assert_eq!(config.player_names, ["Alice", "Mia", "Leo"]);
        let mut resumed = Room::from_active_game(&crate::resume::ActiveGameRoom {
            local_ref: room.game_id.unwrap(),
            room_code: room.code.clone(),
            rules_rev: skyjo_core::RULES_REV,
            engine_build: String::new(),
            seats,
            config,
            actions: Vec::new(),
        })
        .unwrap();
        assert_eq!(names(&resumed), ["Alice", "Mia", "Leo"]);
        assert_eq!(
            resumed.get_player_state(0).unwrap().player_names,
            ["Alice", "Mia", "Leo"]
        );
        resumed.phase = RoomPhase::GameOver;
        resumed.play_again().unwrap();
        assert_eq!(names(&resumed), ["Alice", "Mia", "Leo"]);
    }

    #[test]
    fn a_seat_held_for_someone_who_left_keeps_their_name() {
        let mut room = Room::new("TEST1".to_string(), "Mia".to_string(), 3, None, 0, 0);
        room.configure_slot(1, "Bot:Greedy").unwrap();
        room.convert_seat_to_bot(0, "Random");
        room.configure_slot(2, "Bot:Greedy").unwrap();
        assert_eq!(names(&room), ["Mia (Bot)", "Leo", "Zoe"]);
        assert_eq!(
            room.seat_bots()[0],
            Some(SeatBot {
                strategy: "Random".to_string(),
                stand_in: true
            })
        );
        room.reconnect_bot_to_human(0);
        assert_eq!(names(&room), ["Mia", "Leo", "Zoe"]);
    }

    #[test]
    fn saved_rooms_with_old_bot_names_get_new_ones() {
        let mut room = filled_room();
        room.players[1].name = "Bot (Random)".to_string();
        let room = Room::from_snapshot(room.to_snapshot());
        assert_eq!(names(&room), ["Alice", "Mia"]);
    }

    #[test]
    fn configure_slot_to_empty() {
        let mut room = test_room();
        room.configure_slot(1, "Bot:Random").unwrap();
        room.configure_slot(1, "Empty").unwrap();
        assert_eq!(room.players[1].slot_type, PlayerSlotType::Empty);
    }

    #[test]
    fn configure_slot_cannot_empty_creator() {
        let mut room = test_room();
        let err = room.configure_slot(0, "Empty").unwrap_err();
        assert_eq!(err, ServerError::CannotModifyCreator);
    }

    #[test]
    fn configure_slot_invalid_slot() {
        let mut room = test_room();
        let err = room.configure_slot(5, "Empty").unwrap_err();
        assert_eq!(err, ServerError::InvalidSlot(5));
    }

    #[test]
    fn configure_slot_unknown_type() {
        let mut room = test_room();
        let err = room.configure_slot(1, "Alien").unwrap_err();
        assert!(matches!(err, ServerError::InvalidAction(_)));
    }

    #[test]
    fn configure_slot_invalid_strategy() {
        let mut room = test_room();
        let err = room.configure_slot(1, "Bot:NonExistent").unwrap_err();
        assert!(matches!(err, ServerError::InvalidStrategy(_)));
    }

    #[test]
    fn configure_slot_rejects_during_game() {
        let mut room = ingame_room();
        let err = room.configure_slot(1, "Bot:Greedy").unwrap_err();
        assert_eq!(err, ServerError::NotInLobby);
    }

    #[test]
    fn set_num_players_increase() {
        let mut room = test_room();
        room.set_num_players(4).unwrap();
        assert_eq!(room.num_players, 4);
        assert_eq!(room.players.len(), 4);
        assert_eq!(room.players[2].slot_type, PlayerSlotType::Empty);
        assert_eq!(room.players[3].slot_type, PlayerSlotType::Empty);
    }

    #[test]
    fn set_num_players_decrease_empty_slots() {
        let mut room = test_room();
        room.set_num_players(4).unwrap();
        room.set_num_players(2).unwrap();
        assert_eq!(room.num_players, 2);
        assert_eq!(room.players.len(), 2);
    }

    #[test]
    fn set_num_players_cannot_decrease_below_occupied() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 3, None, 0, 0);
        room.configure_slot(2, "Bot:Random").unwrap();
        let err = room.set_num_players(2).unwrap_err();
        assert_eq!(err, ServerError::SlotOccupied);
    }

    #[test]
    fn set_num_players_invalid_below_2() {
        let mut room = test_room();
        let err = room.set_num_players(1).unwrap_err();
        assert_eq!(err, ServerError::InvalidNumPlayers);
    }

    #[test]
    fn set_num_players_invalid_above_8() {
        let mut room = test_room();
        let err = room.set_num_players(9).unwrap_err();
        assert_eq!(err, ServerError::InvalidNumPlayers);
    }

    #[test]
    fn set_num_players_rejects_during_game() {
        let mut room = ingame_room();
        let err = room.set_num_players(3).unwrap_err();
        assert_eq!(err, ServerError::NotInLobby);
    }

    // ========================================================================
    // Player Management
    // ========================================================================

    #[test]
    fn kick_player_removes_and_returns_token() {
        let mut room = test_room();
        // Add a human to slot 1 by simulating a join
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
            slot_type: PlayerSlotType::Human,
            session_token: Some(SessionToken::new()),
            connected: true,
            ip: Some("1.2.3.4".to_string()),
            disconnected_at: None,
            was_human: false,
            latency_ms: None,
            broadcast_lag_count: 0,
            user_id: None,
            account_id: None,
            ready: false,
        };

        let token = room.kick_player(1).unwrap();
        assert!(token.is_some());
        assert_eq!(room.players[1].slot_type, PlayerSlotType::Empty);
        assert_eq!(room.players[1].name, "");
    }

    #[test]
    fn kick_player_rejects_creator() {
        let mut room = test_room();
        let err = room.kick_player(0).unwrap_err();
        assert_eq!(err, ServerError::CannotModifyCreator);
    }

    #[test]
    fn kick_player_rejects_empty_slot() {
        let mut room = test_room();
        let err = room.kick_player(1).unwrap_err();
        assert_eq!(err, ServerError::SlotEmpty);
    }

    #[test]
    fn kick_player_rejects_invalid_slot() {
        let mut room = test_room();
        let err = room.kick_player(10).unwrap_err();
        assert_eq!(err, ServerError::InvalidSlot(10));
    }

    #[test]
    fn kick_player_rejects_during_game() {
        let mut room = ingame_room();
        let err = room.kick_player(1).unwrap_err();
        assert_eq!(err, ServerError::NotInLobby);
    }

    #[test]
    fn ban_player_adds_ip_to_banned_list() {
        let mut room = test_room();
        room.players[0].ip = Some("10.0.0.1".to_string());
        room.players[1] = PlayerSlot {
            name: "Eve".to_string(),
            slot_type: PlayerSlotType::Human,
            session_token: Some(SessionToken::new()),
            connected: true,
            ip: Some("10.0.0.2".to_string()),
            disconnected_at: None,
            was_human: false,
            latency_ms: None,
            broadcast_lag_count: 0,
            user_id: None,
            account_id: None,
            ready: false,
        };

        room.ban_player(1).unwrap();
        assert!(room.is_ip_banned("10.0.0.2"));
        assert_eq!(room.players[1].slot_type, PlayerSlotType::Empty);
    }

    #[test]
    fn ban_player_rejects_same_ip_as_creator() {
        let mut room = test_room();
        room.players[0].ip = Some("10.0.0.1".to_string());
        room.players[1] = PlayerSlot {
            name: "Eve".to_string(),
            slot_type: PlayerSlotType::Human,
            session_token: None,
            connected: true,
            ip: Some("10.0.0.1".to_string()),
            disconnected_at: None,
            was_human: false,
            latency_ms: None,
            broadcast_lag_count: 0,
            user_id: None,
            account_id: None,
            ready: false,
        };

        let err = room.ban_player(1).unwrap_err();
        assert_eq!(err, ServerError::CannotBanSameIp);
    }

    #[test]
    fn ban_player_rejects_creator() {
        let mut room = test_room();
        let err = room.ban_player(0).unwrap_err();
        assert_eq!(err, ServerError::CannotModifyCreator);
    }

    #[test]
    fn promote_host_changes_creator() {
        let mut room = test_room();
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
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
            ready: false,
        };
        room.promote_host(1).unwrap();
        assert_eq!(room.creator, 1);
    }

    #[test]
    fn promote_host_rejects_bot() {
        let mut room = test_room();
        room.configure_slot(1, "Bot:Random").unwrap();
        let err = room.promote_host(1).unwrap_err();
        assert!(matches!(err, ServerError::InvalidAction(_)));
    }

    #[test]
    fn promote_host_rejects_invalid_slot() {
        let mut room = test_room();
        let err = room.promote_host(10).unwrap_err();
        assert_eq!(err, ServerError::InvalidSlot(10));
    }

    #[test]
    fn auto_promote_host_selects_next_connected_human() {
        let mut room = Room::new("R".to_string(), "Alice".to_string(), 3, None, 0, 0);
        room.players[0].connected = false; // host disconnected
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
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
            ready: false,
        };
        room.players[2] = PlayerSlot {
            name: "Charlie".to_string(),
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
            ready: false,
        };

        let promoted = room.auto_promote_host();
        assert!(promoted);
        assert_eq!(room.creator, 1);
    }

    #[test]
    fn auto_promote_host_returns_false_if_host_connected() {
        let mut room = test_room();
        room.players[0].connected = true;
        assert!(!room.auto_promote_host());
    }

    #[test]
    fn auto_promote_host_returns_false_if_no_connected_humans() {
        let mut room = test_room();
        room.players[0].connected = false;
        // Slot 1 is empty, no connected humans to promote
        assert!(!room.auto_promote_host());
    }

    #[test]
    fn auto_promote_host_skips_bots() {
        let mut room = Room::new("R".to_string(), "Alice".to_string(), 3, None, 0, 0);
        room.players[0].connected = false;
        room.configure_slot(1, "Bot:Random").unwrap();
        room.players[2] = PlayerSlot {
            name: "Human2".to_string(),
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
            ready: false,
        };

        let promoted = room.auto_promote_host();
        assert!(promoted);
        assert_eq!(room.creator, 2); // Skipped the bot at slot 1
    }

    #[test]
    fn next_available_slot_finds_empty() {
        let room = test_room();
        assert_eq!(room.next_available_slot(), Some(1));
    }

    #[test]
    fn next_available_slot_falls_back_to_bot() {
        let mut room = test_room();
        room.configure_slot(1, "Bot:Random").unwrap();
        // No empty slots, should find the bot slot
        assert_eq!(room.next_available_slot(), Some(1));
    }

    #[test]
    fn next_available_slot_returns_none_when_all_human() {
        let mut room = test_room();
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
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
            ready: false,
        };
        assert_eq!(room.next_available_slot(), None);
    }

    #[test]
    fn all_slots_filled_true_when_full() {
        let room = filled_room();
        assert!(room.all_slots_filled());
    }

    #[test]
    fn all_slots_filled_false_with_empty() {
        let room = test_room();
        assert!(!room.all_slots_filled());
    }

    #[test]
    fn auto_kick_disconnected_removes_timed_out_players() {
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

        let kicked = room.auto_kick_disconnected(Duration::from_secs(60));
        assert_eq!(kicked.len(), 1);
        assert_eq!(kicked[0].0, 1);
        assert_eq!(room.players[1].slot_type, PlayerSlotType::Empty);
    }

    #[test]
    fn auto_kick_disconnected_skips_recently_disconnected() {
        let mut room = Room::new("R".to_string(), "Alice".to_string(), 3, None, 0, 0);
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
            slot_type: PlayerSlotType::Human,
            session_token: Some(SessionToken::new()),
            connected: false,
            ip: None,
            disconnected_at: Some(Instant::now()),
            was_human: false,
            latency_ms: None,
            broadcast_lag_count: 0,
            user_id: None,
            account_id: None,
            ready: false,
        };

        let kicked = room.auto_kick_disconnected(Duration::from_secs(60));
        assert!(kicked.is_empty());
        assert_eq!(room.players[1].slot_type, PlayerSlotType::Human);
    }

    // ========================================================================
    // Lobby Ready-Up
    // ========================================================================

    #[test]
    fn set_ready_in_lobby() {
        let mut room = test_room();
        // Slot 1 as human
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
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
            ready: false,
        };
        room.set_ready(1, true).unwrap();
        assert!(room.players[1].ready);
        room.set_ready(1, false).unwrap();
        assert!(!room.players[1].ready);
    }

    #[test]
    fn set_ready_rejects_during_game() {
        let mut room = ingame_room();
        let err = room.set_ready(0, true).unwrap_err();
        assert_eq!(err, ServerError::NotInLobby);
    }

    #[test]
    fn set_ready_rejects_bot_slot() {
        let mut room = filled_room();
        let err = room.set_ready(1, true).unwrap_err();
        assert!(matches!(err, ServerError::InvalidAction(_)));
    }

    #[test]
    fn set_ready_rejects_invalid_slot() {
        let mut room = test_room();
        let err = room.set_ready(10, true).unwrap_err();
        assert_eq!(err, ServerError::InvalidSlot(10));
    }

    #[test]
    fn start_game_rejects_not_all_ready() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 2, None, 0, 0);
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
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
            ready: false,
        };
        let err = room.start_game().unwrap_err();
        assert_eq!(err, ServerError::NotAllReady);
    }

    #[test]
    fn start_game_host_always_ready() {
        let mut room = filled_room();
        // Host (creator) hasn't explicitly readied, but should be considered ready
        assert!(!room.players[0].ready);
        assert!(room.all_players_ready());
        room.start_game().unwrap();
        assert_eq!(room.phase, RoomPhase::InGame);
    }

    #[test]
    fn settings_change_resets_ready() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 3, None, 0, 0);
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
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
        assert!(room.players[1].ready);

        // set_rules resets ready
        room.set_rules("Standard").unwrap();
        assert!(!room.players[1].ready);

        // Re-ready and test set_num_players
        room.players[1].ready = true;
        room.set_num_players(4).unwrap();
        assert!(!room.players[1].ready);

        // Re-ready and test set_turn_timer
        room.players[1].ready = true;
        room.set_turn_timer(Some(30)).unwrap();
        assert!(!room.players[1].ready);

        // Re-ready and test configure_slot
        room.players[1].ready = true;
        room.configure_slot(2, "Bot:Random").unwrap();
        assert!(!room.players[1].ready);

        // Re-ready and test set_disconnect_bot_timeout
        room.players[1].ready = true;
        room.set_disconnect_bot_timeout(Some(120)).unwrap();
        assert!(!room.players[1].ready);
    }

    #[test]
    fn lobby_state_includes_ready() {
        let room = filled_room();
        let state = room.lobby_state();
        // Creator (slot 0) is always ready
        assert!(state.players[0].ready);
        // Bot (slot 1) is always ready
        assert!(state.players[1].ready);
    }

    #[test]
    fn lobby_state_human_not_ready_by_default() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 2, None, 0, 0);
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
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
            ready: false,
        };
        let state = room.lobby_state();
        assert!(state.players[0].ready); // creator
        assert!(!state.players[1].ready); // non-host human
    }

    #[test]
    fn promote_host_makes_new_host_auto_ready() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 3, None, 0, 0);
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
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
            ready: false,
        };
        room.configure_slot(2, "Bot:Random").unwrap();

        // Bob is not ready, but after promotion he's the host = auto-ready
        assert!(!room.players[1].ready);
        room.promote_host(1).unwrap();
        assert_eq!(room.creator, 1);

        // all_players_ready: new host (1) auto-ready, old host (0) not ready
        assert!(!room.all_players_ready());
        // Old host needs to ready up
        room.set_ready(0, true).unwrap();
        assert!(room.all_players_ready());
    }

    #[test]
    fn all_players_ready_with_multiple_humans() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 4, None, 0, 0);
        for i in 1..4 {
            room.players[i] = PlayerSlot {
                name: format!("Player{i}"),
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
                ready: false,
            };
        }
        // Only host is auto-ready
        assert!(!room.all_players_ready());

        // Ready up one at a time
        room.set_ready(1, true).unwrap();
        assert!(!room.all_players_ready());
        room.set_ready(2, true).unwrap();
        assert!(!room.all_players_ready());
        room.set_ready(3, true).unwrap();
        assert!(room.all_players_ready());

        // Un-ready one player
        room.set_ready(2, false).unwrap();
        assert!(!room.all_players_ready());
    }

    #[test]
    fn set_ready_for_empty_slot_fails() {
        let mut room = test_room();
        let err = room.set_ready(1, true).unwrap_err();
        // Slot 1 is Empty, not Human
        assert!(matches!(err, ServerError::InvalidAction(_)));
    }

    #[test]
    fn ready_state_preserved_across_game_restart() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 2, None, 0, 0);
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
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
        // Start and play through a game
        room.start_game().unwrap();
        play_until_game_over(&mut room);
        room.play_again().unwrap();

        // After returning to lobby, ready state should still be what it was
        // (settings haven't changed, so ready doesn't reset)
        assert!(room.players[1].ready);
    }

    #[test]
    fn lobby_state_ready_after_set_ready() {
        let mut room = Room::new("R".to_string(), "A".to_string(), 2, None, 0, 0);
        room.players[1] = PlayerSlot {
            name: "Bob".to_string(),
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
            ready: false,
        };

        let state = room.lobby_state();
        assert!(!state.players[1].ready);

        room.set_ready(1, true).unwrap();
        let state = room.lobby_state();
        assert!(state.players[1].ready);
    }
}
