//! Shared-accounts integration (design §7, §8). Entirely inert unless
//! `ACCOUNTS_INTERNAL_URL` is set: with it unset, no handle is installed and
//! every code path behaves exactly as before.
//!
//! When enabled:
//! - room create/join accept `Authorization: Bearer <accounts token>` and bind
//!   the seat to the account (no room session token is minted);
//! - the WebSocket admits account seats with a first-frame `Hello`, and
//!   closes them with 4401 on revocation, suspension or key removal;
//! - games whose every seat resolves to an account (humans by token, bots via
//!   the accounts service's bot profiles) open a casual ledger match in the
//!   same transaction as the game's durable record, and report the result in
//!   the same transaction as the final action.

use std::sync::Arc;

use game_accounts::{
    AbandonReason, AccountKind, AccountsClient, AuthError, HISTORY_SCHEMA, HelloAuth, HistoryBot,
    HistoryEnd, HistoryReport, HistorySeat, HistorySeatKind, HttpTransport, MatchResult,
    MatchSource, OpenMatch, Placement, Player, RecordError, ScoreOrder, Seat, SeatEnd, SeatResult,
    Store, TimeControl, TokenVerifier,
};
use uuid::Uuid;

use crate::error::ServerError;
use crate::messages::PlayerSlotType;
use crate::resume::{GameRoomConfig, SeatRecord};

/// Ledger pool for room games. Room games are never rated (§7.4).
pub const ROOM_POOL: &str = "skyjo:casual";
pub const DEFAULT_GAME_ID: &str = "skyjo";

/// Turn length reported when a room has no turn timer.
const UNTIMED_TURN_SECS: u32 = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountsConfig {
    pub internal_url: String,
    pub public_url: String,
    pub game_id: String,
    pub credential: String,
}

impl AccountsConfig {
    /// `Ok(None)` when `ACCOUNTS_INTERNAL_URL` is unset or empty.
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let non_empty = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let Some(internal_url) = non_empty("ACCOUNTS_INTERNAL_URL") else {
            return Ok(None);
        };
        let public_url = non_empty("ACCOUNTS_PUBLIC_URL")
            .ok_or("ACCOUNTS_PUBLIC_URL is required when ACCOUNTS_INTERNAL_URL is set")?;
        let game_id = non_empty("ACCOUNTS_GAME_ID").unwrap_or_else(|| DEFAULT_GAME_ID.to_string());
        let credential = match (
            non_empty("ACCOUNTS_CREDENTIAL_FILE"),
            non_empty("ACCOUNTS_CREDENTIAL"),
        ) {
            (Some(path), _) => std::fs::read_to_string(&path)
                .map_err(|e| format!("reading ACCOUNTS_CREDENTIAL_FILE {path}: {e}"))?
                .trim()
                .to_string(),
            (None, Some(value)) => value,
            (None, None) => {
                return Err(
                    "ACCOUNTS_CREDENTIAL_FILE (or ACCOUNTS_CREDENTIAL) is required when \
                     ACCOUNTS_INTERNAL_URL is set"
                        .into(),
                );
            }
        };
        if credential.is_empty() {
            return Err("accounts game credential is empty".into());
        }
        Ok(Some(Self {
            internal_url,
            public_url: public_url.trim_end_matches('/').to_string(),
            game_id,
            credential,
        }))
    }
}

/// The game-accounts store lives in the `game_accounts` schema of Skyjo's own
/// database (its table names overlap Skyjo's public ones).
pub fn store_url(database_url: &str) -> String {
    let sep = if database_url.contains('?') { '&' } else { '?' };
    format!("{database_url}{sep}options=-c%20search_path%3Dgame_accounts")
}

pub struct Accounts {
    client: AccountsClient,
    tasks: std::sync::Mutex<Option<game_accounts::client::BackgroundTasks>>,
    game_id: String,
    /// Per-account limit for `POST /api/history/local`.
    pub local_limiter: crate::local_history::SubmissionLimiter,
}

impl Accounts {
    /// Connect the ledger store (Postgres, `game_accounts` schema) and the
    /// internal API. Migration 007 must have created the schema.
    pub async fn connect(config: &AccountsConfig, database_url: &str) -> Result<Self, String> {
        let store = Store::connect(&store_url(database_url))
            .await
            .map_err(|e| format!("accounts store: {e}"))?;
        let transport = HttpTransport::new(&config.internal_url, config.credential.clone())
            .map_err(|e| format!("accounts transport: {e}"))?;
        let client = AccountsClient::with_transport(
            &config.public_url,
            &config.game_id,
            store,
            Arc::new(transport),
            game_accounts::client::unix_now(),
        )
        .await
        .map_err(|e| format!("accounts client: {e}"))?;
        let mut accounts = Self::from_client(client);
        accounts.game_id = config.game_id.clone();
        Ok(accounts)
    }

