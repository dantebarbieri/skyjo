use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::error::ServerError;
use crate::room::{Room, SharedRoom};
use crate::session::SessionToken;

/// A seat just taken: (room_code, session_token, player_index). Account seats
/// have no session token.
pub type NewSeat = (String, Option<SessionToken>, usize);

/// Global lobby managing all rooms.
pub struct Lobby {
    /// Rooms indexed by room code.
    pub rooms: DashMap<String, SharedRoom>,
    /// Session token -> (room_code, player_index).
    pub sessions: DashMap<String, (String, usize)>,
    /// Sessions of games resumed after a restart, keyed by the SHA-256 of the
    /// token (raw tokens are never stored). Resolved lazily by `get_session`.
    pub resumed_sessions: DashMap<String, (String, usize)>,
    /// Maximum concurrent rooms.
    pub max_rooms: usize,
    /// Set to `true` on SIGTERM: every socket closes with 1012 (Service Restart).
    pub shutdown: tokio::sync::watch::Sender<bool>,
    /// Matchmade rooms by accounts request id (redelivery returns the same room).
    pub queue_requests: DashMap<uuid::Uuid, String>,
    /// Party link id -> room code, for as long as the room lives.
    pub parties: DashMap<uuid::Uuid, String>,
}

impl Lobby {
    pub fn new(max_rooms: usize) -> Self {
        Self {
            rooms: DashMap::new(),
            sessions: DashMap::new(),
            resumed_sessions: DashMap::new(),
            max_rooms,
            shutdown: tokio::sync::watch::Sender::new(false),
            queue_requests: DashMap::new(),
            parties: DashMap::new(),
        }
    }

    /// Generate a unique 6-character room code.
    fn generate_code(&self) -> String {
        let chars: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let mut rng = rand::rng();
        loop {
            let code: String = (0..6)
                .map(|_| chars[rng.random_range(0..chars.len())] as char)
                .collect();
            if !self.rooms.contains_key(&code) {
                return code;
            }
        }
    }

    /// Create a new room. Returns (room_code, session_token, player_index).
    pub fn create_room(
        &self,
        player_name: String,
        num_players: usize,
        rules: Option<String>,
        genetic_games_trained: usize,
        genetic_generation: usize,
    ) -> Result<(String, SessionToken, usize), ServerError> {
        let (code, token, idx) = self.create_room_as(
            player_name,
            None,
            num_players,
            rules,
            genetic_games_trained,
            genetic_generation,
        )?;
        Ok((
            code,
            token.expect("anonymous seats get a session token"),
            idx,
        ))
    }

    /// Create a room whose creator is either anonymous (gets a session token)
    /// or a shared account (seat bound to `account_id`, no session token).
    pub fn create_room_as(
        &self,
        player_name: String,
        account_id: Option<uuid::Uuid>,
        num_players: usize,
        rules: Option<String>,
        genetic_games_trained: usize,
        genetic_generation: usize,
    ) -> Result<NewSeat, ServerError> {
        let player_name = crate::room::validate_player_name(&player_name)?;
        if !(2..=8).contains(&num_players) {
            return Err(ServerError::InvalidNumPlayers);
        }
        if self.rooms.len() >= self.max_rooms {
            return Err(ServerError::MaxRoomsReached);
        }

        let code = self.generate_code();
        let token = account_id.is_none().then(SessionToken::new);
        let player_index = 0;

        let mut room = Room::new(
            code.clone(),
            player_name,
            num_players,
            rules,
            genetic_games_trained,
            genetic_generation,
        );
        room.players[player_index].session_token = token.clone();
        room.players[player_index].account_id = account_id;

        let shared = Arc::new(Mutex::new(room));
        self.rooms.insert(code.clone(), shared);
        if let Some(token) = &token {
            self.sessions
                .insert(token.to_string(), (code.clone(), player_index));
        }

        Ok((code, token, player_index))
    }

