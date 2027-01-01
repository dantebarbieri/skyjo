//! History for browser-played games (local games against the computer).
//!
//! The browser submits a finished local game to `POST /api/history/local`.
//! The server replays it with its own engine, checking every action for
//! legality and that the game reached `GameOver`, then stores it like a
//! finished server game (room, actions, replay bundle) and stages the history
//! report in the same transaction. Computer moves are checked for legality
//! only; they are not re-derived from their strategies.

use std::collections::{HashMap, VecDeque};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use skyjo_core::{ActionNeeded, InteractiveGame, PlayerAction, RULES_REV};
use uuid::Uuid;

use crate::bot_names::{pick_bot_name, same_name};
use crate::messages::PlayerSlotType;
use crate::resume::{GameRoomConfig, LoggedAction, SeatRecord};

/// UUIDv5 namespace for `local_ref`s of browser-played games (history.md).
pub const LOCAL_REF_NAMESPACE: Uuid = uuid::uuid!("9d3b5c1e-2f4a-4b8e-9a61-6c0d7e2f4a10");
pub const SUBMISSION_SCHEMA: u32 = 1;
pub const MAX_BODY_BYTES: usize = 1 << 20;
pub const SUBMISSIONS_PER_HOUR: usize = 120;
/// `room_code` stored for browser-played games.
pub const LOCAL_ROOM_CODE: &str = "LOCAL";
const MAX_START_AGE_SECS: i64 = 7 * 24 * 60 * 60;
const MAX_ACTIONS: usize = 50_000;
const MAX_NAME_CHARS: usize = 64;

/// Stored in the game's `config.local` to answer resubmissions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalGameInfo {
    pub client_game_id: String,
    /// SHA-256 (hex) of the canonical submission JSON.
    pub body_sha256: String,
    pub client_engine_build: String,
    pub human_seat: usize,
    /// The human seat has the account's name. Older games have what was typed.
    #[serde(default)]
    pub account_name: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LocalSubmission {
    pub schema: u32,
    pub client_game_id: String,
    pub rules_rev: u32,
    pub engine_build: String,
    pub started_at: String,
    pub ended_at: String,
    pub human_seat: usize,
    pub record: LocalRecord,
}

/// The browser's saved game: its configuration and every applied action.
#[derive(Debug, Clone, Deserialize)]
pub struct LocalRecord {
    pub config: LocalConfig,
    pub actions: Vec<PlayerAction>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LocalConfig {
    pub num_players: usize,
    pub player_names: Vec<String>,
    /// `"Human"` or `"Bot:<strategy>"` per seat.
    pub player_types: Vec<String>,
    pub rules: String,
    pub seed: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LocalError {
    Invalid(String),
    UnsupportedRules,
}

/// A submission replayed and accepted by the engine.
#[derive(Debug, Clone)]
pub struct VerifiedGame {
    pub seats: Vec<SeatRecord>,
    pub config: GameRoomConfig,
    pub actions: Vec<LoggedAction>,
    pub final_scores: Vec<i32>,
    pub rounds: usize,
}

pub fn local_ref(game_id: &str, account_id: Uuid, client_game_id: &str) -> Uuid {
    Uuid::new_v5(
        &LOCAL_REF_NAMESPACE,
        format!("{game_id}:{account_id}:{client_game_id}").as_bytes(),
    )
}

/// SHA-256 (hex) of the submission's canonical JSON (keys sorted).
pub fn body_sha256(value: &serde_json::Value) -> String {
    let bytes = serde_json::to_vec(&canonical(value)).expect("JSON value serializes");
    Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn canonical(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let sorted: std::collections::BTreeMap<_, _> =
                map.iter().map(|(k, v)| (k.clone(), canonical(v))).collect();
            serde_json::Value::Object(sorted.into_iter().collect())
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(canonical).collect())
        }
        other => other.clone(),
    }
}

fn bot_strategy(player_type: &str) -> Option<&str> {
    player_type.strip_prefix("Bot:").filter(|s| {
        let base = s.split(':').next().unwrap_or_default();
        crate::strategies::available_strategies()
            .iter()
            .any(|a| a == base)
    })
}

