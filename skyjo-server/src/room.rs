mod play;
mod presence;
mod seats;
mod send;
mod snapshot;
#[cfg(test)]
mod testing;

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, broadcast};

use skyjo_core::InteractiveGame;

use crate::error::ServerError;
use crate::messages::{LobbyPlayer, PlayerSlotType, RoomLobbyState, SeatBot, ServerMessage};
use crate::resume::{GameRoomConfig, LoggedAction, SeatRecord};
use crate::session::SessionToken;
use crate::strategies::{available_rules, make_rules};

pub use snapshot::{PlayerSlotSnapshot, RoomSnapshot};

/// Rated disconnect grace while it's the player's turn (§9.3).
pub const RATED_TURN_GRACE: Duration = Duration::from_secs(120);
/// Rated disconnect grace otherwise (§9.3).
pub const RATED_IDLE_GRACE: Duration = Duration::from_secs(300);
/// Strategy that takes over a forfeited rated seat (the default bot).
pub const RATED_TAKEOVER_STRATEGY: &str = "Greedy";

/// How long an absent player keeps their seat in a party lobby. People leave the
/// page to send the link on; the host can still kick them sooner.
pub const PARTY_LOBBY_GRACE: Duration = Duration::from_secs(600);

/// Most seats a room can have.
pub const MAX_PLAYERS: usize = 8;

/// Room lifecycle state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RoomPhase {
    Lobby,
    InGame,
    GameOver,
}

/// A player slot in the room.
#[derive(Debug, Clone)]
pub struct PlayerSlot {
    pub name: String,
    pub slot_type: PlayerSlotType,
    pub session_token: Option<SessionToken>,
    pub connected: bool,
    /// IP address of the connected player (never exposed to clients).
    pub ip: Option<String>,
    /// When this player disconnected (for auto-kick timer).
    pub disconnected_at: Option<Instant>,
    /// True if this bot was converted from a disconnected human player.
    pub was_human: bool,
    /// Last measured ping round-trip time in milliseconds.
    pub latency_ms: Option<u32>,
    /// Number of broadcast lag events (channel overflow).
    pub broadcast_lag_count: u32,
    /// Who had the seat in a room from when Skyjo had its own login. No longer set.
    pub user_id: Option<uuid::Uuid>,
    /// Shared account bound to this seat (accounts mode only).
    pub account_id: Option<uuid::Uuid>,
    /// Whether this player has readied up in the lobby.
    pub ready: bool,
}

/// A game room holding all state for one multiplayer session.
pub struct Room {
    pub code: String,
    pub phase: RoomPhase,
    pub num_players: usize,
    pub rules_name: String,
    pub creator: usize,
    pub players: Vec<PlayerSlot>,
    pub game: Option<InteractiveGame>,
    pub last_activity: Instant,
    /// Broadcast channel for sending messages to all connected WebSocket handlers.
    pub broadcast_tx: broadcast::Sender<(usize, ServerMessage)>,
    /// Per-player message senders for targeted messages.
    /// None if the player is not connected.
    pub(crate) player_txs: Vec<Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>>,
    /// Banned IP addresses (never exposed to clients).
    pub banned_ips: Vec<String>,
    /// Winners from the last completed game (for crown display in lobby).
    pub last_winners: Vec<usize>,
    /// Turn timer: seconds per human turn, or None for unlimited.
    pub turn_timer_secs: Option<u64>,
    /// When the current human player's turn started (for timeout tracking).
    pub turn_start: Option<Instant>,
    /// Cached best genetic genome for constructing GeneticStrategy bots.
    pub genetic_genome: Option<Vec<f32>>,
    /// Number of games the genetic model has been trained on.
    pub genetic_games_trained: usize,
    /// Current generation of the genetic model.
    pub genetic_generation: usize,
    /// Seconds before a disconnected player is converted to a bot during a game.
    /// None means use the default (60 seconds).
    pub disconnect_bot_timeout_secs: Option<u32>,
    /// Unique ID for the current game (for persistence tracking).
    pub game_id: Option<uuid::Uuid>,
    /// Seed used for the current game's RNG.
    pub game_seed: Option<u64>,
    /// Per-player ready state for round continuation.
    /// Populated when the game enters `RoundOver` state; bots are auto-ready.
    pub round_ready: Vec<bool>,
    /// Every action applied to the current game, in order (see [`crate::resume`]).
    pub action_log: Vec<LoggedAction>,
    /// How many `action_log` entries are committed to the database.
    pub committed_actions: usize,
    /// Seats and configuration captured at game start, stored with the log.
    pub game_record: Option<(Vec<SeatRecord>, GameRoomConfig)>,
    /// Whether the current game has an open shared-accounts ledger match, so
    /// its final commit must report the result in the same transaction.
    pub ledger_open: bool,
    /// Kinds of the shared accounts seen in this room (from their tokens).
    pub account_kinds: std::collections::HashMap<uuid::Uuid, game_accounts::AccountKind>,
    /// Set for rooms created by the accounts matchmaker (design §10.2). Such
    /// rooms are reserved for their seated accounts and cannot be reconfigured.
    pub matchmaking: Option<crate::matchmaking::Matchmade>,
    /// The party link this room was opened from (see [`crate::open_party`]).
    pub party_id: Option<uuid::Uuid>,
}