    /// Create the reserved room for a matchmaking request. Idempotent per
    /// request id.
    pub fn create_matchmade_room(
        &self,
        plan: &crate::matchmaking::RoomPlan,
    ) -> Result<String, ServerError> {
        let request_id = plan.info.request_id;
        if let Some(code) = self.queue_requests.get(&request_id) {
            return Ok(code.clone());
        }
        if self.rooms.len() >= self.max_rooms {
            return Err(ServerError::MaxRoomsReached);
        }
        let code = self.generate_code();
        let room = crate::matchmaking::build_room(code.clone(), plan);
        self.rooms.insert(code.clone(), Arc::new(Mutex::new(room)));
        self.queue_requests.insert(request_id, code.clone());
        Ok(code)
    }

    /// The live room of a party, or the one `create` makes for it. Holding the
    /// map entry throughout keeps simultaneous opens in one room.
    fn party_room(
        &self,
        party_id: uuid::Uuid,
        create: impl FnOnce() -> Result<NewSeat, ServerError>,
    ) -> Result<(String, Option<NewSeat>), ServerError> {
        match self.parties.entry(party_id) {
            Entry::Occupied(e) if self.rooms.contains_key(e.get()) => Ok((e.get().clone(), None)),
            entry => {
                let seat = create()?;
                entry.insert(seat.0.clone());
                Ok((seat.0.clone(), Some(seat)))
            }
        }
    }

    /// Open a party link: seat the caller in the party's room, calling `create`
    /// for a new one if there is none.
    pub async fn open_party(
        &self,
        party_id: uuid::Uuid,
        player_name: String,
        account_id: Option<uuid::Uuid>,
        create: impl FnOnce() -> Result<NewSeat, ServerError>,
    ) -> Result<(NewSeat, bool), ServerError> {
        let (code, seat) = self.party_room(party_id, create)?;
        // Joiners set it too: one can get here before the room's creator does.
        if let Some(room) = self.get_room(&code) {
            room.lock().await.party_id = Some(party_id);
        }
        match seat {
            Some(seat) => Ok((seat, true)),
            None => {
                let (token, slot) = self.join_room_as(&code, player_name, account_id).await?;
                Ok(((code, token, slot), false))
            }
        }
    }

    /// Register a room rebuilt after a restart.
    pub fn restore_room(&self, room: Room) -> SharedRoom {
        let code = room.code.clone();
        if let Some(party_id) = room.party_id {
            self.parties.insert(party_id, code.clone());
        }
        let shared = Arc::new(Mutex::new(room));
        self.rooms.insert(code, shared.clone());
        shared
    }

    /// Join an existing room. Returns (session_token, player_index).
    pub async fn join_room(
        &self,
        code: &str,
        player_name: String,
    ) -> Result<(SessionToken, usize), ServerError> {
        let (token, slot) = self.join_room_as(code, player_name, None).await?;
        Ok((token.expect("anonymous seats get a session token"), slot))
    }