    pub fn from_client(client: AccountsClient) -> Self {
        Self {
            client,
            tasks: std::sync::Mutex::new(None),
            game_id: DEFAULT_GAME_ID.to_string(),
            local_limiter: Default::default(),
        }
    }

    /// The Accounts game id (`ACCOUNTS_GAME_ID`).
    pub fn game_id(&self) -> &str {
        &self.game_id
    }

    /// Start delivery, health, cache and event tasks for the server lifetime.
    pub fn start(&self) {
        let tasks = self.client.start();
        if let Ok(mut slot) = self.tasks.lock() {
            *slot = Some(tasks);
        }
    }

    pub fn client(&self) -> &AccountsClient {
        &self.client
    }

    pub fn verify(&self, token: &str) -> Result<Player, ServerError> {
        self.client.verify(token).map_err(auth_error)
    }

    /// Verify an optional `Authorization: Bearer` header. `Ok(None)` when absent.
    pub fn verify_bearer(
        &self,
        headers: &axum::http::HeaderMap,
    ) -> Result<Option<Player>, ServerError> {
        let Some(value) = headers.get(axum::http::header::AUTHORIZATION) else {
            return Ok(None);
        };
        let token = value
            .to_str()
            .ok()
            .and_then(|v| v.strip_prefix("Bearer "))
            .ok_or(ServerError::Unauthorized)?;
        self.verify(token).map(Some)
    }

    /// Like `verify_bearer`, for pages open to everyone: a bad token counts as
    /// none, but one that can't be checked right now is an error.
    pub fn known_caller(
        &self,
        headers: &axum::http::HeaderMap,
    ) -> Result<Option<Player>, ServerError> {
        match self.verify_bearer(headers) {
            Err(e @ ServerError::AccountsUnreachable) => Err(e),
            caller => Ok(caller.unwrap_or(None)),
        }
    }

    /// Bot account for a room bot strategy (`Greedy`, `Genetic:<saved>`, ...).
    /// Reads the cached profiles, refreshing them on a miss (first boot, or a
    /// bot profiled since the last refresh).
    pub async fn bot_account(&self, strategy: &str) -> Option<Uuid> {
        if let Ok(bots) = self.client.bots().await
            && let Some(id) = bot_account_in(&bots, strategy)
        {
            return Some(id);
        }
        let bots = self.client.refresh_bots().await.ok()?;
        bot_account_in(&bots, strategy)
    }

    /// Reconcile ledger entries after a restart: resumed rooms continue, all
    /// other unfinished entries are abandoned as unrecoverable.
    pub async fn recover(&self, resumed: &[Uuid]) {
        let entries = match self.client.store().ledger_entries().await {
            Ok(entries) => entries,
            Err(e) => {
                tracing::error!("accounts ledger unavailable at startup: {e}");
                return;
            }
        };
        for (local_ref, entry) in entries {
            if entry.terminal.is_some() {
                continue;
            }
            let resumable = resumed.contains(&local_ref);
            match self.client.store().recover(local_ref, resumable).await {
                Ok(()) | Err(RecordError::MissingMatch) => {}
                Err(e) => tracing::error!(%local_ref, "accounts ledger recovery failed: {e}"),
            }
        }
    }

    /// Whether this game has an open ledger match.
    pub async fn has_match(&self, local_ref: Uuid) -> bool {
        matches!(self.client.store().ledger(local_ref).await, Ok(Some(_)))
    }

    /// Stage an unrecoverable abandon for a game whose ledger match is open.
    pub async fn abandon(&self, local_ref: Uuid) {
        if !self.has_match(local_ref).await {
            return;
        }
        let result = async {
            let mut tx = self.client.store().begin().await?;
            let _staged = self
                .client
                .abandon(&mut tx, local_ref, AbandonReason::Unrecoverable)
                .await?;
            tx.commit().await
        }
        .await;
        if let Err(e) = result {
            tracing::error!(%local_ref, "accounts abandon failed: {e}");
        }
    }

