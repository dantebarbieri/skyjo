//! Rooms that outlive the process: from a snapshot, or from the log of an active game.

use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::{PlayerSlot, Room, RoomPhase};
use crate::messages::PlayerSlotType;
use crate::resume::ResumeError;

/// Serializable room snapshot for persistence (crash recovery).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomSnapshot {
    pub code: String,
    pub phase: RoomPhase,
    pub num_players: usize,
    pub creator: usize,
    pub players: Vec<PlayerSlotSnapshot>,
    pub rules_name: String,
    pub turn_timer_secs: Option<u64>,
    pub disconnect_bot_timeout_secs: Option<u32>,
    /// Full game state (via `get_full_state()`) if a game is active.
    pub game_state_json: Option<String>,
    pub banned_ips: Vec<String>,
    pub last_winners: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub party_id: Option<uuid::Uuid>,
}

/// Serializable snapshot of a player slot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerSlotSnapshot {
    pub name: String,
    pub slot_type: PlayerSlotType,
    pub was_human: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<uuid::Uuid>,
}

impl Room {
    /// Rebuild an in-progress room from its durable log after a restart.
    ///
    /// Every seat comes back disconnected. Human seats keep their slot so the
    /// original session token (matched by hash) reconnects them.
    pub fn from_active_game(record: &crate::resume::ActiveGameRoom) -> Result<Self, ResumeError> {
        let game = crate::resume::rebuild_game(&record.config, record.rules_rev, &record.actions)?;
        let config = &record.config;
        if record.seats.len() != config.num_players {
            return Err(ResumeError::BadLog(format!(
                "{} seats for {} players",
                record.seats.len(),
                config.num_players
            )));
        }

        let (broadcast_tx, _) = broadcast::channel(256);
        let now = Instant::now();
        let players = record
            .seats
            .iter()
            .map(|s| {
                let human = matches!(s.slot_type, PlayerSlotType::Human);
                PlayerSlot {
                    name: s.name.clone(),
                    slot_type: s.slot_type.clone(),
                    session_token: None,
                    connected: false,
                    ip: None,
                    // Disconnect grace measures from the restart.
                    disconnected_at: human.then_some(now),
                    was_human: s.was_human,
                    latency_ms: None,
                    broadcast_lag_count: 0,
                    user_id: s.user_id,
                    account_id: s.account_id,
                    ready: false,
                }
            })
            .collect();

        let mut room = Room {
            code: record.room_code.clone(),
            phase: RoomPhase::InGame,
            num_players: config.num_players,
            rules_name: config.rules_name.clone(),
            creator: config.creator,
            players,
            game: Some(game),
            last_activity: now,
            broadcast_tx,
            player_txs: vec![None; config.num_players],
            banned_ips: config.banned_ips.clone(),
            last_winners: Vec::new(),
            turn_timer_secs: config.turn_timer_secs,
            turn_start: None,
            genetic_genome: config.genetic_genome.clone(),
            genetic_games_trained: config.genetic_games_trained,
            genetic_generation: config.genetic_generation,
            disconnect_bot_timeout_secs: config.disconnect_bot_timeout_secs,
            game_id: Some(record.local_ref),
            game_seed: Some(config.seed),
            round_ready: Vec::new(),
            action_log: record.actions.clone(),
            committed_actions: record.actions.len(),
            game_record: Some((record.seats.clone(), config.clone())),
            ledger_open: false,
            account_kinds: Default::default(),
            matchmaking: config
                .queue
                .as_ref()
                .map(crate::matchmaking::Matchmade::resumed),
            party_id: config.party_id,
        };
        if matches!(
            room.game.as_ref().map(|g| g.get_action_needed()),
            Some(skyjo_core::ActionNeeded::RoundOver { .. })
        ) {
            room.init_round_ready();
        }
        // The realtime turn timer restarts in full for the current turn.
        room.reset_turn_start();
        Ok(room)
    }

    /// Create a serializable snapshot of this room for crash recovery.
    pub fn to_snapshot(&self) -> RoomSnapshot {
        let players = self
            .players
            .iter()
            .map(|p| PlayerSlotSnapshot {
                name: p.name.clone(),
                slot_type: p.slot_type.clone(),
                was_human: p.was_human,
                account_id: p.account_id,
            })
            .collect();

        // Serialize the full game state if a game is active
        let game_state_json = self.game.as_ref().and_then(|g| {
            let state = g.get_full_state();
            serde_json::to_string(&state).ok()
        });

        RoomSnapshot {
            code: self.code.clone(),
            phase: self.phase.clone(),
            num_players: self.num_players,
            creator: self.creator,
            players,
            rules_name: self.rules_name.clone(),
            turn_timer_secs: self.turn_timer_secs,
            disconnect_bot_timeout_secs: self.disconnect_bot_timeout_secs,
            game_state_json,
            banned_ips: self.banned_ips.clone(),
            last_winners: self.last_winners.clone(),
            party_id: self.party_id,
        }
    }