    /// Join a room anonymously (session token) or as a shared account. An
    /// account that already holds a seat in the room gets that seat back
    /// (rejoin), in any phase.
    pub async fn join_room_as(
        &self,
        code: &str,
        player_name: String,
        account_id: Option<uuid::Uuid>,
    ) -> Result<(Option<SessionToken>, usize), ServerError> {
        crate::room::validate_room_code(code)?;
        let player_name = crate::room::validate_player_name(&player_name)?;

        let room_ref = self
            .rooms
            .get(code)
            .ok_or(ServerError::RoomNotFound)?
            .clone();

        let mut room = room_ref.lock().await;

        if room.matchmaking.is_some() {
            // Reserved for the matched accounts; joining picks up the name.
            let seat = account_id
                .and_then(|id| room.account_seat(id))
                .ok_or(ServerError::MatchmadeRoom)?;
            if room.phase == crate::room::RoomPhase::Lobby {
                room.players[seat].name = player_name;
                room.name_bots();
                room.touch();
                room.broadcast_lobby_state();
            }
            return Ok((None, seat));
        }

        if let Some(id) = account_id
            && let Some(seat) = room.account_seat(id)
        {
            return Ok((None, seat));
        }

        if room.phase != crate::room::RoomPhase::Lobby {
            return Err(ServerError::GameAlreadyStarted);
        }

        let seats = room.num_players;
        let slot = room.seat_for_join().ok_or(ServerError::RoomFull)?;

        let token = account_id.is_none().then(SessionToken::new);
        room.players[slot].name = player_name.clone();
        room.players[slot].slot_type = crate::messages::PlayerSlotType::Human;
        room.players[slot].session_token = token.clone();
        room.players[slot].account_id = account_id;
        let bots_renamed = room.name_bots();
        room.touch();

        if let Some(token) = &token {
            self.sessions
                .insert(token.to_string(), (code.to_string(), slot));
        }

        // Notify other players
        for (i, p) in room.players.iter().enumerate() {
            if i != slot && p.connected {
                let _ = room.broadcast_tx.send((
                    i,
                    crate::messages::ServerMessage::PlayerJoined {
                        player_index: slot,
                        name: player_name.clone(),
                    },
                ));
            }
        }
        // `PlayerJoined` only describes the new player, in a seat the clients already know.
        if bots_renamed || room.num_players != seats {
            room.broadcast_lobby_state();
        }

        Ok((token, slot))
    }

    /// Look up a session token to find the room and player index.
    pub fn get_session(&self, token: &str) -> Option<(String, usize)> {
        if let Some(entry) = self.sessions.get(token) {
            return Some(entry.clone());
        }
        if self.resumed_sessions.is_empty() {
            return None;
        }
        let hash = crate::resume::token_hash(token);
        let found = self.resumed_sessions.get(&hash).map(|e| e.clone())?;
        if !self.rooms.contains_key(&found.0) {
            self.resumed_sessions.remove(&hash);
            return None;
        }
        self.sessions.insert(token.to_string(), found.clone());
        Some(found)
    }