    pub async fn record_shutdown(&self) {
        if let Err(e) = self
            .client
            .store()
            .record_shutdown(game_accounts::client::unix_now())
            .await
        {
            tracing::warn!("accounts shutdown marker not recorded: {e}");
        }
        if let Ok(mut slot) = self.tasks.lock() {
            slot.take();
        }
    }
}

pub fn auth_error(e: AuthError) -> ServerError {
    match e {
        AuthError::NeedsSnapshot | AuthError::UnknownKey => ServerError::AccountsUnreachable,
        _ => ServerError::Unauthorized,
    }
}

/// Exact strategy match first, then the base strategy (`Genetic:<saved>` → `Genetic`).
pub fn bot_account_in(bots: &[game_accounts::BotProfile], strategy: &str) -> Option<Uuid> {
    let base = strategy.split(':').next().unwrap_or(strategy);
    bots.iter()
        .find(|b| b.strategy.eq_ignore_ascii_case(strategy))
        .or_else(|| bots.iter().find(|b| b.strategy.eq_ignore_ascii_case(base)))
        .map(|b| b.account_id)
}

/// Build the ledger open for a room game, or `None` when some seat has no
/// account (such games are played and logged locally, unreported).
pub fn build_open(
    local_ref: Uuid,
    room_code: &str,
    seats: &[SeatRecord],
    config: &GameRoomConfig,
) -> Option<OpenMatch> {
    let ledger_seats = seats
        .iter()
        .map(|s| {
            Some(Seat {
                seat: u16::try_from(s.seat).ok()?,
                account_id: s.account_id?,
                bot: matches!(s.slot_type, PlayerSlotType::Bot { .. }),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    if !(2..=8).contains(&ledger_seats.len()) {
        return None;
    }
    Some(OpenMatch {
        local_ref,
        pool: ROOM_POOL.to_string(),
        rules_version: skyjo_core::RULES_REV.to_string(),
        source: MatchSource::Room,
        request_id: None,
        room_code: room_code.to_string(),
        seats: ledger_seats,
        time_control: TimeControl::Realtime {
            turn_secs: config
                .turn_timer_secs
                .and_then(|s| u32::try_from(s).ok())
                .unwrap_or(UNTIMED_TURN_SECS),
        },
        rated: false,
        variant: config.rules_name.clone(),
        config: serde_json::json!({
            "rules": config.rules_name,
            "num_players": config.num_players,
        }),
    })
}

/// Forfeited seats with when they forfeited, from a ledger entry's recorded
/// seat outcomes.
pub fn forfeits(entry: &game_accounts::LedgerEntry) -> Vec<(u16, i64)> {
    entry
        .outcomes
        .iter()
        .filter(|o| o.item.kind != game_accounts::OutcomeKind::Finished)
        .map(|o| (o.item.seat, o.item.at))
        .collect()
}

/// Placements (§9.3): non-leavers by final cumulative score (lowest first,
/// ties share a place), then leavers below them, earliest leaver last.
pub fn placements(final_scores: &[i32], forfeits: &[(u16, i64)]) -> Vec<Placement> {
    let forfeit_at = |seat: usize| {
        forfeits
            .iter()
            .find(|(s, _)| *s as usize == seat)
            .map(|(_, at)| *at)
    };
    let stayers: Vec<usize> = (0..final_scores.len())
        .filter(|&s| forfeit_at(s).is_none())
        .collect();
    (0..final_scores.len())
        .map(|seat| {
            let place = match forfeit_at(seat) {
                None => {
                    1 + stayers
                        .iter()
                        .filter(|&&o| final_scores[o] < final_scores[seat])
                        .count()
                }
                Some(at) => {
                    1 + stayers.len()
                        + (0..final_scores.len())
                            .filter(|&o| forfeit_at(o).is_some_and(|o_at| o_at > at))
                            .count()
                }
            };
            Placement {
                seat: seat as u16,
                place: place as u16,
            }
        })
        .collect()
}

pub fn match_result(
    final_scores: &[i32],
    forfeits: &[(u16, i64)],
    moves: u64,
    duration_secs: u64,
) -> MatchResult {
    MatchResult {
        placements: placements(final_scores, forfeits),
        ended_at: game_accounts::client::unix_now(),
        duration_secs,
        moves,
        extra: serde_json::json!({ "final_scores": final_scores }),
    }
}

/// How a reported game ended.
#[derive(Debug, Clone)]
pub enum HistoryOutcome {
    /// Finished with cumulative totals (lower is better) after `rounds` rounds.
    Completed {
        final_scores: Vec<i32>,
        rounds: usize,
    },
    /// Ended without a result (reaped, unrecoverable).
    Abandoned,
}

/// Inputs for a game's history report.
pub struct HistoryGame<'a> {
    pub seats: &'a [SeatRecord],
    pub config: &'a GameRoomConfig,
    pub outcome: HistoryOutcome,
    pub forfeits: &'a [(u16, i64)],
    pub started_at: Option<i64>,
    pub ended_at: i64,
    pub moves: u64,
    pub replay: game_accounts::ReplayRef,
}

pub(crate) fn is_human(seat: &SeatRecord) -> bool {
    !matches!(seat.slot_type, PlayerSlotType::Bot { .. })
}

/// Seat kind for the report. A human seat bound to an account whose kind
/// was never seen in a token (matchmade seats) is sent as `full`; Accounts
/// downgrades it if the account is not a saved one.
pub fn seat_kind(seat: &SeatRecord) -> HistorySeatKind {
    if !is_human(seat) {
        return HistorySeatKind::Bot;
    }
    match (seat.account_id, &seat.account_kind) {
        (None, _) => HistorySeatKind::Anonymous,
        (Some(_), Some(AccountKind::Guest)) => HistorySeatKind::Guest,
        (Some(_), _) => HistorySeatKind::Full,
    }
}

/// A game is reported only if it had a human action and a full-account seat.
pub fn history_eligible(
    seats: &[SeatRecord],
    mut actor_seats: impl Iterator<Item = Option<usize>>,
) -> bool {
    let human = |seat: usize| seats.iter().any(|s| s.seat == seat && is_human(s));
    seats.iter().any(|s| seat_kind(s) == HistorySeatKind::Full)
        && actor_seats.any(|a| a.is_some_and(human))
}

/// Accounts IDs bound to human seats (replay access).
pub fn human_accounts(seats: &[SeatRecord]) -> Vec<Uuid> {
    seats
        .iter()
        .filter(|s| is_human(s))
        .filter_map(|s| s.account_id)
        .collect()
}

pub fn build_history(game: HistoryGame<'_>) -> HistoryReport {
    let config = game.config;
    let pool = config
        .queue
        .as_ref()
        .map(|q| q.pool.clone())
        .unwrap_or_else(|| ROOM_POOL.to_string());
    let rated = config.queue.as_ref().is_some_and(|q| q.rated);
    let forfeited = |seat: usize| game.forfeits.iter().any(|(s, _)| *s as usize == seat);
    let any_forfeit = !game.forfeits.is_empty();
    let places = match &game.outcome {
        HistoryOutcome::Completed { final_scores, .. } => placements(final_scores, game.forfeits),
        HistoryOutcome::Abandoned => Vec::new(),
    };
    let firsts = places.iter().filter(|p| p.place == 1).count();
    let seats = game
        .seats
        .iter()
        .map(|s| {
            let kind = seat_kind(s);
            let place = places
                .iter()
                .find(|p| p.seat as usize == s.seat)
                .map(|p| p.place);
            let (result, end, score, scores) = match &game.outcome {
                HistoryOutcome::Completed {
                    final_scores,
                    rounds,
                } => {
                    let result = match place {
                        Some(1) if firsts == 1 => SeatResult::Win,
                        Some(1) => SeatResult::Draw,
                        _ => SeatResult::Loss,
                    };
                    let end = if forfeited(s.seat) {
                        SeatEnd::Forfeit
                    } else if any_forfeit {
                        SeatEnd::OpponentForfeit
                    } else {
                        SeatEnd::Completed
                    };
                    let total = final_scores.get(s.seat).copied().map(f64::from);
                    let mut scores = std::collections::BTreeMap::new();
                    if let Some(total) = total {
                        scores.insert("total".to_string(), total);
                    }
                    scores.insert("rounds".to_string(), *rounds as f64);
                    (result, end, total, scores)
                }
                HistoryOutcome::Abandoned => {
                    let end = if forfeited(s.seat) {
                        SeatEnd::Forfeit
                    } else {
                        SeatEnd::Abandoned
                    };
                    (SeatResult::None, end, None, Default::default())
                }
            };
            HistorySeat {
                seat: s.seat as u16,
                account_id: match kind {
                    HistorySeatKind::Anonymous => None,
                    _ => s.account_id,
                },
                kind,
                display_name: config
                    .player_names
                    .get(s.seat)
                    .cloned()
                    .or_else(|| Some(s.name.clone())),
                bot: match &s.slot_type {
                    PlayerSlotType::Bot { strategy } => Some(HistoryBot {
                        strategy: strategy.clone(),
                        version: None,
                        difficulty: None,
                    }),
                    _ => None,
                },
                result,
                place: if matches!(game.outcome, HistoryOutcome::Abandoned) {
                    None
                } else {
                    place
                },
                end,
                score,
                scores,
                side: None,
                facets: Default::default(),
            }
        })
        .collect();
    let (end, metadata) = match &game.outcome {
        HistoryOutcome::Completed {
            final_scores,
            rounds,
        } => (
            HistoryEnd::Completed,
            serde_json::json!({
                "rules_name": config.rules_name,
                "num_players": config.num_players,
                "rounds": rounds,
                "final_scores": final_scores,
            }),
        ),
        HistoryOutcome::Abandoned => (
            HistoryEnd::Abandoned,
            serde_json::json!({
                "rules_name": config.rules_name,
                "num_players": config.num_players,
            }),
        ),
    };
    let mut facets = serde_json::Map::new();
    facets.insert("rules_name".into(), config.rules_name.clone().into());
    facets.insert("num_players".into(), config.num_players.into());
    let duration_secs = game
        .started_at
        .map(|s| (game.ended_at - s).max(0) as u64)
        .unwrap_or(0);
    HistoryReport {
        schema: HISTORY_SCHEMA,
        started_at: game.started_at,
        ended_at: game.ended_at,
        duration_secs,
        moves: game.moves,
        end,
        rated,
        pool,
        variant: config.rules_name.clone(),
        rules_version: skyjo_core::RULES_REV.to_string(),
        engine_build: crate::resume::ENGINE_BUILD.to_string(),
        score_order: Some(ScoreOrder::Asc),
        seats,
        metadata,
        facets,
        replay: game.replay,
    }
}

/// The replay reference for a stored (zstd) bundle.
pub fn replay_ref(stored: &[u8], finished_at: i64) -> game_accounts::ReplayRef {
    use base64::Engine;
    game_accounts::ReplayRef::for_bundle(&game_accounts::ReplayBundle {
        replay_format: crate::resume::REPLAY_FORMAT,
        rules_rev: skyjo_core::RULES_REV,
        engine_build: crate::resume::ENGINE_BUILD.to_string(),
        bundle: base64::engine::general_purpose::STANDARD.encode(stored),
        finished_at,
    })
}

pub fn player_kind(player: &Player) -> AccountKind {
    if player.guest {
        AccountKind::Guest
    } else {
        AccountKind::Full
    }
}

/// Admit a WebSocket by its first `Hello` frame and find the account's seat.
pub async fn admit_hello<F>(
    accounts: &Accounts,
    room: &crate::room::SharedRoom,
    first_frame: F,
) -> Result<(usize, Player), ServerError>
where
    F: std::future::Future<Output = Option<String>>,
{
    let mut hello = HelloAuth::new(std::time::Instant::now());
    let player = match hello
        .wait(
            first_frame,
            accounts.client.verifier(),
            game_accounts::client::unix_now(),
        )
        .await
    {
        Ok(player) => player,
        Err(AuthError::UnknownKey) => {
            // Fetch the new keys so the client's retry can be admitted.
            let client = accounts.client.clone();
            tokio::spawn(async move {
                let _ = client.refresh_jwks().await;
            });
            return Err(ServerError::AccountsUnreachable);
        }
        Err(e) => return Err(auth_error(e)),
    };
    // The room lock is only taken after the frame arrives.
    let seat = room
        .lock()
        .await
        .account_seat(player.id)
        .ok_or(ServerError::Unauthorized)?;
    Ok((seat, player))
}

/// Whether an accounts event (or, after a lagged subscription, the current
/// admission state) must close this admitted player's socket.
pub fn should_close(
    verifier: &TokenVerifier,
    player: &Player,
    event: Option<&game_accounts::EventEnvelope>,
) -> bool {
    let now = game_accounts::client::unix_now();
    match event {
        Some(envelope) => TokenVerifier::closes_player(&envelope.event, player, now),
        None => !verifier.admitted_player_allowed(player, now),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_unset_is_none() {
        assert_eq!(AccountsConfig::from_lookup(|_| None), Ok(None));
        assert_eq!(
            AccountsConfig::from_lookup(|k| (k == "ACCOUNTS_INTERNAL_URL").then(|| " ".into())),
            Ok(None)
        );
    }

    #[test]
    fn config_requires_public_url_and_credential() {
        let only_internal =
            |k: &str| (k == "ACCOUNTS_INTERNAL_URL").then(|| "http://accounts:8080".to_string());
        assert!(AccountsConfig::from_lookup(only_internal).is_err());
        let cfg = AccountsConfig::from_lookup(|k| match k {
            "ACCOUNTS_INTERNAL_URL" => Some("http://accounts:8080".into()),
            "ACCOUNTS_PUBLIC_URL" => Some("https://accounts.example/".into()),
            "ACCOUNTS_CREDENTIAL" => Some("secret".into()),
            _ => None,
        })
        .unwrap()
        .unwrap();
        assert_eq!(cfg.public_url, "https://accounts.example");
        assert_eq!(cfg.game_id, "skyjo");
    }

    #[test]
    fn store_url_sets_search_path() {
        assert_eq!(
            store_url("postgres://u:p@h/db"),
            "postgres://u:p@h/db?options=-c%20search_path%3Dgame_accounts"
        );
        assert_eq!(
            store_url("postgres://h/db?sslmode=disable"),
            "postgres://h/db?sslmode=disable&options=-c%20search_path%3Dgame_accounts"
        );
    }

    #[test]
    fn placements_share_ties() {
        let p = placements(&[40, 12, 40, 99], &[]);
        let places: Vec<u16> = p.iter().map(|p| p.place).collect();
        assert_eq!(places, vec![2, 1, 2, 4]);
    }

    #[test]
    fn leavers_rank_last_earliest_leaver_last() {
        // Seat 1 has the best total but left first; seat 3 left later.
        let p = placements(&[40, 5, 30, 10], &[(1, 100), (3, 200)]);
        let places: Vec<u16> = p.iter().map(|p| p.place).collect();
        assert_eq!(places, vec![2, 4, 1, 3]);
        // Leavers at the same instant share a place.
        let p = placements(&[1, 2, 3], &[(0, 7), (1, 7)]);
        let places: Vec<u16> = p.iter().map(|p| p.place).collect();
        assert_eq!(places, vec![2, 2, 1]);
    }

    #[test]
    fn bot_lookup_falls_back_to_base_strategy() {
        let id = Uuid::new_v4();
        let bots = vec![game_accounts::BotProfile {
            strategy: "Genetic".into(),
            strategy_version: "1".into(),
            account_id: id,
            name: "Genetic Bot".into(),
        }];
        assert_eq!(bot_account_in(&bots, "Genetic:gen-42"), Some(id));
        assert_eq!(bot_account_in(&bots, "Greedy"), None);
    }

    fn seat(seat: usize, slot_type: PlayerSlotType, account_id: Option<Uuid>) -> SeatRecord {
        SeatRecord {
            seat,
            name: format!("P{seat}"),
            slot_type,
            was_human: false,
            user_id: None,
            token_hash: None,
            account_id,
            account_kind: None,
        }
    }

    fn config() -> GameRoomConfig {
        GameRoomConfig {
            seed: 1,
            rules_name: "Standard".into(),
            num_players: 2,
            creator: 0,
            player_names: vec!["P0".into(), "P1".into()],
            turn_timer_secs: Some(30),
            disconnect_bot_timeout_secs: None,
            banned_ips: vec![],
            genetic_genome: None,
            genetic_games_trained: 0,
            genetic_generation: 0,
            queue: None,
            local: None,
            party_id: None,
        }
    }

    #[test]
    fn open_requires_every_seat_to_have_an_account() {
        let bot = PlayerSlotType::Bot {
            strategy: "Greedy".into(),
        };
        let partial = [
            seat(0, PlayerSlotType::Human, Some(Uuid::new_v4())),
            seat(1, bot.clone(), None),
        ];
        assert!(build_open(Uuid::new_v4(), "ABC123", &partial, &config()).is_none());

        let full = [
            seat(0, PlayerSlotType::Human, Some(Uuid::new_v4())),
            seat(1, bot, Some(Uuid::new_v4())),
        ];
        let open = build_open(Uuid::new_v4(), "ABC123", &full, &config()).unwrap();
        assert_eq!(open.pool, ROOM_POOL);
        assert_eq!(open.source, MatchSource::Room);
        assert!(!open.rated);
        assert!(!open.seats[0].bot && open.seats[1].bot);
        assert_eq!(open.time_control, TimeControl::Realtime { turn_secs: 30 });
    }
}