/// Replay a submission with the server's engine. Bot seats get no account
/// here; the caller links their bot accounts.
pub fn verify(
    submission: &LocalSubmission,
    account_id: Uuid,
    info: LocalGameInfo,
) -> Result<VerifiedGame, LocalError> {
    let invalid = |msg: &str| Err(LocalError::Invalid(msg.to_string()));
    if submission.schema != SUBMISSION_SCHEMA {
        return invalid("unknown schema");
    }
    if submission.rules_rev != RULES_REV {
        return Err(LocalError::UnsupportedRules);
    }
    let cfg = &submission.record.config;
    let rules =
        crate::strategies::make_rules(&cfg.rules).map_err(|_| LocalError::UnsupportedRules)?;
    let n = cfg.num_players;
    if !skyjo_core::strategies::Grandmaster::TABLES.contains(&n)
        && cfg
            .player_types
            .iter()
            .any(|s| s.starts_with("Bot:Grandmaster"))
    {
        return invalid(skyjo_core::strategies::Grandmaster::REQUIREMENT);
    }
    if !(2..=8).contains(&n) || cfg.player_names.len() != n || cfg.player_types.len() != n {
        return invalid("player count does not match the seats");
    }
    if cfg
        .player_names
        .iter()
        .any(|name| name.chars().count() > MAX_NAME_CHARS)
    {
        return invalid("player name too long");
    }
    let human = submission.human_seat;
    if cfg.player_types.get(human).map(String::as_str) != Some("Human") {
        return invalid("human_seat is not a human seat");
    }
    let mut seats = Vec::with_capacity(n);
    for (seat, player_type) in cfg.player_types.iter().enumerate() {
        let slot_type = if seat == human {
            PlayerSlotType::Human
        } else {
            match bot_strategy(player_type) {
                Some(strategy) => PlayerSlotType::Bot {
                    strategy: strategy.to_string(),
                },
                None => return invalid("every other seat must be a computer player"),
            }
        };
        seats.push(SeatRecord {
            seat,
            name: cfg.player_names[seat].clone(),
            slot_type,
            was_human: seat == human,
            user_id: None,
            token_hash: None,
            account_id: (seat == human).then_some(account_id),
            account_kind: (seat == human).then_some(game_accounts::AccountKind::Full),
        });
    }
    if submission.record.actions.len() > MAX_ACTIONS {
        return invalid("too many actions");
    }

    let mut game = InteractiveGame::new(rules, n, cfg.player_names.clone(), cfg.seed)
        .map_err(|e| LocalError::Invalid(e.to_string()))?;
    let mut actions = Vec::with_capacity(submission.record.actions.len());
    for (idx, action) in submission.record.actions.iter().enumerate() {
        if game.is_game_over() {
            return invalid("actions after the game ended");
        }
        let actor_seat = game.current_player_index();
        game.apply_action(action.clone())
            .map_err(|e| LocalError::Invalid(format!("action {idx}: {e}")))?;
        actions.push(LoggedAction {
            idx: idx as u64,
            actor_seat,
            action: action.clone(),
            state_hash: crate::resume::state_hash(&game),
        });
    }
    let ActionNeeded::GameOver { final_scores, .. } = game.get_action_needed() else {
        return invalid("the game did not end");
    };
    let rounds = game.build_history().rounds.len();
    let config = GameRoomConfig {
        seed: cfg.seed,
        rules_name: cfg.rules.clone(),
        num_players: n,
        creator: human,
        player_names: cfg.player_names.clone(),
        turn_timer_secs: None,
        disconnect_bot_timeout_secs: None,
        banned_ips: Vec::new(),
        genetic_genome: None,
        genetic_games_trained: 0,
        genetic_generation: 0,
        queue: None,
        local: Some(info),
        party_id: None,
    };
    Ok(VerifiedGame {
        seats,
        config,
        actions,
        final_scores,
        rounds,
    })
}