    /// Active rooms in which this account holds a seat: (room_code, seat, phase).
    pub async fn rooms_for_account(
        &self,
        account_id: uuid::Uuid,
    ) -> Vec<(String, usize, crate::room::RoomPhase)> {
        let rooms: Vec<(String, SharedRoom)> = self
            .rooms
            .iter()
            .map(|e| (e.key().clone(), e.value().clone()))
            .collect();
        let mut out = Vec::new();
        for (code, room) in rooms {
            let room = room.lock().await;
            if let Some(seat) = room.account_seat(account_id) {
                out.push((code, seat, room.phase.clone()));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Get a room by code.
    pub fn get_room(&self, code: &str) -> Option<SharedRoom> {
        self.rooms.get(code).map(|entry| entry.clone())
    }

    /// Clean up inactive rooms. Returns game IDs of in-progress games that were abandoned.
    pub fn cleanup_stale_rooms(
        &self,
        game_over_timeout: Duration,
        disconnect_timeout: Duration,
    ) -> Vec<uuid::Uuid> {
        let now = Instant::now();
        let mut to_remove = Vec::new();
        let mut abandoned_game_ids = Vec::new();

        // We can't await inside the iteration, so collect codes to check
        // For simplicity, use try_lock to avoid blocking
        for entry in self.rooms.iter() {
            let code = entry.key().clone();
            if let Ok(room) = entry.value().try_lock() {
                let elapsed = now.duration_since(room.last_activity);
                let all_disconnected = room.players.iter().all(|p| !p.connected);
                let lobby_idle_timeout = Duration::from_secs(30 * 60); // 30 min
                let should_remove = match room.phase {
                    crate::room::RoomPhase::GameOver => elapsed > game_over_timeout,
                    crate::room::RoomPhase::Lobby => {
                        (all_disconnected && elapsed > disconnect_timeout)
                            || elapsed > lobby_idle_timeout
                    }
                    crate::room::RoomPhase::InGame => {
                        all_disconnected && elapsed > disconnect_timeout
                    }
                };
                if should_remove {
                    // Track in-progress games being abandoned
                    if room.phase == crate::room::RoomPhase::InGame
                        && let Some(game_id) = room.game_id
                    {
                        abandoned_game_ids.push(game_id);
                    }
                    // Collect session tokens to remove
                    for player in &room.players {
                        if let Some(token) = &player.session_token {
                            self.sessions.remove(token.as_str());
                        }
                    }
                    to_remove.push(code);
                }
            }
        }

        for code in to_remove {
            self.rooms.remove(&code);
            self.sessions.retain(|_, (c, _)| *c != code);
            self.resumed_sessions.retain(|_, (c, _)| *c != code);
            self.queue_requests.retain(|_, c| *c != code);
            self.parties.retain(|_, c| *c != code);
            tracing::info!("Cleaned up stale room: {code}");
        }

        abandoned_game_ids
    }
}

/// Request body for creating a room.
#[derive(Debug, Deserialize)]
pub struct CreateRoomRequest {
    /// Ignored for account requests: the name comes from the access token.
    #[serde(default)]
    pub player_name: String,
    pub num_players: usize,
    pub rules: Option<String>,
}

/// Response after creating a room.
#[derive(Debug, Serialize)]
pub struct CreateRoomResponse {
    pub room_code: String,
    /// Absent for account seats, which authenticate with a `Hello` frame.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
    pub player_index: usize,
}

/// Request body for joining a room.
#[derive(Debug, Deserialize)]
pub struct JoinRoomRequest {
    #[serde(default)]
    pub player_name: String,
}

/// Response after joining a room.
#[derive(Debug, Serialize)]
pub struct JoinRoomResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
    pub player_index: usize,
}

/// Response after opening a party link.
#[derive(Debug, Serialize)]
pub struct PartyResponse {
    pub room_code: String,
    /// Whether this request made the room.
    pub created: bool,
    #[serde(flatten)]
    pub seat: JoinRoomResponse,
}

/// Response for room info (public, no auth needed).
#[derive(Debug, Serialize)]
pub struct RoomInfoResponse {
    pub room_code: String,
    pub num_players: usize,
    pub rules: String,
    pub players_joined: usize,
    pub phase: String,
    /// Reserved for matchmaking; only the matched accounts may join.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub matchmade: bool,
}

/// One of the caller's active rooms (`GET /api/me/rooms`).
#[derive(Debug, Serialize)]
pub struct MyRoom {
    pub room_code: String,
    pub player_index: usize,
    pub phase: String,
}

/// Query parameters for the session validation endpoint.
#[derive(Debug, Deserialize)]
pub struct ValidateSessionQuery {
    pub token: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ServerError;
    use std::collections::HashSet;

    fn make_lobby(max_rooms: usize) -> Lobby {
        Lobby::new(max_rooms)
    }

    fn create_default_room(lobby: &Lobby) -> (String, SessionToken, usize) {
        lobby
            .create_room("Alice".into(), 2, None, 0, 0)
            .expect("create_room should succeed")
    }

    #[tokio::test]
    async fn matchmade_room_is_idempotent_and_reserved() {
        use crate::matchmaking::{QueueInfo, RoomPlan, SeatPlan};
        let lobby = make_lobby(5);
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        let plan = RoomPlan {
            info: QueueInfo {
                request_id: uuid::Uuid::new_v4(),
                pool: "skyjo:casual".into(),
                rated: false,
                variant: String::new(),
                turn_secs: 60,
            },
            rules_name: "Standard".into(),
            seats: vec![
                SeatPlan::Human { account_id: a },
                SeatPlan::Human { account_id: b },
            ],
            join_secs: 60,
        };
        let code = lobby.create_matchmade_room(&plan).unwrap();
        assert_eq!(lobby.create_matchmade_room(&plan).unwrap(), code);
        assert_eq!(lobby.rooms.len(), 1);

        let anon = lobby.join_room(&code, "Eve".into()).await;
        assert!(matches!(anon, Err(ServerError::MatchmadeRoom)));
        let stranger = lobby
            .join_room_as(&code, "Eve".into(), Some(uuid::Uuid::new_v4()))
            .await;
        assert!(matches!(stranger, Err(ServerError::MatchmadeRoom)));
        let (token, seat) = lobby
            .join_room_as(&code, "Bob".into(), Some(b))
            .await
            .unwrap();
        assert!(token.is_none());
        assert_eq!(seat, 1);
        let room = lobby.get_room(&code).unwrap();
        assert_eq!(room.lock().await.players[1].name, "Bob");
    }

    #[tokio::test]
    async fn matchmade_bot_makes_way_for_a_player_with_its_name() {
        use crate::matchmaking::{QueueInfo, RoomPlan, SeatPlan};
        let lobby = make_lobby(5);
        let human = uuid::Uuid::new_v4();
        let bot = || SeatPlan::Bot {
            account_id: uuid::Uuid::new_v4(),
            strategy: "Greedy".into(),
        };
        let plan = RoomPlan {
            info: QueueInfo {
                request_id: uuid::Uuid::new_v4(),
                pool: "skyjo:casual".into(),
                rated: false,
                variant: String::new(),
                turn_secs: 60,
            },
            rules_name: "Standard".into(),
            seats: vec![SeatPlan::Human { account_id: human }, bot(), bot()],
            join_secs: 60,
        };
        let code = lobby.create_matchmade_room(&plan).unwrap();
        let room = lobby.get_room(&code).unwrap();
        assert_eq!(room.lock().await.players[1].name, "Mia");
        assert_eq!(room.lock().await.players[2].name, "Leo");
        lobby
            .join_room_as(&code, "MIA".into(), Some(human))
            .await
            .unwrap();
        let room = room.lock().await;
        assert_eq!(room.players[0].name, "MIA");
        assert_eq!(room.players[1].name, "Zoe");
        assert_eq!(room.players[2].name, "Leo");
    }

    #[tokio::test]
    async fn joining_with_a_bots_name_renames_the_bot_for_everyone() {
        let lobby = make_lobby(5);
        let (code, _, _) = lobby.create_room("Alice".into(), 3, None, 0, 0).unwrap();
        let room = lobby.get_room(&code).unwrap();
        let mut rx = {
            let mut room = room.lock().await;
            room.players[0].connected = true;
            room.configure_slot(1, "Bot:Greedy").unwrap();
            room.broadcast_tx.subscribe()
        };
        lobby.join_room(&code, "mia".into()).await.unwrap();
        let room = room.lock().await;
        assert_eq!(room.players[1].name, "Leo");
        assert_eq!(room.players[2].name, "mia");
        let mut sent = Vec::new();
        while let Ok((_, msg)) = rx.try_recv() {
            sent.push(msg);
        }
        assert!(matches!(
            sent.last(),
            Some(crate::messages::ServerMessage::RoomState { state })
                if state.players[1].name == "Leo"
        ));
    }

    #[test]
    fn new_lobby_has_correct_max_rooms() {
        let lobby = make_lobby(10);
        assert_eq!(lobby.max_rooms, 10);
        assert!(lobby.rooms.is_empty());
        assert!(lobby.sessions.is_empty());
    }

    #[test]
    fn create_room_returns_valid_code_and_token() {
        let lobby = make_lobby(5);
        let (code, token, player_index) = create_default_room(&lobby);

        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(!token.as_str().is_empty());
        assert_eq!(player_index, 0);
    }

    #[test]
    fn create_room_stores_room_and_session() {
        let lobby = make_lobby(5);
        let (code, token, _) = create_default_room(&lobby);

        assert_eq!(lobby.rooms.len(), 1);
        assert!(lobby.rooms.contains_key(&code));
        assert_eq!(lobby.sessions.len(), 1);
        assert!(lobby.sessions.contains_key(token.as_str()));
    }

    #[test]
    fn create_room_rejects_invalid_player_count() {
        let lobby = make_lobby(5);
        assert!(lobby.create_room("A".into(), 1, None, 0, 0).is_err());
        assert!(lobby.create_room("A".into(), 9, None, 0, 0).is_err());
        assert!(lobby.create_room("A".into(), 0, None, 0, 0).is_err());
    }

    #[test]
    fn max_rooms_enforcement() {
        let lobby = make_lobby(2);
        create_default_room(&lobby);
        create_default_room(&lobby);

        let result = lobby.create_room("Charlie".into(), 2, None, 0, 0);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), ServerError::MaxRoomsReached);
    }

