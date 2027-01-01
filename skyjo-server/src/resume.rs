//! Durable action log, resume-after-restart and replay bundles.
//!
//! Every accepted action is committed to `game_actions` (with a hash of the
//! full engine state after it) before it is broadcast. After a restart, active
//! rooms are rebuilt by replaying their logged actions from the stored seed and
//! rules; the replayed state must hash to the logged value or the room is
//! marked unrecoverable.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use skyjo_core::{ActionNeeded, GameSnapshot, InteractiveGame, PlayerAction, RULES_REV};

use crate::messages::PlayerSlotType;

/// Identifies the binary that produced a log or bundle.
pub const ENGINE_BUILD: &str = concat!("skyjo-server/", env!("CARGO_PKG_VERSION"));

/// Version of the replay bundle JSON layout.
pub const REPLAY_FORMAT: u32 = 1;

/// SHA-256 over the canonical JSON of the full engine snapshot.
pub fn state_hash(game: &InteractiveGame) -> Vec<u8> {
    snapshot_hash(&game.snapshot())
}

pub fn snapshot_hash(snapshot: &GameSnapshot) -> Vec<u8> {
    let bytes = serde_json::to_vec(snapshot).expect("GameSnapshot serializes");
    Sha256::digest(&bytes).to_vec()
}

/// Hex SHA-256 of a session token. Only hashes are stored, never raw tokens.
pub fn token_hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Per-seat metadata stored when a game starts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeatRecord {
    pub seat: usize,
    pub name: String,
    pub slot_type: PlayerSlotType,
    #[serde(default)]
    pub was_human: bool,
    #[serde(default)]
    pub user_id: Option<uuid::Uuid>,
    /// SHA-256 (hex) of the seat's session token, used to re-admit the player
    /// after a restart.
    #[serde(default)]
    pub token_hash: Option<String>,
    /// Shared account bound to the seat (accounts mode); bots use their bot account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<uuid::Uuid>,
    /// Kind of `account_id` for human seats, when known from a verified token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_kind: Option<game_accounts::AccountKind>,
}

/// Room/game configuration stored when a game starts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameRoomConfig {
    pub seed: u64,
    pub rules_name: String,
    pub num_players: usize,
    pub creator: usize,
    /// Names passed to the engine at game start (the engine's own view).
    pub player_names: Vec<String>,
    pub turn_timer_secs: Option<u64>,
    pub disconnect_bot_timeout_secs: Option<u32>,
    #[serde(default)]
    pub banned_ips: Vec<String>,
    #[serde(default)]
    pub genetic_genome: Option<Vec<f32>>,
    #[serde(default)]
    pub genetic_games_trained: usize,
    #[serde(default)]
    pub genetic_generation: usize,
    /// Matchmade rooms (design §10.2): the accounts request that created them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<crate::matchmaking::QueueInfo>,
    /// Browser-played games submitted to `POST /api/history/local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<crate::local_history::LocalGameInfo>,
    /// The party link this room was opened from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub party_id: Option<uuid::Uuid>,
}

/// One committed action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoggedAction {
    pub idx: u64,
    /// `None` for room-level actions such as `ContinueToNextRound`.
    pub actor_seat: Option<usize>,
    pub action: PlayerAction,
    pub state_hash: Vec<u8>,
}

/// An `active` room loaded from the database at startup.
#[derive(Debug, Clone)]
pub struct ActiveGameRoom {
    pub local_ref: uuid::Uuid,
    pub room_code: String,
    pub seats: Vec<SeatRecord>,
    pub config: GameRoomConfig,
    pub rules_rev: u32,
    pub engine_build: String,
    pub actions: Vec<LoggedAction>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ResumeError {
    RulesRevMismatch { stored: u32, current: u32 },
    BadLog(String),
    Replay { idx: u64, error: String },
    HashMismatch { idx: u64 },
}

impl std::fmt::Display for ResumeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RulesRevMismatch { stored, current } => {
                write!(f, "rules_rev {stored} does not match engine {current}")
            }
            Self::BadLog(msg) => write!(f, "invalid action log: {msg}"),
            Self::Replay { idx, error } => write!(f, "action {idx} failed on replay: {error}"),
            Self::HashMismatch { idx } => write!(f, "state hash mismatch after action {idx}"),
        }
    }
}