/// Server-side `(started_at, ended_at)` from the untrusted client clock.
pub fn clamp_times(started_at: &str, ended_at: &str, now: i64) -> (i64, i64) {
    let parse = |s: &str| {
        chrono::DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|t| t.timestamp())
    };
    let ended = parse(ended_at).map_or(now, |t| t.min(now));
    let started = parse(started_at)
        .filter(|&s| s < ended && ended - s <= MAX_START_AGE_SECS)
        .unwrap_or(ended);
    (started, ended)
}

/// Put the account's own name on its seat: on a shared device the setup may
/// still have someone else's. A bot with the same name gets another one.
fn name_player(config: &mut LocalConfig, human: usize, name: &str) {
    let names = &mut config.player_names;
    if human >= names.len() {
        return;
    }
    names[human] = name.to_string();
    for i in (0..names.len()).filter(|&i| i != human) {
        if same_name(&names[i], name) {
            let taken: Vec<&str> = names.iter().map(String::as_str).collect();
            names[i] = pick_bot_name(&taken);
        }
    }
}

/// Sliding one-hour window of submissions per account.
#[derive(Default)]
pub struct SubmissionLimiter {
    seen: std::sync::Mutex<HashMap<Uuid, VecDeque<i64>>>,
}

impl SubmissionLimiter {
    pub fn allow(&self, account: Uuid, now: i64) -> bool {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.retain(|_, times| times.back().is_some_and(|&t| now - t < 3600));
        let times = seen.entry(account).or_default();
        while times.front().is_some_and(|&t| now - t >= 3600) {
            times.pop_front();
        }
        if times.len() >= SUBMISSIONS_PER_HOUR {
            return false;
        }
        times.push_back(now);
        true
    }
}

/// Outcome of storing a verified local game.
pub enum StoreOutcome {
    Stored,
    /// A game already exists under this `local_ref`, with this body hash.
    Exists(Option<String>),
}

fn reply(status: StatusCode, body: serde_json::Value) -> Response {
    (status, Json(body)).into_response()
}

fn saved(status: &str, local_ref: Uuid) -> Response {
    reply(
        StatusCode::OK,
        serde_json::json!({
            "status": status,
            "local_ref": local_ref,
            "replay_url": format!("/replay/{local_ref}"),
        }),
    )
}

fn invalid_record() -> Response {
    reply(
        StatusCode::UNPROCESSABLE_ENTITY,
        serde_json::json!({ "error": "invalid_record" }),
    )
}

fn existing(local_ref: Uuid, stored_hash: Option<String>, hash: &str) -> Response {
    if stored_hash.as_deref() == Some(hash) {
        saved("duplicate", local_ref)
    } else {
        reply(
            StatusCode::CONFLICT,
            serde_json::json!({ "error": "conflict" }),
        )
    }
}