    #[test]
    fn room_code_uniqueness() {
        let lobby = make_lobby(50);
        let mut codes = HashSet::new();
        for _ in 0..20 {
            let (code, _, _) = create_default_room(&lobby);
            assert!(codes.insert(code), "duplicate room code generated");
        }
    }

    #[test]
    fn session_lookup_returns_correct_data() {
        let lobby = make_lobby(5);
        let (code, token, player_index) = create_default_room(&lobby);

        let session = lobby.get_session(token.as_str());
        assert!(session.is_some());
        let (sess_code, sess_idx) = session.unwrap();
        assert_eq!(sess_code, code);
        assert_eq!(sess_idx, player_index);
    }

    #[test]
    fn session_lookup_returns_none_for_invalid_token() {
        let lobby = make_lobby(5);
        assert!(lobby.get_session("nonexistent-token").is_none());
    }

    #[test]
    fn get_room_returns_shared_room() {
        let lobby = make_lobby(5);
        let (code, _, _) = create_default_room(&lobby);

        assert!(lobby.get_room(&code).is_some());
    }

    #[test]
    fn get_room_returns_none_for_invalid_code() {
        let lobby = make_lobby(5);
        assert!(lobby.get_room("ZZZZZZ").is_none());
    }

    #[tokio::test]
    async fn join_room_succeeds_with_valid_code() {
        let lobby = make_lobby(5);
        let (code, _, _) = create_default_room(&lobby);

        let result = lobby.join_room(&code, "Bob".into()).await;
        assert!(result.is_ok());
        let (token, player_index) = result.unwrap();
        assert!(!token.as_str().is_empty());
        assert_eq!(player_index, 1);

        // Session should be stored
        let session = lobby.get_session(token.as_str());
        assert!(session.is_some());
        let (sess_code, sess_idx) = session.unwrap();
        assert_eq!(sess_code, code);
        assert_eq!(sess_idx, 1);
    }