impl std::error::Error for ResumeError {}

/// Rebuild a game from its log, verifying the state hash after every action.
pub fn rebuild_game(
    config: &GameRoomConfig,
    rules_rev: u32,
    actions: &[LoggedAction],
) -> Result<InteractiveGame, ResumeError> {
    if rules_rev != RULES_REV {
        return Err(ResumeError::RulesRevMismatch {
            stored: rules_rev,
            current: RULES_REV,
        });
    }
    let rules = crate::strategies::make_rules(&config.rules_name)
        .map_err(|e| ResumeError::BadLog(e.to_string()))?;
    let mut game = InteractiveGame::new(
        rules,
        config.num_players,
        config.player_names.clone(),
        config.seed,
    )
    .map_err(|e| ResumeError::BadLog(e.to_string()))?;

    for (expected_idx, logged) in actions.iter().enumerate() {
        if logged.idx != expected_idx as u64 {
            return Err(ResumeError::BadLog(format!(
                "expected idx {expected_idx}, found {}",
                logged.idx
            )));
        }
        if let Some(seat) = logged.actor_seat
            && game.current_player_index() != Some(seat)
        {
            return Err(ResumeError::BadLog(format!(
                "action {} logged for seat {seat} but it is not their turn",
                logged.idx
            )));
        }
        game.apply_action(logged.action.clone())
            .map_err(|e| ResumeError::Replay {
                idx: logged.idx,
                error: e.to_string(),
            })?;
        if state_hash(&game) != logged.state_hash {
            return Err(ResumeError::HashMismatch { idx: logged.idx });
        }
    }
    Ok(game)
}