/// Validate and sanitize a player name.
/// Trims whitespace, rejects empty names and names longer than 32 characters.
pub fn validate_player_name(name: &str) -> Result<String, ServerError> {
    let trimmed = name.trim().to_string();
    if trimmed.is_empty() {
        return Err(ServerError::PlayerNameEmpty);
    }
    if trimmed.chars().count() > 32 {
        return Err(ServerError::PlayerNameTooLong);
    }
    Ok(trimmed)
}

/// Validate a room code format: exactly 6 uppercase alphanumeric characters,
/// excluding I and O.
pub fn validate_room_code(code: &str) -> Result<(), ServerError> {
    let valid_chars: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    if code.len() != 6 || !code.bytes().all(|b| valid_chars.contains(&b)) {
        return Err(ServerError::RoomCodeInvalid);
    }
    Ok(())
}

impl Room {
    pub fn new(
        code: String,
        creator_name: String,
        num_players: usize,
        rules: Option<String>,
        genetic_games_trained: usize,
        genetic_generation: usize,
    ) -> Self {
        let (broadcast_tx, _) = broadcast::channel(256);

        let rules_name = rules.unwrap_or_else(|| "Standard".to_string());

        let mut players = Vec::with_capacity(num_players);
        // Creator is player 0
        players.push(PlayerSlot {
            name: creator_name,
            slot_type: PlayerSlotType::Human,
            session_token: None, // Set after creation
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
        // Remaining slots are empty
        for _ in 1..num_players {
            players.push(PlayerSlot {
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

        Room {
            code,
            phase: RoomPhase::Lobby,
            num_players,
            rules_name,
            creator: 0,
            players,
            game: None,
            last_activity: Instant::now(),
            broadcast_tx,
            player_txs: vec![None; num_players],
            banned_ips: Vec::new(),
            last_winners: Vec::new(),
            turn_timer_secs: Some(60),
            turn_start: None,
            genetic_genome: None,
            genetic_games_trained,
            genetic_generation,
            disconnect_bot_timeout_secs: None,
            game_id: None,
            game_seed: None,
            round_ready: Vec::new(),
            action_log: Vec::new(),
            committed_actions: 0,
            game_record: None,
            ledger_open: false,
            account_kinds: Default::default(),
            matchmaking: None,
            party_id: None,
        }
    }

    /// Check if an IP is banned from this room.
    pub fn is_ip_banned(&self, ip: &str) -> bool {
        self.banned_ips.iter().any(|b| b == ip)
    }

    pub fn touch(&mut self) {
        self.last_activity = Instant::now();
    }

    /// Valid state transitions:
    ///   Lobby → InGame (start_game)
    ///   InGame → GameOver (game ends)
    ///   GameOver → Lobby (return_to_lobby / play_again)
    ///
    /// Returns error if the transition is invalid.
    fn transition(&mut self, new_phase: RoomPhase) -> Result<(), ServerError> {
        let valid = matches!(
            (&self.phase, &new_phase),
            (RoomPhase::Lobby, RoomPhase::InGame)
                | (RoomPhase::InGame, RoomPhase::GameOver)
                | (RoomPhase::GameOver, RoomPhase::Lobby)
        );

        if !valid {
            tracing::warn!(
                from = ?self.phase,
                to = ?new_phase,
                room = %self.code,
                "invalid_room_transition"
            );
            return Err(ServerError::InvalidAction(format!(
                "Cannot transition from {:?} to {:?}",
                self.phase, new_phase
            )));
        }

        tracing::info!(
            from = ?self.phase,
            to = ?new_phase,
            room = %self.code,
            "room_transition"
        );
        self.phase = new_phase;
        self.touch();
        Ok(())
    }

    /// The finished game's `local_ref`, if this seat's account played in it and
    /// so may share its replay.
    pub fn replay_ref(&self, slot: usize) -> Option<uuid::Uuid> {
        let (seats, _) = self.game_record.as_ref()?;
        let account = self.players.get(slot)?.account_id;
        let played = seats
            .iter()
            .any(|s| s.seat == slot && crate::accounts::is_human(s) && s.account_id == account);
        self.game_id
            .filter(|_| self.phase == RoomPhase::GameOver && account.is_some() && played)
    }

    /// The bot playing each seat, for display during a game.
    pub fn seat_bots(&self) -> Vec<Option<SeatBot>> {
        self.players
            .iter()
            .map(|p| match &p.slot_type {
                PlayerSlotType::Bot { strategy } => Some(SeatBot {
                    strategy: strategy.clone(),
                    stand_in: p.was_human,
                }),
                _ => None,
            })
            .collect()
    }

    /// Change the rule set (lobby only).
    pub fn set_rules(&mut self, rules: &str) -> Result<(), ServerError> {
        if self.phase != RoomPhase::Lobby {
            return Err(ServerError::NotInLobby);
        }
        // Validate the rules name
        make_rules(rules)?;
        self.rules_name = rules.to_string();
        self.reset_ready();
        self.touch();
        Ok(())
    }

    /// Set the turn timer (lobby only, creator only).
    pub fn set_turn_timer(&mut self, secs: Option<u64>) -> Result<(), ServerError> {
        if self.phase != RoomPhase::Lobby {
            return Err(ServerError::NotInLobby);
        }
        // Validate: must be None (unlimited) or within 10–300 seconds
        if let Some(s) = secs
            && !(10..=300).contains(&s)
        {
            return Err(ServerError::InvalidTurnTimer);
        }
        self.turn_timer_secs = secs;
        self.reset_ready();
        self.touch();
        Ok(())
    }

    /// The seat bound to this shared account, if any.
    pub fn account_seat(&self, account_id: uuid::Uuid) -> Option<usize> {
        self.players
            .iter()
            .take(self.num_players)
            .position(|p| p.account_id == Some(account_id))
    }

    /// Remember an account's kind (from its verified token), also on the
    /// current game's seat record.
    pub fn note_account_kind(&mut self, account_id: uuid::Uuid, kind: game_accounts::AccountKind) {
        if let Some((seats, _)) = self.game_record.as_mut() {
            for seat in seats
                .iter_mut()
                .filter(|s| s.account_id == Some(account_id))
            {
                seat.account_kind = Some(kind.clone());
            }
        }
        self.account_kinds.insert(account_id, kind);
    }

    /// Build the lobby state for broadcasting.
    pub fn lobby_state(&self) -> RoomLobbyState {
        let creator_ip = self.players[self.creator].ip.as_deref();
        let players: Vec<LobbyPlayer> = self
            .players
            .iter()
            .enumerate()
            .map(|(i, p)| {
                // For human players (not creator), check if they share an IP with the host
                let shares_ip = if i != self.creator && matches!(p.slot_type, PlayerSlotType::Human)
                {
                    match (&p.ip, creator_ip) {
                        (Some(pip), Some(cip)) => Some(pip.as_str() == cip),
                        _ => None,
                    }
                } else {
                    None
                };
                let disconnect_secs = p.disconnected_at.map(|t| t.elapsed().as_secs());
                // Host and bots are always considered ready
                let ready =
                    i == self.creator || !matches!(p.slot_type, PlayerSlotType::Human) || p.ready;
                LobbyPlayer {
                    slot: i,
                    name: p.name.clone(),
                    player_type: p.slot_type.clone(),
                    connected: p.connected,
                    ready,
                    shares_ip_with_host: shares_ip,
                    disconnect_secs,
                    latency_ms: p.latency_ms,
                    broadcast_lag_count: p.broadcast_lag_count,
                }
            })
            .collect();

        // Calculate idle timeout: rooms in lobby phase expire after 30 min of inactivity
        let idle_timeout_secs = if self.phase == RoomPhase::Lobby {
            let elapsed = self.last_activity.elapsed().as_secs();
            let timeout = 30 * 60u64; // 30 minutes
            Some(timeout.saturating_sub(elapsed))
        } else {
            None
        };

        RoomLobbyState {
            room_code: self.code.clone(),
            players,
            num_players: self.num_players,
            rules: self.rules_name.clone(),
            creator: self.creator,
            available_strategies: crate::strategies::for_players(self.num_players),
            available_rules: available_rules(),
            idle_timeout_secs,
            turn_timer_secs: self.turn_timer_secs,
            disconnect_bot_timeout_secs: self.disconnect_bot_timeout_secs,
            last_winners: self.last_winners.clone(),
            genetic_games_trained: self.genetic_games_trained,
            genetic_generation: self.genetic_generation,
            matchmaking: self
                .matchmaking
                .as_ref()
                .filter(|_| self.phase == RoomPhase::Lobby)
                .map(|m| m.status()),
        }
    }
}

/// Shared room handle for concurrent access.
pub type SharedRoom = Arc<Mutex<Room>>;

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::error::ServerError;

    // ========================================================================
    // Room Creation & Configuration
    // ========================================================================

    #[test]
    fn new_room_has_lobby_phase_and_correct_defaults() {
        let room = test_room();
        assert_eq!(room.phase, RoomPhase::Lobby);
        assert_eq!(room.code, "TEST1");
        assert_eq!(room.num_players, 2);
        assert_eq!(room.creator, 0);
        assert_eq!(room.rules_name, "Standard");
        assert!(room.game.is_none());
        assert!(room.banned_ips.is_empty());
        assert!(room.last_winners.is_empty());
        assert_eq!(room.turn_timer_secs, Some(60));
        assert_eq!(room.players.len(), 2);
        // Creator slot
        assert_eq!(room.players[0].name, "Alice");
        assert_eq!(room.players[0].slot_type, PlayerSlotType::Human);
        // Second slot is empty
        assert_eq!(room.players[1].slot_type, PlayerSlotType::Empty);
    }

    #[test]
    fn new_room_with_custom_rules() {
        let room = Room::new(
            "R2".to_string(),
            "Bob".to_string(),
            4,
            Some("Standard".to_string()),
            100,
            5,
        );
        assert_eq!(room.rules_name, "Standard");
        assert_eq!(room.num_players, 4);
        assert_eq!(room.players.len(), 4);
        assert_eq!(room.genetic_games_trained, 100);
        assert_eq!(room.genetic_generation, 5);
    }

    #[test]
    fn set_rules_standard() {
        let mut room = test_room();
        room.set_rules("Standard").unwrap();
        assert_eq!(room.rules_name, "Standard");
    }

    #[test]
    fn set_rules_invalid() {
        let mut room = test_room();
        let err = room.set_rules("Bogus").unwrap_err();
        assert!(matches!(err, ServerError::InvalidRules(_)));
    }

    #[test]
    fn set_rules_rejects_during_game() {
        let mut room = ingame_room();
        let err = room.set_rules("Standard").unwrap_err();
        assert_eq!(err, ServerError::NotInLobby);
    }

    #[test]
    fn set_turn_timer_valid() {
        let mut room = test_room();
        room.set_turn_timer(Some(30)).unwrap();
        assert_eq!(room.turn_timer_secs, Some(30));
    }

    #[test]
    fn set_turn_timer_unlimited() {
        let mut room = test_room();
        room.set_turn_timer(None).unwrap();
        assert_eq!(room.turn_timer_secs, None);
    }

    #[test]
    fn set_turn_timer_rejects_zero() {
        let mut room = test_room();
        let err = room.set_turn_timer(Some(0)).unwrap_err();
        assert_eq!(err, ServerError::InvalidTurnTimer);
    }

    #[test]
    fn set_turn_timer_rejects_during_game() {
        let mut room = ingame_room();
        let err = room.set_turn_timer(Some(30)).unwrap_err();
        assert_eq!(err, ServerError::NotInLobby);
    }

    #[test]
    fn set_turn_timer_rejects_below_10() {
        let mut room = test_room();
        let err = room.set_turn_timer(Some(5)).unwrap_err();
        assert_eq!(err, ServerError::InvalidTurnTimer);
    }

    #[test]
    fn set_turn_timer_rejects_above_300() {
        let mut room = test_room();
        let err = room.set_turn_timer(Some(301)).unwrap_err();
        assert_eq!(err, ServerError::InvalidTurnTimer);
    }

    #[test]
    fn set_turn_timer_accepts_boundary_10() {
        let mut room = test_room();
        room.set_turn_timer(Some(10)).unwrap();
        assert_eq!(room.turn_timer_secs, Some(10));
    }

    #[test]
    fn set_turn_timer_accepts_boundary_300() {
        let mut room = test_room();
        room.set_turn_timer(Some(300)).unwrap();
        assert_eq!(room.turn_timer_secs, Some(300));
    }

    // ========================================================================
    // Player Name Validation
    // ========================================================================

    #[test]
    fn player_name_max_length() {
        let long_name = "A".repeat(33);
        let result = validate_player_name(&long_name);
        assert_eq!(result.unwrap_err(), ServerError::PlayerNameTooLong);
    }

    #[test]
    fn player_name_exactly_32_accepted() {
        let name = "A".repeat(32);
        let result = validate_player_name(&name);
        assert_eq!(result.unwrap(), name);
    }

    #[test]
    fn player_name_trimmed() {
        let result = validate_player_name("  Alice  ");
        assert_eq!(result.unwrap(), "Alice");
    }

    #[test]
    fn player_name_empty_rejected() {
        assert_eq!(
            validate_player_name("").unwrap_err(),
            ServerError::PlayerNameEmpty
        );
    }

    #[test]
    fn player_name_whitespace_only_rejected() {
        assert_eq!(
            validate_player_name("   ").unwrap_err(),
            ServerError::PlayerNameEmpty
        );
    }

    // ========================================================================
    // Room Code Validation
    // ========================================================================

    #[test]
    fn room_code_valid_accepted() {
        assert!(validate_room_code("ABC234").is_ok());
        assert!(validate_room_code("XXXXXX").is_ok());
    }

    #[test]
    fn room_code_rejects_lowercase() {
        assert_eq!(
            validate_room_code("abcdef").unwrap_err(),
            ServerError::RoomCodeInvalid
        );
    }

    #[test]
    fn room_code_rejects_excluded_chars() {
        // I and O are excluded from alphabet; 0 and 1 from digits
        assert_eq!(
            validate_room_code("ABCDEI").unwrap_err(),
            ServerError::RoomCodeInvalid
        );
        assert_eq!(
            validate_room_code("ABCDEO").unwrap_err(),
            ServerError::RoomCodeInvalid
        );
        assert_eq!(
            validate_room_code("ABCDE0").unwrap_err(),
            ServerError::RoomCodeInvalid
        );
        assert_eq!(
            validate_room_code("ABCDE1").unwrap_err(),
            ServerError::RoomCodeInvalid
        );
    }

    #[test]
    fn room_code_rejects_wrong_length() {
        assert_eq!(
            validate_room_code("ABC").unwrap_err(),
            ServerError::RoomCodeInvalid
        );
        assert_eq!(
            validate_room_code("ABCDEFG").unwrap_err(),
            ServerError::RoomCodeInvalid
        );
    }

    #[test]
    fn is_ip_banned_works() {
        let mut room = test_room();
        assert!(!room.is_ip_banned("1.2.3.4"));
        room.banned_ips.push("1.2.3.4".to_string());
        assert!(room.is_ip_banned("1.2.3.4"));
    }

    // ========================================================================
    // State Queries
    // ========================================================================

    #[test]
    fn lobby_state_returns_correct_structure() {
        let room = test_room();
        let state = room.lobby_state();
        assert_eq!(state.room_code, "TEST1");
        assert_eq!(state.num_players, 2);
        assert_eq!(state.rules, "Standard");
        assert_eq!(state.creator, 0);
        assert_eq!(state.players.len(), 2);
        assert_eq!(state.players[0].name, "Alice");
        assert_eq!(state.players[0].player_type, PlayerSlotType::Human);
        assert_eq!(state.players[1].player_type, PlayerSlotType::Empty);
        assert!(!state.available_strategies.is_empty());
        assert!(!state.available_rules.is_empty());
        assert!(state.idle_timeout_secs.is_some());
        assert_eq!(state.turn_timer_secs, Some(60));
        assert!(state.last_winners.is_empty());
    }

    #[test]
    fn lobby_state_no_idle_timeout_during_game() {
        let room = ingame_room();
        let state = room.lobby_state();
        assert!(state.idle_timeout_secs.is_none());
    }

    #[test]
    fn valid_state_transitions() {
        let mut room = test_room();
        assert_eq!(room.phase, RoomPhase::Lobby);

        // Lobby → InGame
        room.transition(RoomPhase::InGame).unwrap();
        assert_eq!(room.phase, RoomPhase::InGame);

        // InGame → GameOver
        room.transition(RoomPhase::GameOver).unwrap();
        assert_eq!(room.phase, RoomPhase::GameOver);

        // GameOver → Lobby
        room.transition(RoomPhase::Lobby).unwrap();
        assert_eq!(room.phase, RoomPhase::Lobby);
    }

    #[test]
    fn invalid_state_transitions_rejected() {
        // Lobby → GameOver
        let mut room = test_room();
        assert!(room.transition(RoomPhase::GameOver).is_err());

        // Lobby → Lobby
        let mut room = test_room();
        assert!(room.transition(RoomPhase::Lobby).is_err());

        // InGame → Lobby
        let mut room = test_room();
        room.transition(RoomPhase::InGame).unwrap();
        assert!(room.transition(RoomPhase::Lobby).is_err());

        // InGame → InGame
        let mut room = test_room();
        room.transition(RoomPhase::InGame).unwrap();
        assert!(room.transition(RoomPhase::InGame).is_err());

        // GameOver → InGame
        let mut room = test_room();
        room.transition(RoomPhase::InGame).unwrap();
        room.transition(RoomPhase::GameOver).unwrap();
        assert!(room.transition(RoomPhase::InGame).is_err());

        // GameOver → GameOver
        let mut room = test_room();
        room.transition(RoomPhase::InGame).unwrap();
        room.transition(RoomPhase::GameOver).unwrap();
        assert!(room.transition(RoomPhase::GameOver).is_err());
    }
}