    #[tokio::test]
    async fn join_room_fails_with_nonexistent_room() {
        let lobby = make_lobby(5);
        let result = lobby.join_room("BADCDE", "Bob".into()).await;
        assert!(result.is_err());
        assert_eq!(result.unwrap_err(), ServerError::RoomNotFound);
    }

    #[tokio::test]
    async fn join_room_fills_slots_in_order() {
        let lobby = make_lobby(5);
        let (code, _, _) = lobby.create_room("Alice".into(), 4, None, 0, 0).unwrap();

        let (_, idx1) = lobby.join_room(&code, "Bob".into()).await.unwrap();
        let (_, idx2) = lobby.join_room(&code, "Carol".into()).await.unwrap();
        let (_, idx3) = lobby.join_room(&code, "Dave".into()).await.unwrap();

        assert_eq!(idx1, 1);
        assert_eq!(idx2, 2);
        assert_eq!(idx3, 3);

        // Room is now full — next join should fail
        let result = lobby.join_room(&code, "Eve".into()).await;
        assert!(result.is_err());
    }

    #[test]
    fn cleanup_stale_rooms_removes_old_game_over_rooms() {
        let lobby = make_lobby(5);
        let (code, token, _) = create_default_room(&lobby);

        // Manually set the room to GameOver with old last_activity
        {
            let room_ref = lobby.rooms.get(&code).unwrap().clone();
            let mut room = room_ref.blocking_lock();
            room.phase = crate::room::RoomPhase::GameOver;
            room.last_activity = Instant::now() - Duration::from_secs(3600);
        }

        lobby.cleanup_stale_rooms(Duration::from_secs(60), Duration::from_secs(60));

        assert!(lobby.rooms.is_empty());
        assert!(lobby.get_session(token.as_str()).is_none());
    }