    /// Restore a room from a snapshot. Game state is NOT restored (too complex
    /// to reconstruct `InteractiveGame` from a state snapshot). The room is
    /// placed back in Lobby phase so players can start a new game.
    ///
    /// Snapshots hold no session tokens, so nobody can return to an anonymous
    /// seat. Party rooms free those seats: their players rejoin with the link.
    pub fn from_snapshot(snapshot: RoomSnapshot) -> Self {
        let (broadcast_tx, _) = broadcast::channel(256);

        let mut players: Vec<PlayerSlot> = snapshot
            .players
            .iter()
            .map(|ps| PlayerSlot {
                name: ps.name.clone(),
                slot_type: ps.slot_type.clone(),
                session_token: None,
                connected: false,
                ip: None,
                disconnected_at: None,
                was_human: ps.was_human,
                latency_ms: None,
                broadcast_lag_count: 0,
                user_id: None,
                account_id: ps.account_id,
                ready: false,
            })
            .collect();

        let mut creator = snapshot.creator;
        if snapshot.party_id.is_some() {
            for p in &mut players {
                if p.slot_type == PlayerSlotType::Human && p.account_id.is_none() {
                    p.name.clear();
                    p.slot_type = PlayerSlotType::Empty;
                }
            }
            if players[creator].slot_type == PlayerSlotType::Empty {
                let first = |t| players.iter().position(|p| p.slot_type == t);
                creator = first(PlayerSlotType::Human)
                    .or_else(|| first(PlayerSlotType::Empty))
                    .unwrap_or(creator);
            }
        }

        let mut room = Room {
            code: snapshot.code,
            // Always restore to Lobby — game state isn't fully restorable
            phase: RoomPhase::Lobby,
            num_players: snapshot.num_players,
            rules_name: snapshot.rules_name,
            creator,
            players,
            game: None,
            last_activity: Instant::now(),
            broadcast_tx,
            banned_ips: snapshot.banned_ips,
            last_winners: snapshot.last_winners,
            turn_timer_secs: snapshot.turn_timer_secs,
            turn_start: None,
            genetic_genome: None,
            genetic_games_trained: 0,
            genetic_generation: 0,
            disconnect_bot_timeout_secs: snapshot.disconnect_bot_timeout_secs,
            player_txs: vec![None; snapshot.num_players],
            game_id: None,
            game_seed: None,
            round_ready: Vec::new(),
            action_log: Vec::new(),
            committed_actions: 0,
            game_record: None,
            ledger_open: false,
            account_kinds: Default::default(),
            matchmaking: None,
            party_id: snapshot.party_id,
        };
        room.name_bots();
        room
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;

    // ========================================================================
    // Room Snapshot
    // ========================================================================

    #[test]
    fn room_snapshot_round_trip() {
        let room = test_room();
        let snapshot = room.to_snapshot();
        let json = serde_json::to_string(&snapshot).unwrap();
        let restored: RoomSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.code, "TEST1");
        assert_eq!(restored.num_players, 2);
        assert_eq!(restored.phase, RoomPhase::Lobby);
        assert_eq!(restored.creator, 0);
        assert_eq!(restored.players.len(), 2);
        assert_eq!(restored.players[0].name, "Alice");
        assert_eq!(restored.players[0].slot_type, PlayerSlotType::Human);
        assert_eq!(restored.players[1].slot_type, PlayerSlotType::Empty);
        assert_eq!(restored.rules_name, "Standard");
        assert!(restored.game_state_json.is_none());
    }

    #[test]
    fn room_snapshot_captures_phase() {
        let room = ingame_room();
        let snapshot = room.to_snapshot();
        assert_eq!(snapshot.phase, RoomPhase::InGame);
        // Should have game state JSON when in-game
        assert!(snapshot.game_state_json.is_some());
    }

    #[test]
    fn room_snapshot_captures_banned_ips() {
        let mut room = test_room();
        room.banned_ips.push("1.2.3.4".to_string());
        let snapshot = room.to_snapshot();
        assert_eq!(snapshot.banned_ips, vec!["1.2.3.4".to_string()]);
    }

    #[test]
    fn room_snapshot_captures_settings() {
        let mut room = test_room();
        room.set_turn_timer(Some(30)).unwrap();
        room.set_disconnect_bot_timeout(Some(120)).unwrap();
        let snapshot = room.to_snapshot();
        assert_eq!(snapshot.turn_timer_secs, Some(30));
        assert_eq!(snapshot.disconnect_bot_timeout_secs, Some(120));
    }

    #[test]
    fn room_from_snapshot_restores_to_lobby() {
        // Create an in-game room, snapshot it, restore — should be in Lobby
        let room = ingame_room();
        let snapshot = room.to_snapshot();
        assert_eq!(snapshot.phase, RoomPhase::InGame);

        let restored = Room::from_snapshot(snapshot);
        assert_eq!(restored.phase, RoomPhase::Lobby);
        assert!(restored.game.is_none());
        assert_eq!(restored.code, room.code);
        assert_eq!(restored.num_players, room.num_players);
        assert_eq!(restored.rules_name, room.rules_name);
    }

    #[test]
    fn room_from_snapshot_restores_players() {
        let mut room = test_room();
        room.configure_slot(1, "Bot:Random").unwrap();
        let snapshot = room.to_snapshot();
        let restored = Room::from_snapshot(snapshot);
        assert_eq!(restored.players[0].name, "Alice");
        assert_eq!(restored.players[0].slot_type, PlayerSlotType::Human);
        assert_eq!(
            restored.players[1].slot_type,
            PlayerSlotType::Bot {
                strategy: "Random".to_string()
            }
        );
        // Connection state is NOT restored
        assert!(!restored.players[0].connected);
        assert!(restored.players[0].session_token.is_none());
    }

    #[test]
    fn room_from_snapshot_preserves_banned_ips() {
        let mut room = test_room();
        room.banned_ips.push("10.0.0.1".to_string());
        let snapshot = room.to_snapshot();
        let restored = Room::from_snapshot(snapshot);
        assert_eq!(restored.banned_ips, vec!["10.0.0.1".to_string()]);
    }

    #[test]
    fn room_snapshot_game_state_json_is_valid() {
        let room = ingame_room();
        let snapshot = room.to_snapshot();
        let json = snapshot.game_state_json.unwrap();
        // Should be valid InteractiveGameState JSON
        let state: skyjo_core::InteractiveGameState = serde_json::from_str(&json).unwrap();
        assert_eq!(state.num_players, 2);
    }
}