// ---------------------------------------------------------------------------
// Replay bundles
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayBundle {
    pub replay_format: u32,
    pub game: String,
    pub rules_rev: u32,
    pub engine_build: String,
    pub seed: u64,
    pub header: ReplayHeader,
    /// Step 0 is the initial deal (no action); step `n` is the state after
    /// logged action `n - 1`.
    pub steps: Vec<ReplayStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayHeader {
    pub seats: Vec<ReplaySeat>,
    pub config: ReplayConfig,
    pub outcome: Option<ReplayOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplaySeat {
    pub seat: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<uuid::Uuid>,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_strategy: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayConfig {
    pub rules_name: String,
    pub num_players: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayOutcome {
    pub final_scores: Vec<i32>,
    pub winners: Vec<usize>,
    pub rounds: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayStep {
    pub idx: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_seat: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<PlayerAction>,
    pub label: String,
    pub view_after: GameSnapshot,
}

/// Short human-readable label for an action, used in replay step lists.
pub fn action_label(actor: Option<&str>, action: &PlayerAction) -> String {
    let who = actor.unwrap_or("Table");
    match action {
        PlayerAction::InitialFlip { position } => format!("{who} flips card {position}"),
        PlayerAction::DrawFromDeck => format!("{who} draws from the deck"),
        PlayerAction::DrawFromDiscard { pile_index } => {
            format!("{who} takes from discard pile {pile_index}")
        }
        PlayerAction::UndoDrawFromDiscard => format!("{who} puts the discard back"),
        PlayerAction::KeepDeckDraw { position } => {
            format!("{who} keeps the drawn card at {position}")
        }
        PlayerAction::DiscardAndFlip { position } => {
            format!("{who} discards and flips card {position}")
        }
        PlayerAction::PlaceDiscardDraw { position } => {
            format!("{who} places the discard at {position}")
        }
        PlayerAction::ContinueToNextRound => "Next round".to_string(),
    }
}

/// Build a replay bundle by replaying the log from scratch.
pub fn build_replay_bundle(
    config: &GameRoomConfig,
    seats: &[SeatRecord],
    rules_rev: u32,
    actions: &[LoggedAction],
) -> Result<ReplayBundle, ResumeError> {
    let rules = crate::strategies::make_rules(&config.rules_name)
        .map_err(|e| ResumeError::BadLog(e.to_string()))?;
    let mut game = InteractiveGame::new(
        rules,
        config.num_players,
        config.player_names.clone(),
        config.seed,
    )
    .map_err(|e| ResumeError::BadLog(e.to_string()))?;

    let mut steps = Vec::with_capacity(actions.len() + 1);
    steps.push(ReplayStep {
        idx: 0,
        actor_seat: None,
        action: None,
        label: "Deal".to_string(),
        view_after: game.snapshot(),
    });
    for logged in actions {
        game.apply_action(logged.action.clone())
            .map_err(|e| ResumeError::Replay {
                idx: logged.idx,
                error: e.to_string(),
            })?;
        let actor_name = logged
            .actor_seat
            .and_then(|s| config.player_names.get(s))
            .map(String::as_str);
        steps.push(ReplayStep {
            idx: logged.idx + 1,
            actor_seat: logged.actor_seat,
            action: Some(logged.action.clone()),
            label: action_label(actor_name, &logged.action),
            view_after: game.snapshot(),
        });
    }

    let outcome = match game.get_action_needed() {
        ActionNeeded::GameOver {
            final_scores,
            winners,
            ..
        } => Some(ReplayOutcome {
            final_scores,
            winners,
            rounds: game.build_history().rounds.len(),
        }),
        _ => None,
    };

    let header_seats = seats
        .iter()
        .map(|s| ReplaySeat {
            seat: s.seat,
            account_id: s.account_id.or(s.user_id),
            display_name: config
                .player_names
                .get(s.seat)
                .cloned()
                .unwrap_or_else(|| s.name.clone()),
            symbol: None,
            bot_strategy: match &s.slot_type {
                PlayerSlotType::Bot { strategy } => Some(strategy.clone()),
                _ => None,
            },
        })
        .collect();

    Ok(ReplayBundle {
        replay_format: REPLAY_FORMAT,
        game: "skyjo".to_string(),
        rules_rev,
        engine_build: ENGINE_BUILD.to_string(),
        seed: config.seed,
        header: ReplayHeader {
            seats: header_seats,
            config: ReplayConfig {
                rules_name: config.rules_name.clone(),
                num_players: config.num_players,
            },
            outcome,
        },
        steps,
    })
}

/// zstd-compressed JSON encoding of a bundle, as stored in `game_replays`.
pub fn encode_bundle(bundle: &ReplayBundle) -> Result<Vec<u8>, std::io::Error> {
    let json = serde_json::to_vec(bundle).map_err(std::io::Error::other)?;
    zstd::encode_all(json.as_slice(), 3)
}

pub fn decode_bundle_json(bytes: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    zstd::decode_all(bytes)
}

// ---------------------------------------------------------------------------
// Startup resume
// ---------------------------------------------------------------------------

/// Rebuild every `active` game from its durable log and register its room and
/// players' sessions with the lobby. Rooms whose log can't be replayed are
/// marked `unrecoverable` (and their `games` row abandoned).
///
/// Returns the resumed rooms; call [`restart_room_tasks`] for each to restart
/// timers and bot turns.
pub async fn resume_active_rooms(
    state: &crate::AppState,
) -> Vec<(String, crate::room::SharedRoom)> {
    let persistence = &state.persistence;
    let loaded = match persistence.load_active_game_rooms().await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::error!("Failed to load active games for resume: {e}");
            return Vec::new();
        }
    };

    let mut resumed = Vec::new();
    for entry in loaded {
        let record = match entry {
            Ok(record) => record,
            Err((local_ref, reason)) => {
                mark_unrecoverable(persistence, local_ref, &reason).await;
                continue;
            }
        };
        let local_ref = record.local_ref;
        if state.lobby.rooms.contains_key(&record.room_code) {
            mark_unrecoverable(persistence, local_ref, "room code already in use").await;
            continue;
        }
        let room = match crate::room::Room::from_active_game(&record) {
            Ok(room) => room,
            Err(e) => {
                mark_unrecoverable(persistence, local_ref, &e.to_string()).await;
                continue;
            }
        };
        if room.game.as_ref().is_some_and(|g| g.is_game_over()) {
            // The final action committed but its bundle didn't; nothing to resume.
            if let Err(e) = persistence
                .set_game_room_status(local_ref, "finished")
                .await
            {
                tracing::error!(%local_ref, "Failed to mark game finished: {e}");
            }
            continue;
        }

        let code = record.room_code.clone();
        for seat in &record.seats {
            if let Some(hash) = &seat.token_hash {
                state
                    .lobby
                    .resumed_sessions
                    .insert(hash.clone(), (code.clone(), seat.seat));
            }
        }
        let shared = state.lobby.restore_room(room);
        tracing::info!(
            room = %code,
            %local_ref,
            actions = record.actions.len(),
            engine_build = %record.engine_build,
            "Resumed game from action log"
        );
        resumed.push((code, shared));
    }
    resumed
}

async fn mark_unrecoverable(
    persistence: &crate::persistence::Persistence,
    local_ref: uuid::Uuid,
    reason: &str,
) {
    tracing::error!(%local_ref, "Game cannot be resumed, marking unrecoverable: {reason}");
    if let Err(e) = persistence
        .set_game_room_status(local_ref, "unrecoverable")
        .await
    {
        tracing::error!(%local_ref, "Failed to mark game unrecoverable: {e}");
    }
    persistence.report_abandoned_history(local_ref).await;
    if let Err(e) = persistence.update_game_state(local_ref, "abandoned").await {
        tracing::warn!(%local_ref, "Failed to mark game abandoned: {e}");
    }
}

/// Restart the per-room tasks a resumed game needs: the disconnect-to-bot
/// check (everyone starts disconnected) and the current turn's bot move or
/// turn timer.
pub async fn restart_room_tasks(state: &crate::AppState, room: crate::room::SharedRoom) {
    let (delays, bot_turn) = {
        let guard = room.lock().await;
        (
            guard.disconnect_check_schedule(),
            guard.is_current_player_bot(),
        )
    };
    for delay in delays {
        crate::ws::schedule_disconnect_check(room.clone(), state.clone(), delay);
    }
    let persistence = state.persistence.clone();
    if bot_turn {
        tokio::spawn(async move {
            crate::ws::run_bot_turns_with_persistence(room, Some(persistence)).await;
        });
    } else {
        crate::ws::schedule_turn_timeout_with_persistence(room, Some(persistence));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::{Room, RoomPhase};
    use skyjo_core::RandomStrategy;

    fn started_room() -> Room {
        let mut room = Room::new("RESUME".to_string(), "Alice".to_string(), 3, None, 0, 0);
        room.configure_slot(1, "Bot:Greedy").unwrap();
        room.configure_slot(2, "Bot:Statistician").unwrap();
        room.start_game().unwrap();
        room
    }

    /// Apply one action through the room's normal paths. Returns false at game end.
    fn step(room: &mut Room) -> bool {
        if room.phase != RoomPhase::InGame {
            return false;
        }
        let needed = room.game.as_ref().unwrap().get_action_needed();
        match needed {
            ActionNeeded::GameOver { .. } => false,
            ActionNeeded::RoundOver { .. } => {
                room.continue_round().unwrap();
                true
            }
            _ if room.is_current_player_bot() => {
                room.apply_bot_action().unwrap();
                true
            }
            _ => {
                let game = room.game.as_mut().unwrap();
                let seat = game.current_player_index().unwrap();
                let action = game.get_bot_action(&RandomStrategy).unwrap();
                room.apply_action(seat, action).unwrap();
                true
            }
        }
    }

    fn active_record(room: &Room) -> ActiveGameRoom {
        let (seats, config) = room.game_record.clone().unwrap();
        ActiveGameRoom {
            local_ref: room.game_id.unwrap(),
            room_code: room.code.clone(),
            seats,
            config,
            rules_rev: RULES_REV,
            engine_build: ENGINE_BUILD.to_string(),
            actions: room.action_log.clone(),
        }
    }

    #[test]
    fn start_game_records_seats_and_hashed_tokens() {
        let mut room = Room::new("RESUME".to_string(), "Alice".to_string(), 2, None, 0, 0);
        room.players[0].session_token = Some(crate::session::SessionToken::new());
        room.configure_slot(1, "Bot:Random").unwrap();
        room.start_game().unwrap();
        let (seats, config) = room.game_record.clone().unwrap();
        let raw = room.players[0].session_token.as_ref().unwrap().as_str();
        assert_eq!(
            seats[0].token_hash.as_deref(),
            Some(token_hash(raw).as_str())
        );
        assert_ne!(seats[0].token_hash.as_deref(), Some(raw));
        assert_eq!(seats[1].token_hash, None);
        assert_eq!(Some(config.seed), room.game_seed);
        assert!(room.action_log.is_empty());
    }

    #[test]
    fn every_room_mutation_is_logged_and_rebuilds_exactly() {
        // Seeds are random and a game can occasionally end in its first round
        // (a doubled going-out penalty), so retry until one spans rounds.
        for _ in 0..20 {
            if check_logged_game_rebuilds() > 0 {
                return;
            }
        }
        panic!("no game spanned several rounds");
    }

    /// Play a game, checking each log entry, then rebuild it. Returns the
    /// number of round transitions seen.
    fn check_logged_game_rebuilds() -> usize {
        let mut room = started_room();
        let mut rounds_seen = 0;
        while step(&mut room) {
            let last = room.action_log.last().unwrap();
            assert_eq!(last.idx as usize, room.action_log.len() - 1);
            if last.action == PlayerAction::ContinueToNextRound {
                assert_eq!(last.actor_seat, None);
                rounds_seen += 1;
            }
            assert_eq!(
                last.state_hash,
                state_hash(room.game.as_ref().unwrap()),
                "logged hash must match the live state"
            );
        }
        assert_eq!(room.phase, RoomPhase::GameOver);

        let (_, config) = room.game_record.as_ref().unwrap();
        let rebuilt = rebuild_game(config, RULES_REV, &room.action_log).unwrap();
        assert_eq!(rebuilt.snapshot(), room.game.as_ref().unwrap().snapshot());
        rounds_seen
    }

    #[test]
    fn resume_at_many_points_continues_identically() {
        // Reference: an uninterrupted game.
        let mut reference = started_room();
        while step(&mut reference) {}
        let total = reference.action_log.len();
        let full_record = active_record(&reference);

        for cut in (0..total).step_by(7).chain([total - 1]) {
            let mut record = full_record.clone();
            record.actions.truncate(cut);
            let mut resumed = Room::from_active_game(&record).unwrap();
            assert_eq!(resumed.phase, RoomPhase::InGame);
            assert_eq!(resumed.committed_actions, cut);
            assert!(resumed.players.iter().all(|p| !p.connected));
            // Seats 1 and 2 are bots; seat 0 is driven like the reference
            // (RandomStrategy with the per-decision RNG), so the remainder of
            // the game must replay identically.
            while step(&mut resumed) {}
            assert_eq!(
                resumed.action_log, reference.action_log,
                "diverged after resuming at action {cut}"
            );
        }
    }

    #[test]
    fn corrupted_hash_is_detected() {
        let mut room = started_room();
        for _ in 0..20 {
            step(&mut room);
        }
        let mut record = active_record(&room);
        record.actions[10].state_hash[0] ^= 0xff;
        let err = Room::from_active_game(&record).err().unwrap();
        assert_eq!(err, ResumeError::HashMismatch { idx: 10 });
    }

    #[test]
    fn gap_in_log_and_wrong_actor_are_rejected() {
        let mut room = started_room();
        for _ in 0..10 {
            step(&mut room);
        }
        let mut gap = active_record(&room);
        gap.actions.remove(3);
        assert!(matches!(
            Room::from_active_game(&gap),
            Err(ResumeError::BadLog(_))
        ));

        let mut wrong = active_record(&room);
        let last = wrong.actions.len() - 1;
        let seat = wrong.actions[last].actor_seat.unwrap();
        wrong.actions[last].actor_seat = Some((seat + 1) % 3);
        assert!(matches!(
            Room::from_active_game(&wrong),
            Err(ResumeError::BadLog(_))
        ));
    }

    #[test]
    fn rules_rev_mismatch_is_unrecoverable() {
        let room = started_room();
        let mut record = active_record(&room);
        record.rules_rev = RULES_REV + 1;
        assert_eq!(
            Room::from_active_game(&record).err().unwrap(),
            ResumeError::RulesRevMismatch {
                stored: RULES_REV + 1,
                current: RULES_REV
            }
        );
    }

    #[test]
    fn rollback_restores_last_committed_state() {
        let mut room = started_room();
        for _ in 0..15 {
            step(&mut room);
        }
        room.mark_committed();
        let committed = room.game.as_ref().unwrap().snapshot();
        for _ in 0..5 {
            step(&mut room);
        }
        assert_eq!(room.uncommitted_actions().len(), 5);
        room.rollback_uncommitted().unwrap();
        assert_eq!(room.action_log.len(), 15);
        assert!(room.uncommitted_actions().is_empty());
        assert_eq!(room.game.as_ref().unwrap().snapshot(), committed);
    }

    #[test]
    fn rollback_of_final_action_reopens_the_game() {
        let mut room = started_room();
        while room.phase == RoomPhase::InGame {
            room.mark_committed();
            step(&mut room);
        }
        assert_eq!(room.phase, RoomPhase::GameOver);
        room.rollback_uncommitted().unwrap();
        assert_eq!(room.phase, RoomPhase::InGame);
        assert!(room.last_winners.is_empty());
        // Playing on reaches the same end.
        while step(&mut room) {}
        assert_eq!(room.phase, RoomPhase::GameOver);
    }

    #[test]
    fn replay_bundle_covers_every_step_and_roundtrips() {
        let mut room = started_room();
        while step(&mut room) {}
        let (seats, config) = room.game_record.clone().unwrap();
        let bundle = build_replay_bundle(&config, &seats, RULES_REV, &room.action_log).unwrap();
        assert_eq!(bundle.steps.len(), room.action_log.len() + 1);
        assert_eq!(bundle.steps[0].label, "Deal");
        assert_eq!(
            bundle.steps.last().unwrap().view_after,
            room.game.as_ref().unwrap().snapshot()
        );
        let outcome = bundle.header.outcome.as_ref().expect("finished game");
        assert!(outcome.rounds >= 1);
        assert_eq!(
            bundle.header.seats[1].bot_strategy.as_deref(),
            Some("Greedy")
        );

        let bytes = encode_bundle(&bundle).unwrap();
        let json = decode_bundle_json(&bytes).unwrap();
        let decoded: ReplayBundle = serde_json::from_slice(&json).unwrap();
        assert_eq!(decoded.steps.len(), bundle.steps.len());
        assert_eq!(decoded.replay_format, REPLAY_FORMAT);
    }
}