    #[test]
    fn cleanup_does_not_remove_active_rooms() {
        let lobby = make_lobby(5);
        let (code, _, _) = create_default_room(&lobby);

        lobby.cleanup_stale_rooms(Duration::from_secs(3600), Duration::from_secs(3600));

        assert!(lobby.rooms.contains_key(&code));
    }

    #[test]
    fn generate_code_uses_valid_charset() {
        let lobby = make_lobby(5);
        let valid: HashSet<char> = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789".chars().collect();
        for _ in 0..50 {
            let code = lobby.generate_code();
            assert_eq!(code.len(), 6);
            assert!(code.chars().all(|c| valid.contains(&c)));
        }
    }

    // ========================================================================
    // Player Name Validation (via lobby)
    // ========================================================================

    #[test]
    fn create_room_trims_player_name() {
        let lobby = make_lobby(5);
        let (code, _, _) = lobby
            .create_room("  Alice  ".into(), 2, None, 0, 0)
            .unwrap();
        let room_ref = lobby.rooms.get(&code).unwrap().clone();
        let room = room_ref.blocking_lock();
        assert_eq!(room.players[0].name, "Alice");
    }

    #[test]
    fn create_room_rejects_empty_name() {
        let lobby = make_lobby(5);
        let err = lobby.create_room("".into(), 2, None, 0, 0).unwrap_err();
        assert_eq!(err, ServerError::PlayerNameEmpty);
    }

    #[test]
    fn create_room_rejects_whitespace_only_name() {
        let lobby = make_lobby(5);
        let err = lobby.create_room("   ".into(), 2, None, 0, 0).unwrap_err();
        assert_eq!(err, ServerError::PlayerNameEmpty);
    }

    #[test]
    fn create_room_rejects_long_name() {
        let lobby = make_lobby(5);
        let long = "A".repeat(33);
        let err = lobby.create_room(long, 2, None, 0, 0).unwrap_err();
        assert_eq!(err, ServerError::PlayerNameTooLong);
    }

    #[tokio::test]
    async fn join_room_trims_player_name() {
        let lobby = make_lobby(5);
        let (code, _, _) = create_default_room(&lobby);

        let (_token, idx) = lobby.join_room(&code, "  Bob  ".into()).await.unwrap();
        let room_ref = lobby.rooms.get(&code).unwrap().clone();
        let room = room_ref.lock().await;
        assert_eq!(room.players[idx].name, "Bob");
    }

    #[tokio::test]
    async fn join_room_rejects_empty_name() {
        let lobby = make_lobby(5);
        let (code, _, _) = create_default_room(&lobby);
        let err = lobby.join_room(&code, "".into()).await.unwrap_err();
        assert_eq!(err, ServerError::PlayerNameEmpty);
    }

    #[tokio::test]
    async fn join_room_rejects_long_name() {
        let lobby = make_lobby(5);
        let (code, _, _) = create_default_room(&lobby);
        let long = "A".repeat(33);
        let err = lobby.join_room(&code, long).await.unwrap_err();
        assert_eq!(err, ServerError::PlayerNameTooLong);
    }

    // ========================================================================
    // Room Code Validation (via lobby)
    // ========================================================================

    #[tokio::test]
    async fn join_room_rejects_invalid_room_code_format() {
        let lobby = make_lobby(5);
        create_default_room(&lobby);
        // lowercase
        let err = lobby.join_room("abcdef", "Bob".into()).await.unwrap_err();
        assert_eq!(err, ServerError::RoomCodeInvalid);
        // wrong length
        let err = lobby.join_room("ABC", "Bob".into()).await.unwrap_err();
        assert_eq!(err, ServerError::RoomCodeInvalid);
        // excluded chars (I, O, L)
        let err = lobby.join_room("ABCDEI", "Bob".into()).await.unwrap_err();
        assert_eq!(err, ServerError::RoomCodeInvalid);
    }
}
