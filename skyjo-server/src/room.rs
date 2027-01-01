use std::sync::Arc;
use std::time::{Duration, Instant};

use rand::RngExt;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, broadcast};

use skyjo_core::{
    ClearerStrategy, DefensiveStrategy, GamblerStrategy, GeneticStrategy, GreedyStrategy,
    InteractiveGame, InteractiveGameState, MimicStrategy, PlayerAction, RandomStrategy, Rules,
    RusherStrategy, SaboteurStrategy, StandardRules, StatisticianStrategy, Strategy,
    SurvivorStrategy,
};

use crate::bot_names::{pick_bot_name, same_name};
use crate::error::ServerError;
use crate::messages::{
    LobbyPlayer, PlayerSlotType, RoomLobbyState, SeatBot, ServerMessage, StateDelta, compute_delta,
};
use crate::resume::{GameRoomConfig, LoggedAction, ResumeError, SeatRecord};
use crate::session::SessionToken;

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
    /// Authenticated user ID (set during WebSocket upgrade if JWT is valid).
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

    /// Change the number of player slots. Can add or remove slots from the end.
    /// Cannot reduce below the number of non-empty slots.
    pub fn set_num_players(&mut self, num_players: usize) -> Result<(), ServerError> {
        if self.phase != RoomPhase::Lobby {
            return Err(ServerError::NotInLobby);
        }
        if !(2..=MAX_PLAYERS).contains(&num_players) {
            return Err(ServerError::InvalidNumPlayers);
        }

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

    /// Start the game. Returns error if not all slots are filled or not all players are ready.
    pub fn start_game(&mut self) -> Result<(), ServerError> {
        self.start_game_with_id(uuid::Uuid::new_v4())
    }

    /// [`Self::start_game`] with a preset game id (a matchmade room opens its
    /// ledger match under that id before the game starts).
    pub fn start_game_with_id(&mut self, game_id: uuid::Uuid) -> Result<(), ServerError> {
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
    fn reset_ready(&mut self) {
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
            available_strategies: available_strategies(),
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

/// Shared room handle for concurrent access.
pub type SharedRoom = Arc<Mutex<Room>>;

fn make_strategy(
    name: &str,
    genetic_genome: Option<&Vec<f32>>,
    genetic_games_trained: usize,
) -> Result<Box<dyn Strategy>, ServerError> {
    match name {
        "Random" => Ok(Box::new(RandomStrategy)),
        "Greedy" => Ok(Box::new(GreedyStrategy)),
        "Defensive" => Ok(Box::new(DefensiveStrategy)),
        "Clearer" => Ok(Box::new(ClearerStrategy)),
        "Statistician" => Ok(Box::new(StatisticianStrategy)),
        "Rusher" => Ok(Box::new(RusherStrategy)),
        "Gambler" => Ok(Box::new(GamblerStrategy)),
        "Survivor" => Ok(Box::new(SurvivorStrategy)),
        "Mimic" => Ok(Box::new(MimicStrategy)),
        "Saboteur" => Ok(Box::new(SaboteurStrategy)),
        // A game keeps the network it began with. Any other uses the fixed one.
        s if s == "Genetic" || s.starts_with("Genetic:") => Ok(Box::new(match genetic_genome {
            Some(genome) => GeneticStrategy::new(genome.clone(), genetic_games_trained),
            None => GeneticStrategy::fixed(),
        })),
        _ => Err(ServerError::InvalidStrategy(name.to_string())),
    }
}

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

pub(crate) fn make_rules(name: &str) -> Result<Box<dyn Rules>, ServerError> {
    match name {
        "Standard" | "" => Ok(Box::new(StandardRules)),
        _ => Err(ServerError::InvalidRules(name.to_string())),
    }
}

pub fn available_strategies() -> Vec<String> {
    // Ordered by complexity: Trivial → Low → Medium → High
    vec![
        "Random".to_string(),
        "Greedy".to_string(),
        "Gambler".to_string(),
        "Rusher".to_string(),
        "Defensive".to_string(),
        "Clearer".to_string(),
        "Mimic".to_string(),
        "Saboteur".to_string(),
        "Survivor".to_string(),
        "Statistician".to_string(),
        "Genetic".to_string(),
    ]
}

pub fn available_rules() -> Vec<String> {
    vec!["Standard".to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ServerError;

    /// Create a basic 2-player room in Lobby phase.
    fn test_room() -> Room {
        Room::new("TEST1".to_string(), "Alice".to_string(), 2, None, 0, 0)
    }

    /// Create a room with all slots filled (1 human creator + 1 bot).
    fn filled_room() -> Room {
        let mut room = test_room();
        room.configure_slot(1, "Bot:Random").unwrap();
        room
    }

    /// Create a room in InGame phase (2 players: human + bot).
    /// Note: Uses a non-deterministic seed via Room::start_game().
    /// This is acceptable because bot strategies always produce valid moves
    /// regardless of board state, and the tests verify state transitions
    /// rather than specific game outcomes.
    fn ingame_room() -> Room {
        let mut room = filled_room();
        room.start_game().unwrap();
        room
    }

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
    // Factories
    // ========================================================================

    /// `bots.json` (bot-account sync and calibration) must list exactly the
    /// room strategies, with one default and names `accounts-admin` accepts.
    #[test]
    fn bots_manifest_matches_available_strategies() {
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../../bots.json")).unwrap();
        assert_eq!(manifest["game"], "skyjo");
        let bots = manifest["bots"].as_array().unwrap();
        let strategies: Vec<String> = bots
            .iter()
            .map(|b| b["strategy"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(strategies, available_strategies());
        assert_eq!(
            bots.iter().filter(|b| b["default"] == true).count(),
            1,
            "exactly one default bot"
        );
        let genome = vec![0.0; skyjo_core::GENOME_SIZE];
        for bot in bots {
            let name = bot["name"].as_str().unwrap();
            assert!(
                (3..=20).contains(&name.len())
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'),
                "invalid bot name {name}"
            );
            // Bot account names are global across games on the accounts service.
            assert!(
                name.ends_with("-SJ"),
                "bot name {name} lacks the -SJ suffix"
            );
            assert!(!bot["version"].as_str().unwrap().is_empty());
            assert!(!bot["description"].as_str().unwrap().is_empty());
            assert!(make_strategy(bot["strategy"].as_str().unwrap(), Some(&genome), 0).is_ok());
        }
    }

    #[test]
    fn make_strategy_creates_all_base_strategies() {
        let strategies = [
            "Random",
            "Greedy",
            "Defensive",
            "Clearer",
            "Statistician",
            "Rusher",
            "Gambler",
            "Survivor",
            "Mimic",
            "Saboteur",
        ];
        for name in &strategies {
            assert!(
                make_strategy(name, None, 0).is_ok(),
                "Failed to create strategy: {name}"
            );
        }
    }

    #[test]
    fn make_strategy_genetic_always_has_a_network() {
        for name in ["Genetic", "Genetic:Gen 5", "Genetic:a version nobody kept"] {
            assert!(make_strategy(name, None, 0).is_ok(), "{name}");
        }
    }

    #[test]
    fn make_strategy_genetic_with_genome() {
        let genome = vec![0.0f32; skyjo_core::GENOME_SIZE];
        assert!(make_strategy("Genetic", Some(&genome), 100).is_ok());
    }

    #[test]
    fn make_strategy_unknown_fails() {
        let result = make_strategy("FooBar", None, 0);
        assert!(result.is_err());
        assert!(matches!(
            result.err().unwrap(),
            ServerError::InvalidStrategy(_)
        ));
    }

    #[test]
    fn make_rules_standard() {
        assert!(make_rules("Standard").is_ok());
    }

    #[test]
    fn make_rules_empty_string() {
        assert!(make_rules("").is_ok());
    }

    #[test]
    fn make_rules_unknown_fails() {
        let result = make_rules("Chaos");
        assert!(result.is_err());
        assert!(matches!(
            result.err().unwrap(),
            ServerError::InvalidRules(_)
        ));
    }

    #[test]
    fn available_strategies_returns_all_eleven() {
        let strats = available_strategies();
        assert_eq!(strats.len(), 11);
        assert!(strats.contains(&"Random".to_string()));
        assert!(strats.contains(&"Genetic".to_string()));
        assert!(strats.contains(&"Statistician".to_string()));
    }

    #[test]
    fn available_rules_returns_standard() {
        let rules = available_rules();
        assert_eq!(rules, vec!["Standard".to_string()]);
    }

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
        let mut room = filled_room();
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

    // ========================================================================
    // Helpers
    // ========================================================================

    /// Play bot+human turns using RandomStrategy logic until the round ends
    /// (either round-over needing continue, or game-over).
    fn play_until_round_over(room: &mut Room) {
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
    fn play_until_game_over(room: &mut Room) {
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