/// `POST /api/history/local`.
pub async fn submit_local_game(
    State(state): State<crate::AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let unauthorized = || {
        reply(
            StatusCode::UNAUTHORIZED,
            serde_json::json!({ "error": "unauthorized" }),
        )
    };
    let Some(accounts) = state.persistence.accounts().cloned() else {
        return unauthorized();
    };
    let player = match accounts.verify_bearer(&headers) {
        Ok(Some(player)) => player,
        Err(e @ crate::error::ServerError::AccountsUnreachable) => return e.into_response(),
        _ => return unauthorized(),
    };
    if player.guest {
        return reply(StatusCode::OK, serde_json::json!({ "status": "ignored" }));
    }
    let now = game_accounts::client::unix_now();
    if !accounts.local_limiter.allow(player.id, now) {
        return crate::error::ServerError::RateLimited.into_response();
    }

    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return invalid_record();
    };
    let Ok(mut submission) = serde_json::from_value::<LocalSubmission>(value.clone()) else {
        return invalid_record();
    };
    if submission.client_game_id.is_empty() || submission.client_game_id.len() > 64 {
        return invalid_record();
    }
    let hash = body_sha256(&value);
    let local_ref = local_ref(accounts.game_id(), player.id, &submission.client_game_id);
    match state.persistence.local_game_hash(local_ref).await {
        Ok(Some(stored)) => return existing(local_ref, stored, &hash),
        Ok(None) => {}
        Err(e) => {
            tracing::error!(%local_ref, "local game lookup failed: {e}");
            return crate::error::ServerError::InternalError(e.to_string()).into_response();
        }
    }

    let info = LocalGameInfo {
        client_game_id: submission.client_game_id.clone(),
        body_sha256: hash.clone(),
        client_engine_build: submission.engine_build.clone(),
        human_seat: submission.human_seat,
        account_name: true,
    };
    name_player(
        &mut submission.record.config,
        submission.human_seat,
        &player.name,
    );
    let verified = match verify(&submission, player.id, info) {
        Ok(v) => v,
        Err(LocalError::UnsupportedRules) => {
            return reply(
                StatusCode::UNPROCESSABLE_ENTITY,
                serde_json::json!({ "error": "unsupported_rules" }),
            );
        }
        Err(LocalError::Invalid(reason)) => {
            tracing::info!(%local_ref, "rejected local game: {reason}");
            return invalid_record();
        }
    };
    let mut seats = verified.seats.clone();
    for seat in seats.iter_mut() {
        if let PlayerSlotType::Bot { strategy } = &seat.slot_type {
            seat.account_id = accounts.bot_account(strategy).await;
        }
    }
    let (started_at, ended_at) = clamp_times(&submission.started_at, &submission.ended_at, now);
    match state
        .persistence
        .store_local_game(local_ref, &seats, &verified, started_at, ended_at)
        .await
    {
        Ok(StoreOutcome::Stored) => saved("stored", local_ref),
        Ok(StoreOutcome::Exists(stored)) => existing(local_ref, stored, &hash),
        Err(e) => {
            tracing::error!(%local_ref, "storing local game failed: {e}");
            crate::error::ServerError::InternalError(e.to_string()).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_ref_is_stable_and_scoped() {
        let a = Uuid::nil();
        let r = local_ref("skyjo", a, "g1");
        assert_eq!(r, local_ref("skyjo", a, "g1"));
        assert_eq!(r.get_version_num(), 5);
        assert_ne!(r, local_ref("skyjo", Uuid::new_v4(), "g1"));
        assert_ne!(r, local_ref("skyjo", a, "g2"));
    }

    #[test]
    fn body_hash_ignores_key_order() {
        let a: serde_json::Value = serde_json::from_str(r#"{"a":1,"b":{"c":2,"d":3}}"#).unwrap();
        let b: serde_json::Value = serde_json::from_str(r#"{"b":{"d":3,"c":2},"a":1}"#).unwrap();
        assert_eq!(body_sha256(&a), body_sha256(&b));
    }

    #[test]
    fn timestamps_are_clamped() {
        let now = 1_800_000_000;
        let at = |t: i64| chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339();
        assert_eq!(
            clamp_times(&at(now - 60), &at(now - 10), now),
            (now - 60, now - 10)
        );
        // Future end is clamped to now.
        assert_eq!(
            clamp_times(&at(now - 60), &at(now + 999), now),
            (now - 60, now)
        );
        // Start after end, or more than 7 days before it, falls back to the end.
        assert_eq!(
            clamp_times(&at(now), &at(now - 10), now),
            (now - 10, now - 10)
        );
        assert_eq!(
            clamp_times(&at(now - 8 * 86_400), &at(now), now),
            (now, now)
        );
        assert_eq!(clamp_times("junk", "junk", now), (now, now));
    }

    #[test]
    fn limiter_allows_120_per_hour() {
        let limiter = SubmissionLimiter::default();
        let id = Uuid::new_v4();
        for _ in 0..SUBMISSIONS_PER_HOUR {
            assert!(limiter.allow(id, 1000));
        }
        assert!(!limiter.allow(id, 1000));
        assert!(limiter.allow(Uuid::new_v4(), 1000));
        assert!(limiter.allow(id, 1000 + 3600));
    }
}
