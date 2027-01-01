use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use skyjo_core::history::{ColumnClearEvent, GameHistory, RoundHistory, TurnAction, TurnRecord};
use skyjo_core::strategy::DeckDrawAction;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use crate::messages::PlayerSlotType;
use crate::room::{PlayerSlotSnapshot, RoomPhase, RoomSnapshot};

#[derive(Debug)]
pub enum PersistenceError {
    Sqlx(sqlx::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
    NotFound(String),
    /// The shared-accounts ledger store failed.
    Accounts(String),
    /// The store is quiesced for a deploy; retry after the given delay.
    Paused(crate::quiesce::Paused),
    /// `game-admin drain on`: no new games start until the drain is lifted.
    Draining,
}

impl std::fmt::Display for PersistenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Paused(p) => write!(f, "paused, retry after {} ms", p.retry_after_ms),
            Self::Draining => write!(f, "draining: new games are not accepted"),
            Self::Sqlx(e) => write!(f, "database error: {e}"),
            Self::Io(e) => write!(f, "IO error: {e}"),
            Self::Json(e) => write!(f, "JSON error: {e}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Accounts(e) => write!(f, "accounts ledger error: {e}"),
        }
    }
}

impl std::error::Error for PersistenceError {}

impl From<sqlx::Error> for PersistenceError {
    fn from(e: sqlx::Error) -> Self {
        Self::Sqlx(e)
    }
}
impl From<game_accounts::RecordError> for PersistenceError {
    fn from(e: game_accounts::RecordError) -> Self {
        Self::Accounts(e.to_string())
    }
}
impl From<sqlx08::Error> for PersistenceError {
    fn from(e: sqlx08::Error) -> Self {
        Self::Accounts(e.to_string())
    }
}
impl From<std::io::Error> for PersistenceError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<serde_json::Error> for PersistenceError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

/// Every migration, in order.
const MIGRATIONS: &[(&str, &str)] = &[
    (
        "001_initial",
        include_str!("../../migrations/001_initial.sql"),
    ),
    (
        "002_users_auth",
        include_str!("../../migrations/002_users_auth.sql"),
    ),
    (
        "003_leaderboard",
        include_str!("../../migrations/003_leaderboard.sql"),
    ),
    (
        "004_snapshot_normalization",
        include_str!("../../migrations/004_snapshot_normalization.sql"),
    ),
    (
        "005_fix_num_rounds",
        include_str!("../../migrations/005_fix_num_rounds.sql"),
    ),
    (
        "006_resume",
        include_str!("../../migrations/006_resume.sql"),
    ),
    (
        "007_accounts",
        include_str!("../../migrations/007_accounts.sql"),
    ),
    (
        "008_party_links",
        include_str!("../../migrations/008_party_links.sql"),
    ),
    (
        "009_public_game_ids",
        include_str!("../../migrations/009_public_game_ids.sql"),
    ),
    (
        "010_visitor_bans",
        include_str!("../../migrations/010_visitor_bans.sql"),
    ),
];

/// Persistent storage layer backed by PostgreSQL.
#[derive(Clone)]
pub struct Persistence {
    pool: PgPool,
    gate: std::sync::Arc<crate::quiesce::StoreGate>,
    accounts: std::sync::Arc<std::sync::OnceLock<std::sync::Arc<crate::accounts::Accounts>>>,
    draining: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl From<crate::quiesce::Paused> for PersistenceError {
    fn from(p: crate::quiesce::Paused) -> Self {
        Self::Paused(p)
    }
}

impl Persistence {
    /// Connect to PostgreSQL and run migrations.
    pub async fn connect(database_url: &str) -> Result<Self, PersistenceError> {
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(database_url)
            .await?;

        let persistence = Self {
            pool,
            gate: std::sync::Arc::new(crate::quiesce::StoreGate::new()),
            accounts: Default::default(),
            draining: Default::default(),
        };
        persistence.migrate().await?;
        Ok(persistence)
    }

    /// Open the store read-only, without running migrations. Used by the
    /// offline `game-admin check-compat` / `export-replays` commands, which a
    /// candidate image runs against the live store (design §8.5).
    pub async fn connect_read_only(database_url: &str) -> Result<Self, PersistenceError> {
        use std::str::FromStr;
        let options = sqlx::postgres::PgConnectOptions::from_str(database_url)?
            .options([("default_transaction_read_only", "on")]);
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await?;
        Ok(Self {
            pool,
            gate: std::sync::Arc::new(crate::quiesce::StoreGate::new()),
            accounts: Default::default(),
            draining: Default::default(),
        })
    }

    /// While draining, no new game is registered (design §8.5 step 7). In
    /// memory only: a new container always starts accepting games.
    pub fn set_draining(&self, on: bool) {
        self.draining.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn check_not_draining(&self) -> Result<(), PersistenceError> {
        if self.is_draining() {
            Err(PersistenceError::Draining)
        } else {
            Ok(())
        }
    }

    /// Install the shared-accounts handle (only when accounts are configured).
    pub fn set_accounts(&self, accounts: std::sync::Arc<crate::accounts::Accounts>) {
        let _ = self.accounts.set(accounts);
    }

    /// The shared-accounts handle, if accounts are enabled.
    pub fn accounts(&self) -> Option<&std::sync::Arc<crate::accounts::Accounts>> {
        self.accounts.get()
    }

    /// Get a reference to the connection pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The quiesce barrier in front of the durable game store.
    pub fn gate(&self) -> &crate::quiesce::StoreGate {
        &self.gate
    }

    /// Run schema migrations.
    async fn migrate(&self) -> Result<(), PersistenceError> {
        // Create a migrations tracking table
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS _migrations (
                name TEXT PRIMARY KEY,
                applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )",
        )
        .execute(&self.pool)
        .await?;

        for &(name, sql) in MIGRATIONS {
            let applied: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM _migrations WHERE name = $1)")
                    .bind(name)
                    .fetch_one(&self.pool)
                    .await?;

            if !applied {
                // Wrap migration + tracking insert in a transaction for atomicity
                let mut tx = self.pool.begin().await?;
                sqlx::raw_sql(sql).execute(&mut *tx).await?;
                sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
                    .bind(name)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                tracing::info!("Applied migration: {name}");
            }
        }

        Ok(())
    }

    // NOTE: save_replay, load_replay, update_player_stats, get_player_stats removed ---
    // the underlying game_replays and player_stats tables were dropped by migration
    // 003_leaderboard. Use save_complete_game, list_games, get_game_detail,
    // reconstruct_game_history, and the player_lifetime_stats VIEW instead.

    /// Save a room snapshot using normalized tables.
    pub async fn save_room_snapshot(
        &self,
        snapshot: &RoomSnapshot,
    ) -> Result<(), PersistenceError> {
        let mut tx = self.pool.begin().await?;

        let phase_id = room_phase_to_id(&snapshot.phase);

        // Upsert the main snapshot row
        sqlx::query(
            "INSERT INTO room_snapshots (room_code, phase_id, num_players, rules_name, creator,
                turn_timer_secs, disconnect_bot_timeout_secs, game_state_json, party_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (room_code) DO UPDATE SET
                phase_id = EXCLUDED.phase_id,
                num_players = EXCLUDED.num_players,
                rules_name = EXCLUDED.rules_name,
                creator = EXCLUDED.creator,
                turn_timer_secs = EXCLUDED.turn_timer_secs,
                disconnect_bot_timeout_secs = EXCLUDED.disconnect_bot_timeout_secs,
                game_state_json = EXCLUDED.game_state_json,
                party_id = EXCLUDED.party_id,
                updated_at = NOW()",
        )
        .bind(&snapshot.code)
        .bind(phase_id)
        .bind(snapshot.num_players as i32)
        .bind(&snapshot.rules_name)
        .bind(snapshot.creator as i32)
        .bind(snapshot.turn_timer_secs.map(|v| v as i64))
        .bind(snapshot.disconnect_bot_timeout_secs.map(|v| v as i32))
        .bind(&snapshot.game_state_json)
        .bind(snapshot.party_id)
        .execute(&mut *tx)
        .await?;

        // Replace player slots
        sqlx::query("DELETE FROM room_snapshot_players WHERE room_code = $1")
            .bind(&snapshot.code)
            .execute(&mut *tx)
            .await?;

        for (idx, player) in snapshot.players.iter().enumerate() {
            let (slot_type_id, strategy_name) = player_slot_type_to_row(&player.slot_type);
            sqlx::query(
                "INSERT INTO room_snapshot_players
                    (room_code, slot_index, slot_type_id, player_name, strategy_name, was_human, account_id)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(&snapshot.code)
            .bind(idx as i32)
            .bind(slot_type_id)
            .bind(&player.name)
            .bind(strategy_name)
            .bind(player.was_human)
            .bind(player.account_id)
            .execute(&mut *tx)
            .await?;
        }

        // Replace banned IPs
        sqlx::query("DELETE FROM room_snapshot_banned_ips WHERE room_code = $1")
            .bind(&snapshot.code)
            .execute(&mut *tx)
            .await?;

        for ip in &snapshot.banned_ips {
            sqlx::query(
                "INSERT INTO room_snapshot_banned_ips (room_code, ip_address) VALUES ($1, $2)",
            )
            .bind(&snapshot.code)
            .bind(ip)
            .execute(&mut *tx)
            .await?;
        }

        // Replace last winners
        sqlx::query("DELETE FROM room_snapshot_last_winners WHERE room_code = $1")
            .bind(&snapshot.code)
            .execute(&mut *tx)
            .await?;

        for &winner_idx in &snapshot.last_winners {
            sqlx::query(
                "INSERT INTO room_snapshot_last_winners (room_code, player_index) VALUES ($1, $2)",
            )
            .bind(&snapshot.code)
            .bind(winner_idx as i32)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Load a room snapshot by room code.
    pub async fn load_room_snapshot(
        &self,
        room_code: &str,
    ) -> Result<Option<RoomSnapshot>, PersistenceError> {
        let row: Option<SnapshotRow> = sqlx::query_as(
            "SELECT room_code, phase_id, num_players, rules_name, creator,
                    turn_timer_secs, disconnect_bot_timeout_secs, game_state_json, party_id
             FROM room_snapshots WHERE room_code = $1",
        )
        .bind(room_code)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };

        let snapshot = self.build_room_snapshot(row).await?;
        Ok(Some(snapshot))
    }

    /// Load all room snapshots (for crash recovery on startup).
    /// Validates each snapshot and skips invalid ones with a warning log.
    pub async fn load_all_room_snapshots(&self) -> Result<Vec<RoomSnapshot>, PersistenceError> {
        let rows: Vec<SnapshotRow> = sqlx::query_as(
            "SELECT room_code, phase_id, num_players, rules_name, creator,
                    turn_timer_secs, disconnect_bot_timeout_secs, game_state_json, party_id
             FROM room_snapshots",
        )
        .fetch_all(&self.pool)
        .await?;

        if rows.is_empty() {
            return Ok(Vec::new());
        }

        let room_codes: Vec<String> = rows.iter().map(|r| r.room_code.clone()).collect();

        // Batch-fetch all child rows
        let all_players: Vec<BatchedSnapshotPlayerRow> = sqlx::query_as(
            "SELECT room_code, slot_index, slot_type_id, player_name, strategy_name, was_human, account_id
             FROM room_snapshot_players WHERE room_code = ANY($1) ORDER BY room_code, slot_index",
        )
        .bind(&room_codes)
        .fetch_all(&self.pool)
        .await?;

        let all_banned: Vec<(String, String)> = sqlx::query_as(
            "SELECT room_code, ip_address FROM room_snapshot_banned_ips
             WHERE room_code = ANY($1) ORDER BY room_code, ip_address",
        )
        .bind(&room_codes)
        .fetch_all(&self.pool)
        .await?;

        let all_winners: Vec<(String, i32)> = sqlx::query_as(
            "SELECT room_code, player_index FROM room_snapshot_last_winners
             WHERE room_code = ANY($1) ORDER BY room_code, player_index",
        )
        .bind(&room_codes)
        .fetch_all(&self.pool)
        .await?;

        // Group child rows by room_code
        let mut players_by_room: std::collections::HashMap<String, Vec<PlayerSlotSnapshot>> =
            std::collections::HashMap::new();
        for p in all_players {
            players_by_room
                .entry(p.room_code)
                .or_default()
                .push(PlayerSlotSnapshot {
                    name: p.player_name.unwrap_or_default(),
                    slot_type: row_to_player_slot_type(p.slot_type_id, p.strategy_name),
                    was_human: p.was_human,
                    account_id: p.account_id,
                });
        }

        let mut banned_by_room: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for (code, ip) in all_banned {
            banned_by_room.entry(code).or_default().push(ip);
        }

        let mut winners_by_room: std::collections::HashMap<String, Vec<usize>> =
            std::collections::HashMap::new();
        for (code, idx) in all_winners {
            winners_by_room.entry(code).or_default().push(idx as usize);
        }

        // Assemble and validate snapshots
        let mut snapshots = Vec::with_capacity(rows.len());
        for row in rows {
            let code = row.room_code.clone();
            let num_players = row.num_players.unwrap_or(0) as usize;
            let creator = row.creator as usize;
            let rules_name = row.rules_name.clone().unwrap_or_default();
            let players = players_by_room.remove(&code).unwrap_or_default();

            // Validate: skip corrupted/incomplete snapshots
            if num_players == 0 {
                tracing::warn!(room = %code, "Skipping snapshot: num_players is 0");
                continue;
            }
            if rules_name.is_empty() {
                tracing::warn!(room = %code, "Skipping snapshot: rules_name is empty");
                continue;
            }
            if players.len() != num_players {
                tracing::warn!(
                    room = %code,
                    expected = num_players,
                    actual = players.len(),
                    "Skipping snapshot: player count mismatch"
                );
                continue;
            }
            if creator >= num_players {
                tracing::warn!(
                    room = %code,
                    creator,
                    num_players,
                    "Skipping snapshot: creator index out of bounds"
                );
                continue;
            }

            snapshots.push(RoomSnapshot {
                code: row.room_code,
                phase: id_to_room_phase(row.phase_id),
                num_players,
                creator,
                players,
                rules_name,
                turn_timer_secs: row.turn_timer_secs.map(|v| v as u64),
                disconnect_bot_timeout_secs: row.disconnect_bot_timeout_secs.map(|v| v as u32),
                game_state_json: row.game_state_json,
                banned_ips: banned_by_room.remove(&code).unwrap_or_default(),
                last_winners: winners_by_room.remove(&code).unwrap_or_default(),
                party_id: row.party_id,
            });
        }
        Ok(snapshots)
    }

    /// Build a `RoomSnapshot` from a DB row + child table queries.
    async fn build_room_snapshot(
        &self,
        row: SnapshotRow,
    ) -> Result<RoomSnapshot, PersistenceError> {
        let player_rows: Vec<SnapshotPlayerRow> = sqlx::query_as(
            "SELECT slot_index, slot_type_id, player_name, strategy_name, was_human, account_id
             FROM room_snapshot_players WHERE room_code = $1 ORDER BY slot_index",
        )
        .bind(&row.room_code)
        .fetch_all(&self.pool)
        .await?;

        let banned_ips: Vec<String> = sqlx::query_scalar(
            "SELECT ip_address FROM room_snapshot_banned_ips WHERE room_code = $1
             ORDER BY ip_address",
        )
        .bind(&row.room_code)
        .fetch_all(&self.pool)
        .await?;

        let last_winners: Vec<i32> = sqlx::query_scalar(
            "SELECT player_index FROM room_snapshot_last_winners WHERE room_code = $1
             ORDER BY player_index",
        )
        .bind(&row.room_code)
        .fetch_all(&self.pool)
        .await?;

        let players = player_rows
            .into_iter()
            .map(|p| PlayerSlotSnapshot {
                name: p.player_name.unwrap_or_default(),
                slot_type: row_to_player_slot_type(p.slot_type_id, p.strategy_name),
                was_human: p.was_human,
                account_id: p.account_id,
            })
            .collect();

        Ok(RoomSnapshot {
            code: row.room_code,
            phase: id_to_room_phase(row.phase_id),
            num_players: row.num_players.unwrap_or(0) as usize,
            creator: row.creator as usize,
            players,
            rules_name: row.rules_name.unwrap_or_default(),
            turn_timer_secs: row.turn_timer_secs.map(|v| v as u64),
            disconnect_bot_timeout_secs: row.disconnect_bot_timeout_secs.map(|v| v as u32),
            game_state_json: row.game_state_json,
            banned_ips,
            last_winners: last_winners.into_iter().map(|i| i as usize).collect(),
            party_id: row.party_id,
        })
    }

    /// Delete a room snapshot (when room is cleaned up).
    pub async fn delete_room_snapshot(&self, room_code: &str) -> Result<(), PersistenceError> {
        sqlx::query("DELETE FROM room_snapshots WHERE room_code = $1")
            .bind(room_code)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ── Leaderboard: WRITE methods ──────────────────────────────────────

    /// Insert a new game row with state = in_progress.
    pub async fn save_game(
        &self,
        game_id: Uuid,
        room_code: &str,
        rules_name: &str,
        seed: Option<i64>,
    ) -> Result<(), PersistenceError> {
        sqlx::query(
            "INSERT INTO games (id, room_code, rules_name, seed, game_state_id)
             VALUES ($1, $2, $3, $4, (SELECT id FROM game_states WHERE name = 'in_progress'))",
        )
        .bind(game_id)
        .bind(room_code)
        .bind(rules_name)
        .bind(seed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Insert players for a game.
    /// Each tuple: (player_index, player_name, user_id, strategy_name).
    pub async fn save_game_players(
        &self,
        game_id: Uuid,
        players: &[(usize, &str, Option<Uuid>, Option<&str>)],
    ) -> Result<(), PersistenceError> {
        for &(idx, name, user_id, strategy) in players {
            sqlx::query(
                "INSERT INTO game_players (game_id, player_index, player_name, user_id, strategy_name)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(game_id)
            .bind(idx as i32)
            .bind(name)
            .bind(user_id)
            .bind(strategy)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Insert a game row and its players atomically in a single transaction.
    pub async fn save_game_with_players(
        &self,
        game_id: Uuid,
        room_code: &str,
        rules_name: &str,
        seed: Option<i64>,
        players: &[(usize, &str, Option<Uuid>, Option<&str>)],
    ) -> Result<(), PersistenceError> {
        let mut tx = self.pool.begin().await?;

        sqlx::query(
            "INSERT INTO games (id, room_code, rules_name, seed, game_state_id)
             VALUES ($1, $2, $3, $4, (SELECT id FROM game_states WHERE name = 'in_progress'))",
        )
        .bind(game_id)
        .bind(room_code)
        .bind(rules_name)
        .bind(seed)
        .execute(&mut *tx)
        .await?;

        for &(idx, name, user_id, strategy) in players {
            sqlx::query(
                "INSERT INTO game_players (game_id, player_index, player_name, user_id, strategy_name)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(game_id)
            .bind(idx as i32)
            .bind(name)
            .bind(user_id)
            .bind(strategy)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// A shared account's Skyjo role (`skyjo_roles`); `User` when unassigned.
    pub async fn account_role(
        &self,
        account_id: Uuid,
    ) -> Result<crate::auth::PermissionLevel, PersistenceError> {
        let id: Option<i32> =
            sqlx::query_scalar("SELECT permission_level_id FROM skyjo_roles WHERE account_id = $1")
                .bind(account_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(id
            .map(crate::auth::PermissionLevel::from_id)
            .unwrap_or(crate::auth::PermissionLevel::User))
    }

    /// Bind a game's players to shared accounts (accounts mode only).
    pub async fn set_game_player_accounts(
        &self,
        game_id: Uuid,
        accounts: &[(usize, Uuid)],
    ) -> Result<(), PersistenceError> {
        for &(idx, account_id) in accounts {
            sqlx::query(
                "UPDATE game_players SET account_id = $3 WHERE game_id = $1 AND player_index = $2",
            )
            .bind(game_id)
            .bind(idx as i32)
            .bind(account_id)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Insert a round and its associated initial deck, dealt cards, and setup flips.
    /// Returns the auto-generated round_id.
    ///
    /// `dealt_cards`: (player_index, slot_index, card_value)
    /// `setup_flips`: (player_index, flip_index, slot_index)
    #[allow(clippy::too_many_arguments)]
    pub async fn save_game_round(
        &self,
        game_id: Uuid,
        round_number: i32,
        starting_player: i32,
        going_out_player: Option<i32>,
        truncated: bool,
        initial_deck: &[i8],
        dealt_cards: &[(i32, i32, i8)],
        setup_flips: &[(i32, i32, i32)],
    ) -> Result<i32, PersistenceError> {
        let round_id: i32 = sqlx::query_scalar(
            "INSERT INTO game_rounds (game_id, round_number, starting_player, going_out_player, truncated)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(game_id)
        .bind(round_number)
        .bind(starting_player)
        .bind(going_out_player)
        .bind(truncated)
        .fetch_one(&self.pool)
        .await?;

        // Initial deck order
        for (pos, &card) in initial_deck.iter().enumerate() {
            sqlx::query(
                "INSERT INTO round_initial_deck (round_id, position, card_value)
                 VALUES ($1, $2, $3)",
            )
            .bind(round_id)
            .bind(pos as i32)
            .bind(card as i16)
            .execute(&self.pool)
            .await?;
        }

        // Dealt cards
        for &(player_idx, slot_idx, card_val) in dealt_cards {
            sqlx::query(
                "INSERT INTO round_dealt_cards (round_id, player_index, slot_index, card_value)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(round_id)
            .bind(player_idx)
            .bind(slot_idx)
            .bind(card_val as i16)
            .execute(&self.pool)
            .await?;
        }

        // Setup flips
        for &(player_idx, flip_idx, slot_idx) in setup_flips {
            sqlx::query(
                "INSERT INTO round_setup_flips (round_id, player_index, flip_index, slot_index)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(round_id)
            .bind(player_idx)
            .bind(flip_idx)
            .bind(slot_idx)
            .execute(&self.pool)
            .await?;
        }

        Ok(round_id)
    }

    /// Insert round scores. Each tuple: (player_index, raw_score, adjusted_score).
    pub async fn save_round_scores(
        &self,
        round_id: i32,
        scores: &[(i32, i32, i32)],
    ) -> Result<(), PersistenceError> {
        for &(player_idx, raw, adjusted) in scores {
            sqlx::query(
                "INSERT INTO round_scores (round_id, player_index, raw_score, adjusted_score)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(round_id)
            .bind(player_idx)
            .bind(raw)
            .bind(adjusted)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Insert round turns.
    pub async fn save_round_turns(
        &self,
        round_id: i32,
        turns: &[RoundTurnRow],
    ) -> Result<(), PersistenceError> {
        for t in turns {
            sqlx::query(
                "INSERT INTO round_turns (round_id, turn_index, player_index, action_kind_id,
                    drawn_card, target_position, replaced_card, flipped_card, pile_index)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )
            .bind(round_id)
            .bind(t.turn_index)
            .bind(t.player_index)
            .bind(t.action_kind_id)
            .bind(t.drawn_card)
            .bind(t.target_position)
            .bind(t.replaced_card)
            .bind(t.flipped_card)
            .bind(t.pile_index)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Insert column clears for a round.
    pub async fn save_column_clears(
        &self,
        round_id: i32,
        clears: &[ColumnClearRow],
    ) -> Result<(), PersistenceError> {
        for c in clears {
            sqlx::query(
                "INSERT INTO column_clears (round_id, clear_kind_id, turn_index,
                    column_index, card_value, player_index, cards_cleared)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(round_id)
            .bind(c.clear_kind_id)
            .bind(c.turn_index)
            .bind(c.column_index)
            .bind(c.card_value)
            .bind(c.player_index)
            .bind(c.cards_cleared)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Update game state (e.g. "completed", "abandoned").
    pub async fn update_game_state(
        &self,
        game_id: Uuid,
        state_name: &str,
    ) -> Result<(), PersistenceError> {
        sqlx::query(
            "UPDATE games SET game_state_id = (SELECT id FROM game_states WHERE name = $1)
             WHERE id = $2",
        )
        .bind(state_name)
        .bind(game_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Save the game history (rounds, turns, scores) for an existing game.
    /// Called at game completion — the `games` and `game_players` rows already exist.
    pub async fn save_game_history(
        &self,
        game_id: Uuid,
        rules_name: &str,
        history: &GameHistory,
    ) -> Result<(), PersistenceError> {
        let num_rows = num_rows_for_rules(rules_name);
        let mut tx = self.pool.begin().await?;

        for round in &history.rounds {
            let _round_id = self
                .save_round_in_tx(&mut tx, game_id, round, num_rows)
                .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Save a complete game from a `GameHistory` in a single transaction.
    /// Used when the game was not tracked incrementally (e.g., imported replays).
    pub async fn save_complete_game(
        &self,
        game_id: Uuid,
        room_code: &str,
        rules_name: &str,
        seed: Option<i64>,
        history: &GameHistory,
        players: &[(usize, &str, Option<Uuid>, Option<&str>)],
    ) -> Result<(), PersistenceError> {
        let num_rows = num_rows_for_rules(rules_name);
        let mut tx = self.pool.begin().await?;

        // 1. Create game row (completed)
        sqlx::query(
            "INSERT INTO games (id, room_code, rules_name, seed, game_state_id)
             VALUES ($1, $2, $3, $4, (SELECT id FROM game_states WHERE name = 'completed'))",
        )
        .bind(game_id)
        .bind(room_code)
        .bind(rules_name)
        .bind(seed)
        .execute(&mut *tx)
        .await?;

        // 2. Save players
        for &(idx, name, user_id, strategy) in players {
            sqlx::query(
                "INSERT INTO game_players (game_id, player_index, player_name, user_id, strategy_name)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(game_id)
            .bind(idx as i32)
            .bind(name)
            .bind(user_id)
            .bind(strategy)
            .execute(&mut *tx)
            .await?;
        }

        // 3. Save each round
        for round in &history.rounds {
            let round_id = self
                .save_round_in_tx(&mut tx, game_id, round, num_rows)
                .await?;
            let _ = round_id;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Save a single round within an existing transaction.
    async fn save_round_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        game_id: Uuid,
        round: &RoundHistory,
        num_rows: usize,
    ) -> Result<i32, PersistenceError> {
        let round_id: i32 = sqlx::query_scalar(
            "INSERT INTO game_rounds (game_id, round_number, starting_player, going_out_player, truncated)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(game_id)
        .bind(round.round_number as i32)
        .bind(round.starting_player as i32)
        .bind(round.going_out_player.map(|p| p as i32))
        .bind(round.truncated)
        .fetch_one(&mut **tx)
        .await?;

        // Initial deck order
        for (pos, &card) in round.initial_deck_order.iter().enumerate() {
            sqlx::query(
                "INSERT INTO round_initial_deck (round_id, position, card_value)
                 VALUES ($1, $2, $3)",
            )
            .bind(round_id)
            .bind(pos as i32)
            .bind(card as i16)
            .execute(&mut **tx)
            .await?;
        }

        // Dealt cards: dealt_hands is Vec<Vec<CardValue>> — one vec per player
        for (player_idx, hand) in round.dealt_hands.iter().enumerate() {
            for (slot_idx, &card) in hand.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO round_dealt_cards (round_id, player_index, slot_index, card_value)
                     VALUES ($1, $2, $3, $4)",
                )
                .bind(round_id)
                .bind(player_idx as i32)
                .bind(slot_idx as i32)
                .bind(card as i16)
                .execute(&mut **tx)
                .await?;
            }
        }

        // Setup flips: setup_flips is Vec<Vec<usize>> — one vec of slot indices per player
        for (player_idx, flips) in round.setup_flips.iter().enumerate() {
            for (flip_idx, &slot_idx) in flips.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO round_setup_flips (round_id, player_index, flip_index, slot_index)
                     VALUES ($1, $2, $3, $4)",
                )
                .bind(round_id)
                .bind(player_idx as i32)
                .bind(flip_idx as i32)
                .bind(slot_idx as i32)
                .execute(&mut **tx)
                .await?;
            }
        }

        // Turns: build board state to compute flipped_card values
        let mut boards = build_initial_boards(&round.dealt_hands);
        let mut all_clears: Vec<ColumnClearRow> = Vec::new();

        for (turn_idx, turn) in round.turns.iter().enumerate() {
            let dt = decompose_turn_action(&turn.action, turn.player_index, &mut boards);

            sqlx::query(
                "INSERT INTO round_turns (round_id, turn_index, player_index, action_kind_id,
                    drawn_card, target_position, replaced_card, flipped_card, pile_index)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )
            .bind(round_id)
            .bind(turn_idx as i32)
            .bind(turn.player_index as i32)
            .bind(dt.action_kind_id)
            .bind(dt.drawn_card)
            .bind(dt.target_position)
            .bind(dt.replaced_card)
            .bind(dt.flipped_card)
            .bind(dt.pile_index)
            .execute(&mut **tx)
            .await?;

            // Column clears during turns (clear_kind_id = 1 = 'turn')
            for clear in &turn.column_clears {
                all_clears.push(ColumnClearRow {
                    clear_kind_id: 1,
                    turn_index: Some(turn_idx as i32),
                    column_index: clear.column as i32,
                    card_value: clear.card_value as i16,
                    player_index: clear.player_index as i32,
                    cards_cleared: num_rows as i32,
                });
                mark_column_cleared(&mut boards, clear.player_index, clear.column, num_rows);
            }
        }

        // End-of-round clears (clear_kind_id = 2 = 'round_end')
        for clear in &round.end_of_round_clears {
            all_clears.push(ColumnClearRow {
                clear_kind_id: 2,
                turn_index: None,
                column_index: clear.column as i32,
                card_value: clear.card_value as i16,
                player_index: clear.player_index as i32,
                cards_cleared: num_rows as i32,
            });
        }

        // Write all column clears
        for c in &all_clears {
            sqlx::query(
                "INSERT INTO column_clears (round_id, clear_kind_id, turn_index,
                    column_index, card_value, player_index, cards_cleared)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(round_id)
            .bind(c.clear_kind_id)
            .bind(c.turn_index)
            .bind(c.column_index)
            .bind(c.card_value)
            .bind(c.player_index)
            .bind(c.cards_cleared)
            .execute(&mut **tx)
            .await?;
        }

        // Round scores: use raw_round_scores if available, fall back to inference.
        for (player_idx, &adjusted) in round.round_scores.iter().enumerate() {
            let raw = round
                .raw_round_scores
                .get(player_idx)
                .copied()
                .unwrap_or(adjusted);
            sqlx::query(
                "INSERT INTO round_scores (round_id, player_index, raw_score, adjusted_score)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(round_id)
            .bind(player_idx as i32)
            .bind(raw)
            .bind(adjusted)
            .execute(&mut **tx)
            .await?;
        }

        Ok(round_id)
    }

    // ── Leaderboard: READ methods ───────────────────────────────────────

    /// List completed games with pagination, filtering, and sorting.
    ///
    /// `viewer` sees the games they played in as they were. In all others
    /// nobody has a name, and neither the filters nor the order tell whose
    /// game it is.
    pub async fn list_games(
        &self,
        params: &GameListParams,
        viewer: Viewer,
    ) -> Result<GameListResponse, PersistenceError> {
        let own_seats = self.own_seats(viewer, None).await?;
        let own: Vec<Uuid> = own_seats.keys().copied().collect();
        let page = params.page.unwrap_or(1).max(1);
        let per_page = params.per_page.unwrap_or(20).clamp(1, 100);
        let offset = (page - 1) * per_page;

        let sort_col = match params.sort_by.as_deref() {
            Some("num_players") => "num_players",
            Some("num_rounds") => "num_rounds",
            Some("best_winner") => "best_winner_score",
            Some("worst_winner") => "worst_winner_score",
            Some("best_loser") => "best_loser_score",
            Some("worst_loser") => "worst_loser_score",
            _ => "created_at",
        };
        let sort_dir = match params.sort_order.as_deref() {
            Some("asc") => "ASC",
            _ => "DESC",
        };
        let order = if sort_col == "created_at" {
            format!(
                "(created_at AT TIME ZONE 'UTC')::date {sort_dir}, game_id = ANY($1) DESC,
                 CASE WHEN game_id = ANY($1) THEN created_at END {sort_dir}"
            )
        } else {
            format!("{sort_col} {sort_dir} NULLS LAST")
        };

        // Build WHERE clause with positional params after $1, the viewer's games
        let mut conditions = vec!["gs.game_state = 'completed'".to_string()];
        let mut param_idx = 1u32;

        if let Some(name) = &params.player_name {
            param_idx += 1;
            // Bots were once named after their strategy, so that name still finds them.
            // Any other name could be a person's, so it finds only the viewer's games.
            let bots = crate::bot_names::is_bot_name(name);
            conditions.push(format!(
                "EXISTS (
                    SELECT 1 FROM game_players gp2
                    WHERE gp2.game_id = gs.game_id
                      AND (gp2.player_name = ${param_idx} OR 'Bot (' || gp2.strategy_name || ')' = ${param_idx})
                      AND (gs.game_id = ANY($1) OR ({bots} AND gp2.strategy_name IS NOT NULL AND NOT EXISTS (
                        SELECT 1 FROM game_rooms r, jsonb_array_elements(r.seats) s
                        WHERE r.local_ref = gs.game_id AND (s->>'seat')::int = gp2.player_index
                          AND (s->'slot_type'->>'kind' = 'Human' OR (s->>'was_human')::boolean)
                      )))
                )"
            ));
        }
        if params.rules.is_some() {
            param_idx += 1;
            conditions.push(format!("gs.rules_name = ${param_idx}"));
        }
        if params.min_players.is_some() {
            param_idx += 1;
            conditions.push(format!("gs.num_players >= ${param_idx}"));
        }
        if params.max_players.is_some() {
            param_idx += 1;
            conditions.push(format!("gs.num_players <= ${param_idx}"));
        }
        if params.mine {
            conditions.push("gs.game_id = ANY($1)".to_string());
        }

        let where_clause = conditions.join(" AND ");

        // Count query (uses same param positions)
        let total: i64 = self
            .count_games_internal(&where_clause, params, &own)
            .await?;

        // Fetch game list with LIMIT/OFFSET using param positions after the filter params
        let limit_param = param_idx + 1;
        let offset_param = param_idx + 2;

        let games_rows: Vec<GameSummaryRow> = self
            .list_games_internal(
                &where_clause,
                &order,
                per_page,
                offset,
                limit_param,
                offset_param,
                params,
                &own,
            )
            .await?;

        // Batch-fetch players, public ids and room codes for all games
        let game_ids: Vec<Uuid> = games_rows.iter().map(|r| r.game_id).collect();

        let mut players_by_game = self.load_players(&game_ids).await?;
        let mut seats_by_game = self.seats_of(&game_ids).await?;

        let game_rows: Vec<(Uuid, Uuid, Option<String>)> = if game_ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as("SELECT id, public_id, room_code FROM games WHERE id = ANY($1)")
                .bind(&game_ids)
                .fetch_all(&self.pool)
                .await?
        };

        // Index public ids and room codes by game_id
        let mut public_by_game: std::collections::HashMap<Uuid, (Uuid, Option<String>)> = game_rows
            .into_iter()
            .map(|(id, public_id, room_code)| (id, (public_id, room_code)))
            .collect();

        let mut games = Vec::with_capacity(games_rows.len());
        for row in &games_rows {
            let Some((public_id, room_code)) = public_by_game.remove(&row.game_id) else {
                continue;
            };
            let mut players = players_by_game.remove(&row.game_id).unwrap_or_default();
            let own_seat = own_seats.get(&row.game_id);
            if own_seat.is_none() {
                let seats = seats_by_game.remove(&row.game_id).unwrap_or_default();
                crate::shared::hide_names(&mut players, &seats);
            }
            games.push(GameSummary {
                id: public_id,
                room_code: room_code.filter(|_| own_seat.is_some()),
                rules: row.rules_name.clone(),
                num_players: row.num_players,
                num_rounds: row.num_rounds,
                created_at: shown_time(row.created_at, own_seat.is_some()),
                yours: own_seat.is_some(),
                your_score: own_seat
                    .and_then(|&seat| players.get(seat))
                    .map(|p| p.final_score),
                players,
            });
        }

        Ok(GameListResponse {
            games,
            total,
            page,
            per_page,
        })
    }

    /// Internal: count games matching filters.
    async fn count_games_internal(
        &self,
        where_clause: &str,
        params: &GameListParams,
        own: &[Uuid],
    ) -> Result<i64, PersistenceError> {
        let sql =
            format!("SELECT COUNT(DISTINCT gs.game_id) FROM game_summary gs WHERE {where_clause}");
        // where_clause contains only fixed SQL fragments and `$n` placeholders.
        let mut query = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql));
        query = bind_game_list_filters(query.bind(own), params);
        let count = query.fetch_one(&self.pool).await?;
        Ok(count)
    }

    /// Internal: fetch game list rows matching filters.
    #[allow(clippy::too_many_arguments)]
    async fn list_games_internal(
        &self,
        where_clause: &str,
        order: &str,
        per_page: i32,
        offset: i32,
        limit_param: u32,
        offset_param: u32,
        params: &GameListParams,
        own: &[Uuid],
    ) -> Result<Vec<GameSummaryRow>, PersistenceError> {
        let sql = format!(
            "WITH game_data AS (
                SELECT
                    gs.game_id,
                    gs.rules_name,
                    gs.num_players::INT AS num_players,
                    gs.num_rounds::INT AS num_rounds,
                    gs.created_at,
                    MIN(gw.final_score) AS best_winner_score,
                    MAX(gw.final_score) AS worst_winner_score,
                    MIN(CASE WHEN gw2.player_index IS NULL THEN gfs.final_score END) AS best_loser_score,
                    MAX(CASE WHEN gw2.player_index IS NULL THEN gfs.final_score END) AS worst_loser_score
                FROM game_summary gs
                LEFT JOIN game_winners gw ON gw.game_id = gs.game_id
                LEFT JOIN game_final_scores gfs ON gfs.game_id = gs.game_id
                LEFT JOIN game_winners gw2 ON gw2.game_id = gfs.game_id AND gw2.player_index = gfs.player_index
                WHERE {where_clause}
                GROUP BY gs.game_id, gs.rules_name, gs.num_players, gs.num_rounds, gs.created_at
            )
            SELECT game_id, rules_name, num_players::INT AS num_players, num_rounds::INT AS num_rounds, created_at
            FROM game_data
            ORDER BY {order}, game_id
            LIMIT ${limit_param} OFFSET ${offset_param}",
        );
        // Interpolated values are fixed fragments, allowed sort keys, and `$n` placeholders.
        let mut query = sqlx::query_as::<_, GameSummaryRow>(sqlx::AssertSqlSafe(sql));
        query = bind_game_list_filters_query_as(query.bind(own), params);
        query = query.bind(per_page).bind(offset);
        let rows = query.fetch_all(&self.pool).await?;
        Ok(rows)
    }

    /// The internal id (`local_ref` for room games) behind a public game id.
    pub async fn resolve_public_game_id(&self, public_id: Uuid) -> Result<Uuid, PersistenceError> {
        sqlx::query_scalar("SELECT id FROM games WHERE public_id = $1")
            .bind(public_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| PersistenceError::NotFound(format!("game {public_id}")))
    }

    /// The viewer's seat in each game they played, or in one of them.
    async fn own_seats(
        &self,
        viewer: Viewer,
        game_id: Option<Uuid>,
    ) -> Result<std::collections::HashMap<Uuid, usize>, PersistenceError> {
        if viewer.account.is_none() && viewer.user.is_none() {
            return Ok(Default::default());
        }
        let rows: Vec<(Uuid, i32)> = sqlx::query_as(
            "SELECT gp.game_id, gp.player_index::INT FROM game_players gp
             LEFT JOIN legacy_account_map lam ON lam.legacy_user_id = gp.user_id
             WHERE gp.strategy_name IS NULL AND (gp.user_id = $1 OR lam.account_id = $2)
               AND ($3::uuid IS NULL OR gp.game_id = $3)",
        )
        .bind(viewer.user)
        .bind(viewer.account)
        .bind(game_id)
        .fetch_all(&self.pool)
        .await?;
        let mut own: std::collections::HashMap<Uuid, usize> = rows
            .into_iter()
            .map(|(game, seat)| (game, seat as usize))
            .collect();
        if let Some(account) = viewer.account {
            let rows: Vec<(Uuid, String)> = sqlx::query_as(
                "SELECT local_ref, seats::text FROM game_rooms
                 WHERE seats @> jsonb_build_array(jsonb_build_object('account_id', $1::text))
                   AND ($2::uuid IS NULL OR local_ref = $2)",
            )
            .bind(account.to_string())
            .bind(game_id)
            .fetch_all(&self.pool)
            .await?;
            for (game, seats) in rows {
                let seats: Vec<crate::resume::SeatRecord> = serde_json::from_str(&seats)?;
                let seat = seats
                    .iter()
                    .find(|s| crate::accounts::is_human(s) && s.account_id == Some(account));
                own.extend(seat.map(|s| (game, s.seat)));
            }
        }
        Ok(own)
    }

    /// Everyone in these games, by seat, with their real names.
    async fn load_players(
        &self,
        game_ids: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, Vec<GamePlayerSummary>>, PersistenceError> {
        let rows: Vec<BatchedPlayerRow> = sqlx::query_as(
            "SELECT
                gfs.game_id,
                gfs.player_name AS name,
                gfs.final_score,
                (gw.player_index IS NOT NULL) AS is_winner,
                (gp.strategy_name IS NOT NULL) AS is_bot,
                gp.strategy_name AS bot_strategy
             FROM game_final_scores gfs
             JOIN game_players gp ON gp.game_id = gfs.game_id AND gp.player_index = gfs.player_index
             LEFT JOIN game_winners gw ON gw.game_id = gfs.game_id AND gw.player_index = gfs.player_index
             WHERE gfs.game_id = ANY($1)
             ORDER BY gfs.game_id, gfs.player_index",
        )
        .bind(game_ids)
        .fetch_all(&self.pool)
        .await?;
        let mut players: std::collections::HashMap<Uuid, Vec<GamePlayerSummary>> =
            Default::default();
        for p in rows {
            players
                .entry(p.game_id)
                .or_default()
                .push(GamePlayerSummary {
                    name: p.name,
                    final_score: p.final_score,
                    is_winner: p.is_winner,
                    is_bot: p.is_bot,
                    bot_strategy: p.bot_strategy,
                });
        }
        Ok(players)
    }

    /// Whether a caller may open a game's full history: the game is finished
    /// and the caller played in it, or only bots did and no seat has a name
    /// that could be a person's.
    pub async fn can_open_replay(
        &self,
        game_id: Uuid,
        viewer: Viewer,
    ) -> Result<bool, PersistenceError> {
        let (finished, bots_only): (bool, bool) = sqlx::query_as(
            "SELECT
                EXISTS (
                    SELECT 1 FROM games g
                    JOIN game_states gs ON gs.id = g.game_state_id
                    WHERE g.id = $1 AND gs.name = 'completed'
                ),
                COALESCE((
                    SELECT bool_and(gp.strategy_name IS NOT NULL AND gp.user_id IS NULL)
                    FROM game_players gp WHERE gp.game_id = $1
                ), FALSE)",
        )
        .bind(game_id)
        .fetch_one(&self.pool)
        .await?;
        if !finished {
            return Ok(false);
        }
        if !self.own_seats(viewer, Some(game_id)).await?.is_empty() {
            return Ok(true);
        }
        let seats = self.game_seats(game_id).await?;
        if !bots_only || seats.iter().any(crate::accounts::is_human) {
            return Ok(false);
        }
        let players = self.load_players(&[game_id]).await?.remove(&game_id);
        let players = players.unwrap_or_default();
        let mut public = players.clone();
        crate::shared::hide_names(&mut public, &seats);
        Ok(players.iter().zip(&public).all(|(a, b)| a.name == b.name))
    }

    /// Get detailed information about a single game, by its internal id. Only
    /// people who played in it get names, the room code and the exact time.
    pub async fn get_game_detail(
        &self,
        game_id: Uuid,
        viewer: Viewer,
    ) -> Result<GameDetail, PersistenceError> {
        // Game summary
        let summary: Option<GameDetailRow> = sqlx::query_as(
            "SELECT
                g.public_id,
                g.room_code,
                g.rules_name,
                gs.num_players::INT AS num_players,
                gs.num_rounds::INT AS num_rounds,
                g.created_at
             FROM games g
             JOIN game_summary gs ON gs.game_id = g.id
             WHERE g.id = $1",
        )
        .bind(game_id)
        .fetch_optional(&self.pool)
        .await?;

        let summary =
            summary.ok_or_else(|| PersistenceError::NotFound(format!("game {game_id}")))?;

        let mut players = self
            .load_players(&[game_id])
            .await?
            .remove(&game_id)
            .unwrap_or_default();
        let yours = self
            .own_seats(viewer, Some(game_id))
            .await?
            .contains_key(&game_id);
        if !yours {
            crate::shared::hide_names(&mut players, &self.game_seats(game_id).await?);
        }

        // Rounds with scores
        let score_rows: Vec<RoundScoreRow> = sqlx::query_as(
            "SELECT
                rsd.round_number,
                rsd.player_index,
                rsd.raw_score,
                rsd.adjusted_score,
                rsd.cumulative_score,
                rsd.went_out,
                rsd.was_penalized
             FROM round_score_details rsd
             WHERE rsd.game_id = $1
             ORDER BY rsd.round_number, rsd.player_index",
        )
        .bind(game_id)
        .fetch_all(&self.pool)
        .await?;

        // Group scores by round
        let mut rounds_map: std::collections::BTreeMap<i32, Vec<RoundScoreDetail>> =
            std::collections::BTreeMap::new();
        for row in &score_rows {
            rounds_map
                .entry(row.round_number)
                .or_default()
                .push(RoundScoreDetail {
                    player_index: row.player_index,
                    raw_score: row.raw_score,
                    adjusted_score: row.adjusted_score,
                    cumulative_score: row.cumulative_score,
                    went_out: row.went_out,
                    was_penalized: row.was_penalized,
                });
        }

        let rounds = rounds_map
            .into_iter()
            .map(|(round_number, scores)| RoundDetail {
                round_number: round_number + 1, // Convert 0-indexed DB value to 1-indexed for API
                scores,
            })
            .collect();

        Ok(GameDetail {
            id: summary.public_id,
            room_code: summary.room_code.filter(|_| yours),
            rules: summary.rules_name,
            num_players: summary.num_players,
            num_rounds: summary.num_rounds,
            created_at: shown_time(summary.created_at, yours),
            yours,
            players,
            rounds,
        })
    }

    /// Reconstruct a `GameHistory` from relational tables.
    /// This is the inverse of `save_complete_game`.
    pub async fn reconstruct_game_history(
        &self,
        game_id: Uuid,
    ) -> Result<GameHistory, PersistenceError> {
        // Game metadata
        let game_row: Option<(String, i64)> =
            sqlx::query_as("SELECT rules_name, COALESCE(seed, 0) FROM games WHERE id = $1")
                .bind(game_id)
                .fetch_optional(&self.pool)
                .await?;

        let (rules_name, seed) =
            game_row.ok_or_else(|| PersistenceError::NotFound(format!("game {game_id}")))?;

        // Players
        let player_rows: Vec<(i32, String, Option<String>)> = sqlx::query_as(
            "SELECT player_index, player_name, strategy_name
             FROM game_players WHERE game_id = $1 ORDER BY player_index",
        )
        .bind(game_id)
        .fetch_all(&self.pool)
        .await?;

        let num_players = player_rows.len();
        let strategy_names: Vec<String> = player_rows
            .iter()
            .map(|(_, name, strategy)| strategy.as_deref().unwrap_or(name.as_str()).to_string())
            .collect();

        // Rounds
        let round_rows: Vec<(i32, i32, i32, Option<i32>, bool)> = sqlx::query_as(
            "SELECT id, round_number, starting_player, going_out_player, truncated
             FROM game_rounds WHERE game_id = $1 ORDER BY round_number",
        )
        .bind(game_id)
        .fetch_all(&self.pool)
        .await?;

        let mut rounds = Vec::with_capacity(round_rows.len());
        let mut cumulative_scores = vec![0i32; num_players];

        for (round_id, round_number, starting_player, going_out_player, truncated) in &round_rows {
            // Initial deck order
            let deck_rows: Vec<(i32, i16)> = sqlx::query_as(
                "SELECT position, card_value FROM round_initial_deck
                 WHERE round_id = $1 ORDER BY position",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;
            let initial_deck_order: Vec<i8> = deck_rows.iter().map(|(_, v)| *v as i8).collect();

            // Dealt cards
            let dealt_rows: Vec<(i32, i32, i16)> = sqlx::query_as(
                "SELECT player_index, slot_index, card_value FROM round_dealt_cards
                 WHERE round_id = $1 ORDER BY player_index, slot_index",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;
            let mut dealt_hands: Vec<Vec<i8>> = vec![Vec::new(); num_players];
            for (pi, _si, cv) in &dealt_rows {
                dealt_hands[*pi as usize].push(*cv as i8);
            }

            // Setup flips
            let flip_rows: Vec<(i32, i32, i32)> = sqlx::query_as(
                "SELECT player_index, flip_index, slot_index FROM round_setup_flips
                 WHERE round_id = $1 ORDER BY player_index, flip_index",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;
            let mut setup_flips: Vec<Vec<usize>> = vec![Vec::new(); num_players];
            for (pi, _fi, si) in &flip_rows {
                setup_flips[*pi as usize].push(*si as usize);
            }

            // Turns
            let turn_rows: Vec<TurnDbRow> = sqlx::query_as(
                "SELECT turn_index, player_index, action_kind_id, drawn_card,
                        target_position, replaced_card, flipped_card, pile_index
                 FROM round_turns WHERE round_id = $1 ORDER BY turn_index",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;

            // Column clears (turn-based)
            let clear_rows: Vec<ColumnClearDbRow> = sqlx::query_as(
                "SELECT clear_kind_id, turn_index, column_index, card_value, player_index
                 FROM column_clears WHERE round_id = $1 ORDER BY id",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;

            // Reconstruct turns with their column clears
            let mut boards = build_initial_boards(&dealt_hands);
            let mut turns = Vec::with_capacity(turn_rows.len());

            // went_out is true on the going-out player's last turn in the round
            // (the turn where all their cards became revealed). After going out,
            // the player gets no more turns, so their last turn is the going-out turn.
            let going_out_turn_idx: Option<i32> = going_out_player.and_then(|gop| {
                turn_rows
                    .iter()
                    .rev()
                    .find(|t| t.player_index == gop)
                    .map(|t| t.turn_index)
            });

            for turn_row in &turn_rows {
                let action = reconstruct_turn_action(turn_row, &boards);

                // Collect clears for this turn (clear_kind_id = 1)
                let turn_clears: Vec<ColumnClearEvent> = clear_rows
                    .iter()
                    .filter(|c| c.clear_kind_id == 1 && c.turn_index == Some(turn_row.turn_index))
                    .map(|c| ColumnClearEvent {
                        player_index: c.player_index as usize,
                        column: c.column_index as usize,
                        card_value: c.card_value as i8,
                        displaced_card: match &action {
                            TurnAction::DrewFromDeck { displaced_card, .. } => *displaced_card,
                            TurnAction::DrewFromDiscard { displaced_card, .. } => {
                                Some(*displaced_card)
                            }
                        },
                    })
                    .collect();

                // Update boards based on action
                apply_action_to_boards(&action, turn_row.player_index as usize, &mut boards);
                let num_rows = num_rows_for_rules(&rules_name);
                for clear in &turn_clears {
                    mark_column_cleared(&mut boards, clear.player_index, clear.column, num_rows);
                }

                // The going_out player's last turn in the round has went_out = true.
                let is_going_out_turn = going_out_turn_idx == Some(turn_row.turn_index);

                turns.push(TurnRecord {
                    player_index: turn_row.player_index as usize,
                    action,
                    column_clears: turn_clears,
                    went_out: is_going_out_turn,
                });
            }

            // End-of-round clears (clear_kind_id = 2)
            let end_of_round_clears: Vec<ColumnClearEvent> = clear_rows
                .iter()
                .filter(|c| c.clear_kind_id == 2)
                .map(|c| ColumnClearEvent {
                    player_index: c.player_index as usize,
                    column: c.column_index as usize,
                    card_value: c.card_value as i8,
                    displaced_card: None,
                })
                .collect();

            // Scores
            let score_rows: Vec<(i32, i32, i32)> = sqlx::query_as(
                "SELECT player_index, raw_score, adjusted_score FROM round_scores
                 WHERE round_id = $1 ORDER BY player_index",
            )
            .bind(round_id)
            .fetch_all(&self.pool)
            .await?;
            let raw_round_scores: Vec<i32> = score_rows.iter().map(|(_, r, _)| *r).collect();
            let round_scores: Vec<i32> = score_rows.iter().map(|(_, _, s)| *s).collect();

            for (i, &s) in round_scores.iter().enumerate() {
                if i < cumulative_scores.len() {
                    cumulative_scores[i] += s;
                }
            }

            rounds.push(RoundHistory {
                round_number: *round_number as usize,
                initial_deck_order,
                dealt_hands,
                setup_flips,
                starting_player: *starting_player as usize,
                turns,
                going_out_player: going_out_player.map(|p| p as usize),
                end_of_round_clears,
                round_scores,
                raw_round_scores,
                cumulative_scores: cumulative_scores.clone(),
                truncated: *truncated,
            });
        }

        // Final scores and winners
        let final_score_rows: Vec<(i32, i64)> = sqlx::query_as(
            "SELECT player_index, final_score FROM game_final_scores
             WHERE game_id = $1 ORDER BY player_index",
        )
        .bind(game_id)
        .fetch_all(&self.pool)
        .await?;
        let final_scores: Vec<i32> = final_score_rows.iter().map(|(_, s)| *s as i32).collect();

        let winner_rows: Vec<(i32,)> = sqlx::query_as(
            "SELECT player_index FROM game_winners WHERE game_id = $1 ORDER BY player_index",
        )
        .bind(game_id)
        .fetch_all(&self.pool)
        .await?;
        let winners: Vec<usize> = winner_rows.iter().map(|(i,)| *i as usize).collect();

        Ok(GameHistory {
            seed: seed as u64,
            num_players,
            strategy_names,
            rules_name,
            rounds,
            final_scores,
            winners,
            rng_mode: Default::default(),
        })
    }

    /// Find games stuck in 'in_progress' state (for cleanup on server restart).
    /// Excludes games associated with the given room codes (which were restored).
    pub async fn find_orphaned_in_progress_games(
        &self,
        restored_room_codes: &[String],
    ) -> Result<Vec<Uuid>, PersistenceError> {
        if restored_room_codes.is_empty() {
            let rows: Vec<(Uuid,)> = sqlx::query_as(
                "SELECT g.id FROM games g
                 JOIN game_states gs ON gs.id = g.game_state_id
                 WHERE gs.name = 'in_progress'",
            )
            .fetch_all(&self.pool)
            .await?;
            return Ok(rows.into_iter().map(|(id,)| id).collect());
        }

        let rows: Vec<(Uuid,)> = sqlx::query_as(
            "SELECT g.id FROM games g
             JOIN game_states gs ON gs.id = g.game_state_id
             WHERE gs.name = 'in_progress'
               AND (g.room_code IS NULL OR g.room_code != ALL($1))",
        )
        .bind(restored_room_codes)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    // ── Durable action log (resume after restart) ──────────────────

    /// Register a newly started game. Must commit before the start is broadcast.
    pub async fn create_game_room(
        &self,
        local_ref: Uuid,
        room_code: &str,
        seats: &[crate::resume::SeatRecord],
        config: &crate::resume::GameRoomConfig,
    ) -> Result<(), PersistenceError> {
        self.check_not_draining()?;
        let _permit = self.gate.enter()?;
        sqlx::query(
            "INSERT INTO game_rooms (local_ref, room_code, seats, config, rules_rev, engine_build)
             VALUES ($1, $2, $3::jsonb, $4::jsonb, $5, $6)",
        )
        .bind(local_ref)
        .bind(room_code)
        .bind(serde_json::to_string(seats)?)
        .bind(serde_json::to_string(config)?)
        .bind(skyjo_core::RULES_REV as i32)
        .bind(crate::resume::ENGINE_BUILD)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Append actions to a game's log in one transaction. When `finished_bundle`
    /// is set, the same transaction stores the replay bundle and marks the game
    /// finished.
    pub async fn commit_game_actions(
        &self,
        local_ref: Uuid,
        actions: &[crate::resume::LoggedAction],
        finished_bundle: Option<&[u8]>,
    ) -> Result<(), PersistenceError> {
        let _permit = self.gate.enter()?;
        let mut tx = self.pool.begin().await?;
        for a in actions {
            sqlx::query(
                "INSERT INTO game_actions (local_ref, idx, actor_seat, action, state_hash)
                 VALUES ($1, $2, $3, $4::jsonb, $5)",
            )
            .bind(local_ref)
            .bind(a.idx as i32)
            .bind(a.actor_seat.map(|s| s as i32))
            .bind(serde_json::to_string(&a.action)?)
            .bind(&a.state_hash)
            .execute(&mut *tx)
            .await?;
        }
        if let Some(bundle) = finished_bundle {
            sqlx::query(
                "INSERT INTO game_replays (local_ref, replay_format, rules_rev, engine_build, bundle)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (local_ref) DO NOTHING",
            )
            .bind(local_ref)
            .bind(crate::resume::REPLAY_FORMAT as i32)
            .bind(skyjo_core::RULES_REV as i32)
            .bind(crate::resume::ENGINE_BUILD)
            .bind(bundle)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE game_rooms SET status = 'finished', updated_at = NOW() WHERE local_ref = $1",
            )
            .bind(local_ref)
            .execute(&mut *tx)
            .await?;
        } else if !actions.is_empty() {
            sqlx::query("UPDATE game_rooms SET updated_at = NOW() WHERE local_ref = $1")
                .bind(local_ref)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Like [`Self::create_game_room`], but opens the accounts ledger match in
    /// the same transaction (§8.3: the room record and the ledger open commit
    /// together or not at all).
    pub async fn create_game_room_with_ledger(
        &self,
        local_ref: Uuid,
        room_code: &str,
        seats: &[crate::resume::SeatRecord],
        config: &crate::resume::GameRoomConfig,
        open: game_accounts::OpenMatch,
    ) -> Result<(), PersistenceError> {
        let accounts = self
            .accounts()
            .ok_or_else(|| PersistenceError::Accounts("accounts are not enabled".into()))?;
        self.check_not_draining()?;
        let _permit = self.gate.enter()?;
        let mut tx = accounts.client().store().begin().await?;
        sqlx08::query(
            "INSERT INTO public.game_rooms (local_ref, room_code, seats, config, rules_rev, engine_build)
             VALUES ($1::uuid, $2, $3::jsonb, $4::jsonb, $5, $6)",
        )
        .bind(local_ref.to_string())
        .bind(room_code)
        .bind(serde_json::to_string(seats)?)
        .bind(serde_json::to_string(config)?)
        .bind(skyjo_core::RULES_REV as i32)
        .bind(crate::resume::ENGINE_BUILD)
        .execute(tx.connection())
        .await?;
        let _staged = accounts.client().open_match(&mut tx, open).await?;
        tx.commit().await?;
        Ok(())
    }

    /// The accounts-store final commit: the last actions, the replay bundle
    /// and finished status (when `bundle` is set), the ledger result (when a
    /// ledger match is open) and the history report (when eligible) commit in
    /// one transaction. A history staging failure is logged and rolled back to
    /// a savepoint; it never fails the commit.
    pub async fn commit_game_actions_with_result(
        &self,
        local_ref: Uuid,
        actions: &[crate::resume::LoggedAction],
        fin: FinalCommit<'_>,
    ) -> Result<(), PersistenceError> {
        let accounts = self
            .accounts()
            .ok_or_else(|| PersistenceError::Accounts("accounts are not enabled".into()))?;
        let _permit = self.gate.enter()?;
        let ledger = accounts.client().store().ledger(local_ref).await?;
        let forfeits = ledger
            .as_ref()
            .map(crate::accounts::forfeits)
            .unwrap_or_default();
        let mut tx = accounts.client().store().begin().await?;
        let id = local_ref.to_string();
        for a in actions {
            sqlx08::query(
                "INSERT INTO public.game_actions (local_ref, idx, actor_seat, action, state_hash)
                 VALUES ($1::uuid, $2, $3, $4::jsonb, $5)",
            )
            .bind(&id)
            .bind(a.idx as i32)
            .bind(a.actor_seat.map(|s| s as i32))
            .bind(serde_json::to_string(&a.action)?)
            .bind(a.state_hash.clone())
            .execute(tx.connection())
            .await?;
        }
        let now = game_accounts::client::unix_now();
        let mut started_at: Option<i64> = None;
        if let Some(bundle) = fin.bundle {
            sqlx08::query(
                "INSERT INTO public.game_replays (local_ref, replay_format, rules_rev, engine_build, bundle)
                 VALUES ($1::uuid, $2, $3, $4, $5)
                 ON CONFLICT (local_ref) DO NOTHING",
            )
            .bind(&id)
            .bind(crate::resume::REPLAY_FORMAT as i32)
            .bind(skyjo_core::RULES_REV as i32)
            .bind(crate::resume::ENGINE_BUILD)
            .bind(bundle.to_vec())
            .execute(tx.connection())
            .await?;
            started_at = sqlx08::query_scalar(
                "UPDATE public.game_rooms SET status = 'finished', updated_at = NOW()
                 WHERE local_ref = $1::uuid
                 RETURNING EXTRACT(EPOCH FROM created_at)::bigint",
            )
            .bind(&id)
            .fetch_optional(&mut *tx.connection())
            .await?;
            if fin.ledger {
                let duration = started_at.map(|s| (now - s).max(0) as u64).unwrap_or(0);
                let result =
                    crate::accounts::match_result(fin.final_scores, &forfeits, fin.moves, duration);
                let _staged = accounts
                    .client()
                    .report_result(&mut tx, local_ref, result)
                    .await?;
            }
        } else if !actions.is_empty() {
            started_at = sqlx08::query_scalar(
                "UPDATE public.game_rooms SET updated_at = NOW() WHERE local_ref = $1::uuid
                 RETURNING EXTRACT(EPOCH FROM created_at)::bigint",
            )
            .bind(&id)
            .fetch_optional(&mut *tx.connection())
            .await?;
        }
        if let Some((seats, config)) = fin.history {
            let report = crate::accounts::build_history(crate::accounts::HistoryGame {
                seats,
                config,
                outcome: crate::accounts::HistoryOutcome::Completed {
                    final_scores: fin.final_scores.to_vec(),
                    rounds: fin.rounds,
                },
                forfeits: &forfeits,
                started_at,
                ended_at: now,
                moves: fin.moves,
                replay: match fin.bundle {
                    Some(bytes) => crate::accounts::replay_ref(bytes, now),
                    None => game_accounts::ReplayRef::unavailable(),
                },
            });
            stage_history(accounts, &mut tx, local_ref, &report).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Report an abandoned game's history (room reaped or unrecoverable),
    /// reading its seats and log from the durable record. Errors are logged.
    pub async fn report_abandoned_history(&self, local_ref: Uuid) {
        if let Err(e) = self.try_report_abandoned_history(local_ref).await {
            tracing::error!(%local_ref, "history report for abandoned game failed: {e}");
        }
    }

    async fn try_report_abandoned_history(&self, local_ref: Uuid) -> Result<(), PersistenceError> {
        let Some(accounts) = self.accounts() else {
            return Ok(());
        };
        let row: Option<(String, String, i64)> = sqlx::query_as(
            "SELECT seats::text, config::text, EXTRACT(EPOCH FROM created_at)::bigint
             FROM game_rooms WHERE local_ref = $1 AND status IN ('abandoned', 'unrecoverable')",
        )
        .bind(local_ref)
        .fetch_optional(&self.pool)
        .await?;
        let Some((seats, config, created_at)) = row else {
            return Ok(());
        };
        let seats: Vec<crate::resume::SeatRecord> = serde_json::from_str(&seats)?;
        let config: crate::resume::GameRoomConfig = serde_json::from_str(&config)?;
        let actors: Vec<(Option<i32>,)> =
            sqlx::query_as("SELECT actor_seat FROM game_actions WHERE local_ref = $1")
                .bind(local_ref)
                .fetch_all(&self.pool)
                .await?;
        let eligible = crate::accounts::history_eligible(
            &seats,
            actors.iter().map(|(a,)| a.map(|s| s as usize)),
        );
        if !eligible {
            return Ok(());
        }
        let forfeits = accounts
            .client()
            .store()
            .ledger(local_ref)
            .await?
            .map(|entry| crate::accounts::forfeits(&entry))
            .unwrap_or_default();
        let report = crate::accounts::build_history(crate::accounts::HistoryGame {
            seats: &seats,
            config: &config,
            outcome: crate::accounts::HistoryOutcome::Abandoned,
            forfeits: &forfeits,
            started_at: Some(created_at),
            ended_at: game_accounts::client::unix_now(),
            moves: actors.len() as u64,
            replay: game_accounts::ReplayRef::unavailable(),
        });
        let _permit = self.gate.enter()?;
        let mut tx = accounts.client().store().begin().await?;
        stage_history(accounts, &mut tx, local_ref, &report).await?;
        tx.commit().await?;
        Ok(())
    }

    /// For a browser-played game already stored under `local_ref`, its body
    /// hash (`Some(None)` when the row is not a local game).
    pub async fn local_game_hash(
        &self,
        local_ref: Uuid,
    ) -> Result<Option<Option<String>>, PersistenceError> {
        let row: Option<(Option<String>,)> = sqlx::query_as(
            "SELECT config->'local'->>'body_sha256' FROM game_rooms WHERE local_ref = $1",
        )
        .bind(local_ref)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(hash,)| hash))
    }

    /// Store a verified browser-played game like a finished server game (room,
    /// actions, replay bundle) and stage its history report, in one
    /// accounts-store transaction.
    pub async fn store_local_game(
        &self,
        local_ref: Uuid,
        seats: &[crate::resume::SeatRecord],
        game: &crate::local_history::VerifiedGame,
        started_at: i64,
        ended_at: i64,
    ) -> Result<crate::local_history::StoreOutcome, PersistenceError> {
        let accounts = self
            .accounts()
            .ok_or_else(|| PersistenceError::Accounts("accounts are not enabled".into()))?;
        let bundle = crate::resume::build_replay_bundle(
            &game.config,
            seats,
            skyjo_core::RULES_REV,
            &game.actions,
        )
        .map_err(|e| PersistenceError::Accounts(e.to_string()))?;
        let stored = crate::resume::encode_bundle(&bundle)
            .map_err(|e| PersistenceError::Accounts(e.to_string()))?;
        let mut report = crate::accounts::build_history(crate::accounts::HistoryGame {
            seats,
            config: &game.config,
            outcome: crate::accounts::HistoryOutcome::Completed {
                final_scores: game.final_scores.clone(),
                rounds: game.rounds,
            },
            forfeits: &[],
            started_at: Some(started_at),
            ended_at,
            moves: game.actions.len() as u64,
            replay: crate::accounts::replay_ref(&stored, ended_at),
        });
        report.facets.insert("mode".into(), "local".into());

        self.check_not_draining()?;
        let _permit = self.gate.enter()?;
        let mut tx = accounts.client().store().begin().await?;
        let id = local_ref.to_string();
        let inserted: Option<String> = sqlx08::query_scalar(
            "INSERT INTO public.game_rooms
                (local_ref, room_code, seats, config, rules_rev, engine_build, status, created_at, updated_at)
             VALUES ($1::uuid, $2, $3::jsonb, $4::jsonb, $5, $6, 'finished', to_timestamp($7), to_timestamp($8))
             ON CONFLICT (local_ref) DO NOTHING
             RETURNING local_ref::text",
        )
        .bind(&id)
        .bind(crate::local_history::LOCAL_ROOM_CODE)
        .bind(serde_json::to_string(seats)?)
        .bind(serde_json::to_string(&game.config)?)
        .bind(skyjo_core::RULES_REV as i32)
        .bind(crate::resume::ENGINE_BUILD)
        .bind(started_at as f64)
        .bind(ended_at as f64)
        .fetch_optional(&mut *tx.connection())
        .await?;
        if inserted.is_none() {
            drop(tx);
            let hash = self.local_game_hash(local_ref).await?.flatten();
            return Ok(crate::local_history::StoreOutcome::Exists(hash));
        }
        for a in &game.actions {
            sqlx08::query(
                "INSERT INTO public.game_actions (local_ref, idx, actor_seat, action, state_hash)
                 VALUES ($1::uuid, $2, $3, $4::jsonb, $5)",
            )
            .bind(&id)
            .bind(a.idx as i32)
            .bind(a.actor_seat.map(|s| s as i32))
            .bind(serde_json::to_string(&a.action)?)
            .bind(a.state_hash.clone())
            .execute(tx.connection())
            .await?;
        }
        sqlx08::query(
            "INSERT INTO public.game_replays (local_ref, replay_format, rules_rev, engine_build, bundle)
             VALUES ($1::uuid, $2, $3, $4, $5)",
        )
        .bind(&id)
        .bind(crate::resume::REPLAY_FORMAT as i32)
        .bind(skyjo_core::RULES_REV as i32)
        .bind(crate::resume::ENGINE_BUILD)
        .bind(stored)
        .execute(tx.connection())
        .await?;
        // Unlike a room's final commit, the report is the point of storing
        // a local game: a rejected report fails the whole submission.
        let _staged = accounts
            .client()
            .report_history(&mut tx, local_ref, &report)
            .await?;
        tx.commit().await?;
        Ok(crate::local_history::StoreOutcome::Stored)
    }

    /// Accounts bound to a game's human seats (replay access control). Empty
    /// for unknown games and games whose humans were all anonymous.
    pub async fn human_seat_accounts(
        &self,
        local_ref: Uuid,
    ) -> Result<Vec<Uuid>, PersistenceError> {
        Ok(crate::accounts::human_accounts(
            &self.game_seats(local_ref).await?,
        ))
    }

    /// The seats a room game started with. Empty for unknown games.
    async fn game_seats(
        &self,
        local_ref: Uuid,
    ) -> Result<Vec<crate::resume::SeatRecord>, PersistenceError> {
        let mut seats = self.seats_of(&[local_ref]).await?;
        Ok(seats.remove(&local_ref).unwrap_or_default())
    }

    async fn seats_of(
        &self,
        local_refs: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, Vec<crate::resume::SeatRecord>>, PersistenceError>
    {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT local_ref, seats::text FROM game_rooms WHERE local_ref = ANY($1)",
        )
        .bind(local_refs)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, seats)| Ok((id, serde_json::from_str(&seats)?)))
            .collect()
    }

    /// Record a rated seat's disconnect forfeit in the ledger (§9.3).
    /// Idempotent per seat: a forfeit, once recorded, stands.
    pub async fn record_forfeit(
        &self,
        local_ref: Uuid,
        seat: usize,
        at: i64,
    ) -> Result<(), PersistenceError> {
        let accounts = self
            .accounts()
            .ok_or_else(|| PersistenceError::Accounts("accounts are not enabled".into()))?;
        let _permit = self.gate.enter()?;
        let seat = u16::try_from(seat)
            .map_err(|_| PersistenceError::Accounts("seat out of range".into()))?;
        let entry = accounts.client().store().ledger(local_ref).await?;
        if entry
            .as_ref()
            .is_some_and(|e| e.outcomes.iter().any(|o| o.item.seat == seat))
        {
            return Ok(());
        }
        let mut tx = accounts.client().store().begin().await?;
        let _staged = accounts
            .client()
            .seat_outcome(
                &mut tx,
                local_ref,
                game_accounts::SeatOutcome {
                    seat,
                    kind: game_accounts::OutcomeKind::Disconnect,
                    place: None,
                    at,
                },
            )
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Set a game room's status (`abandoned`, `unrecoverable`, ...). Only
    /// `active` rooms change, so a finished game stays finished.
    pub async fn set_game_room_status(
        &self,
        local_ref: Uuid,
        status: &str,
    ) -> Result<(), PersistenceError> {
        sqlx::query(
            "UPDATE game_rooms SET status = $2, updated_at = NOW()
             WHERE local_ref = $1 AND status = 'active'",
        )
        .bind(local_ref)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Load every `active` room with its full action log, oldest first.
    ///
    /// Rows that cannot be decoded are returned as errors keyed by `local_ref`
    /// so the caller can mark them unrecoverable.
    #[allow(clippy::type_complexity)]
    pub async fn load_active_game_rooms(
        &self,
    ) -> Result<Vec<Result<crate::resume::ActiveGameRoom, (Uuid, String)>>, PersistenceError> {
        self.load_game_rooms("active", false, None).await
    }

    /// Finished rooms that have no stored replay bundle, with their logs.
    #[allow(clippy::type_complexity)]
    pub async fn load_finished_rooms_without_bundle(
        &self,
    ) -> Result<Vec<Result<crate::resume::ActiveGameRoom, (Uuid, String)>>, PersistenceError> {
        self.load_game_rooms("finished", true, None).await
    }

    /// One finished room with its full action log.
    pub async fn load_game_room(
        &self,
        local_ref: Uuid,
    ) -> Result<Option<Result<crate::resume::ActiveGameRoom, (Uuid, String)>>, PersistenceError>
    {
        let rooms = self.load_game_rooms("finished", false, Some(local_ref));
        Ok(rooms.await?.pop())
    }

    /// How many of this build's migrations the store has not had yet.
    pub async fn missing_migrations(&self) -> Result<usize, PersistenceError> {
        let applied: Vec<String> = sqlx::query_scalar("SELECT name FROM _migrations")
            .fetch_all(&self.pool)
            .await?;
        let missing = |name: &str| !applied.iter().any(|a| a == name);
        Ok(MIGRATIONS.iter().filter(|(name, _)| missing(name)).count())
    }

    /// Whether the durable game log tables (migration 006) exist. A store
    /// opened read-only is not migrated, so a pre-006 production store has
    /// none of them.
    pub async fn has_durable_log(&self) -> Result<bool, PersistenceError> {
        Ok(sqlx::query_scalar(
            "SELECT to_regclass('game_rooms') IS NOT NULL
                AND to_regclass('game_actions') IS NOT NULL
                AND to_regclass('game_replays') IS NOT NULL",
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// `local_ref`s of every stored replay bundle, oldest first.
    pub async fn list_replay_bundles(&self) -> Result<Vec<Uuid>, PersistenceError> {
        Ok(
            sqlx::query_scalar(
                "SELECT local_ref FROM game_replays ORDER BY finished_at, local_ref",
            )
            .fetch_all(&self.pool)
            .await?,
        )
    }

    /// A stored replay bundle as JSON bytes, whatever the room's status.
    pub async fn load_stored_bundle(
        &self,
        local_ref: Uuid,
    ) -> Result<Option<Vec<u8>>, PersistenceError> {
        let row: Option<(Vec<u8>,)> =
            sqlx::query_as("SELECT bundle FROM game_replays WHERE local_ref = $1")
                .bind(local_ref)
                .fetch_optional(&self.pool)
                .await?;
        match row {
            Some((bytes,)) => Ok(Some(crate::resume::decode_bundle_json(&bytes)?)),
            None => Ok(None),
        }
    }

    #[allow(clippy::type_complexity)]
    async fn load_game_rooms(
        &self,
        status: &str,
        without_bundle: bool,
        only: Option<Uuid>,
    ) -> Result<Vec<Result<crate::resume::ActiveGameRoom, (Uuid, String)>>, PersistenceError> {
        let rooms: Vec<(Uuid, String, String, String, i32, String)> = sqlx::query_as(
            "SELECT g.local_ref, g.room_code, g.seats::text, g.config::text, g.rules_rev, g.engine_build
             FROM game_rooms g
             WHERE g.status = $1
               AND (NOT $2 OR NOT EXISTS (SELECT 1 FROM game_replays r WHERE r.local_ref = g.local_ref))
               AND ($3::uuid IS NULL OR g.local_ref = $3)
             ORDER BY g.created_at",
        )
        .bind(status)
        .bind(without_bundle)
        .bind(only)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rooms.len());
        for (local_ref, room_code, seats, config, rules_rev, engine_build) in rooms {
            let rows: Vec<(i32, Option<i32>, String, Vec<u8>)> = sqlx::query_as(
                "SELECT idx, actor_seat, action::text, state_hash FROM game_actions
                 WHERE local_ref = $1 ORDER BY idx",
            )
            .bind(local_ref)
            .fetch_all(&self.pool)
            .await?;

            let decoded = (|| -> Result<crate::resume::ActiveGameRoom, String> {
                let seats = serde_json::from_str(&seats).map_err(|e| format!("seats: {e}"))?;
                let config = serde_json::from_str(&config).map_err(|e| format!("config: {e}"))?;
                let actions = rows
                    .into_iter()
                    .map(|(idx, actor_seat, action, state_hash)| {
                        Ok(crate::resume::LoggedAction {
                            idx: u64::try_from(idx).map_err(|_| format!("negative idx {idx}"))?,
                            actor_seat: actor_seat.map(|s| s as usize),
                            action: serde_json::from_str(&action)
                                .map_err(|e| format!("action {idx}: {e}"))?,
                            state_hash,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(crate::resume::ActiveGameRoom {
                    local_ref,
                    room_code,
                    seats,
                    config,
                    rules_rev: rules_rev as u32,
                    engine_build,
                    actions,
                })
            })();
            out.push(decoded.map_err(|e| (local_ref, e)));
        }
        Ok(out)
    }

    /// A finished game with its stored bundle and who played it. `None` while
    /// it is in progress and for unknown games.
    pub async fn finished_game(
        &self,
        local_ref: Uuid,
    ) -> Result<Option<FinishedGame>, PersistenceError> {
        let row: Option<(Vec<u8>, String, String, Option<String>)> = sqlx::query_as(
            "SELECT r.bundle, g.seats::text, (g.config->'player_names')::text, (g.config->'local')::text
             FROM game_replays r
             JOIN game_rooms g ON g.local_ref = r.local_ref
             WHERE r.local_ref = $1 AND g.status = 'finished'",
        )
        .bind(local_ref)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|(bundle, seats, player_names, local)| {
            let local: Option<crate::local_history::LocalGameInfo> =
                serde_json::from_str(local.as_deref().unwrap_or("null"))?;
            Ok(FinishedGame {
                typed_name: local.is_some_and(|l| !l.account_name),
                bundle,
                seats: serde_json::from_str(&seats)?,
                player_names: serde_json::from_str(&player_names)?,
            })
        })
        .transpose()
    }

    /// Load a finished game's replay bundle as JSON bytes. Returns `None` while
    /// the game is still in progress (full histories are only served after a
    /// game ends).
    pub async fn load_replay_bundle(
        &self,
        local_ref: Uuid,
    ) -> Result<Option<Vec<u8>>, PersistenceError> {
        let row: Option<(Vec<u8>,)> = sqlx::query_as(
            "SELECT r.bundle FROM game_replays r
             JOIN game_rooms g ON g.local_ref = r.local_ref
             WHERE r.local_ref = $1 AND g.status = 'finished'",
        )
        .bind(local_ref)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some((bytes,)) => Ok(Some(crate::resume::decode_bundle_json(&bytes)?)),
            None => Ok(None),
        }
    }
}

/// A finished game's stored bundle (compressed) and its own record of the seats.
pub struct FinishedGame {
    pub bundle: Vec<u8>,
    pub seats: Vec<crate::resume::SeatRecord>,
    /// The names in the game, by seat.
    pub player_names: Vec<String>,
    /// The person's name was typed on their device, so it may be anyone's.
    pub typed_name: bool,
}

// ── Leaderboard response types ──────────────────────────────────────

/// Input row for `save_round_turns`.
#[derive(Debug, Clone)]
pub struct RoundTurnRow {
    pub turn_index: i32,
    pub player_index: i32,
    pub action_kind_id: i32,
    pub drawn_card: Option<i16>,
    pub target_position: Option<i32>,
    pub replaced_card: Option<i16>,
    pub flipped_card: Option<i16>,
    /// Which discard pile was drawn from (only for `drew_discard` actions).
    pub pile_index: Option<i32>,
}

/// Input row for `save_column_clears`.
#[derive(Debug, Clone)]
pub struct ColumnClearRow {
    pub clear_kind_id: i32,
    pub turn_index: Option<i32>,
    pub column_index: i32,
    pub card_value: i16,
    pub player_index: i32,
    pub cards_cleared: i32,
}

/// Who asks for games. A shared account and a legacy Skyjo user are only
/// matched through `legacy_account_map`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Viewer {
    pub account: Option<Uuid>,
    pub user: Option<Uuid>,
}

/// When a game was saved, or only the day for people who weren't in it.
fn shown_time(at: DateTime<Utc>, yours: bool) -> DateTime<Utc> {
    if yours {
        at
    } else {
        at.date_naive().and_time(chrono::NaiveTime::MIN).and_utc()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameListParams {
    pub page: Option<i32>,
    pub per_page: Option<i32>,
    pub sort_by: Option<String>,
    pub sort_order: Option<String>,
    pub player_name: Option<String>,
    /// Only games the viewer played in.
    pub mine: bool,
    pub min_players: Option<i32>,
    pub max_players: Option<i32>,
    pub rules: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameListResponse {
    pub games: Vec<GameSummary>,
    pub total: i64,
    pub page: i32,
    pub per_page: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameSummary {
    /// `games.public_id`, never the internal id.
    pub id: Uuid,
    pub room_code: Option<String>,
    pub rules: String,
    pub num_players: i32,
    pub num_rounds: i32,
    pub created_at: DateTime<Utc>,
    /// Whether the viewer played in it. If not, `created_at` is only the day,
    /// at midnight UTC.
    pub yours: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub your_score: Option<i64>,
    pub players: Vec<GamePlayerSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GamePlayerSummary {
    pub name: String,
    pub final_score: i64,
    pub is_winner: bool,
    pub is_bot: bool,
    /// The strategy of a bot seat.
    pub bot_strategy: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameDetail {
    /// `games.public_id`, never the internal id.
    pub id: Uuid,
    pub room_code: Option<String>,
    pub rules: String,
    pub num_players: i32,
    pub num_rounds: i32,
    pub created_at: DateTime<Utc>,
    /// Whether the viewer played in it. If not, `created_at` is only the day,
    /// at midnight UTC.
    pub yours: bool,
    pub players: Vec<GamePlayerSummary>,
    pub rounds: Vec<RoundDetail>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundDetail {
    pub round_number: i32,
    pub scores: Vec<RoundScoreDetail>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundScoreDetail {
    pub player_index: i32,
    pub raw_score: i32,
    pub adjusted_score: i32,
    pub cumulative_score: i64,
    pub went_out: bool,
    pub was_penalized: bool,
}

// ── Internal row types for sqlx ─────────────────────────────────────

#[derive(Debug, sqlx::FromRow)]
struct GameSummaryRow {
    game_id: Uuid,
    rules_name: String,
    num_players: i32,
    num_rounds: i32,
    created_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
struct BatchedPlayerRow {
    game_id: Uuid,
    name: String,
    final_score: i64,
    is_winner: bool,
    is_bot: bool,
    bot_strategy: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct GameDetailRow {
    public_id: Uuid,
    room_code: Option<String>,
    rules_name: String,
    num_players: i32,
    num_rounds: i32,
    created_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
struct RoundScoreRow {
    round_number: i32,
    player_index: i32,
    raw_score: i32,
    adjusted_score: i32,
    cumulative_score: i64,
    went_out: bool,
    was_penalized: bool,
}

#[derive(Debug, sqlx::FromRow)]
struct TurnDbRow {
    turn_index: i32,
    player_index: i32,
    action_kind_id: i32,
    drawn_card: Option<i16>,
    target_position: Option<i32>,
    replaced_card: Option<i16>,
    flipped_card: Option<i16>,
    pile_index: Option<i32>,
}

#[derive(Debug, sqlx::FromRow)]
struct ColumnClearDbRow {
    clear_kind_id: i32,
    turn_index: Option<i32>,
    column_index: i32,
    card_value: i16,
    player_index: i32,
}

#[derive(Debug, sqlx::FromRow)]
struct SnapshotRow {
    room_code: String,
    phase_id: Option<i32>,
    num_players: Option<i32>,
    rules_name: Option<String>,
    creator: i32,
    turn_timer_secs: Option<i64>,
    disconnect_bot_timeout_secs: Option<i32>,
    game_state_json: Option<String>,
    party_id: Option<Uuid>,
}

#[derive(Debug, sqlx::FromRow)]
struct SnapshotPlayerRow {
    #[allow(dead_code)]
    slot_index: i32,
    slot_type_id: i32,
    player_name: Option<String>,
    strategy_name: Option<String>,
    was_human: bool,
    account_id: Option<Uuid>,
}

#[derive(Debug, sqlx::FromRow)]
struct BatchedSnapshotPlayerRow {
    room_code: String,
    #[allow(dead_code)]
    slot_index: i32,
    slot_type_id: i32,
    player_name: Option<String>,
    strategy_name: Option<String>,
    was_human: bool,
    account_id: Option<Uuid>,
}

// ── Helper functions ────────────────────────────────────────────────

/// Map rules name to number of rows per player grid.
/// NOTE: Currently only StandardRules exists (3 rows). When new rule variants
/// are added with different grid dimensions, this function must be updated.
fn num_rows_for_rules(rules_name: &str) -> usize {
    match rules_name {
        "Standard" => 3,
        // Default to 3 for unknown rules
        _ => 3,
    }
}

/// Build initial per-player board state from dealt hands.
/// `boards[player][slot]` = card value (i8). Uses `i16::MIN` as sentinel for cleared.
fn build_initial_boards(dealt_hands: &[Vec<i8>]) -> Vec<Vec<i16>> {
    dealt_hands
        .iter()
        .map(|hand| hand.iter().map(|&c| c as i16).collect())
        .collect()
}

/// Mark a column as cleared in the board state.
fn mark_column_cleared(boards: &mut [Vec<i16>], player: usize, column: usize, num_rows: usize) {
    for row in 0..num_rows {
        let idx = column * num_rows + row;
        if idx < boards[player].len() {
            boards[player][idx] = i16::MIN; // sentinel for cleared
        }
    }
}

/// Apply a turn action to the board state tracker.
fn apply_action_to_boards(action: &TurnAction, player: usize, boards: &mut [Vec<i16>]) {
    match action {
        TurnAction::DrewFromDeck {
            drawn_card, action, ..
        } => match action {
            DeckDrawAction::Keep(pos) => {
                boards[player][*pos] = *drawn_card as i16;
            }
            DeckDrawAction::DiscardAndFlip(_pos) => {
                // Card stays; just revealed (no value change in our tracker)
            }
        },
        TurnAction::DrewFromDiscard {
            drawn_card,
            placement,
            ..
        } => {
            boards[player][*placement] = *drawn_card as i16;
        }
    }
}

/// Decomposed relational columns for a turn action.
struct DecomposedTurn {
    action_kind_id: i32,
    drawn_card: Option<i16>,
    target_position: Option<i32>,
    replaced_card: Option<i16>,
    flipped_card: Option<i16>,
    pile_index: Option<i32>,
}

/// Decompose a TurnAction into the relational columns, updating board state.
fn decompose_turn_action(
    action: &TurnAction,
    player_index: usize,
    boards: &mut [Vec<i16>],
) -> DecomposedTurn {
    match action {
        TurnAction::DrewFromDeck {
            drawn_card,
            action: deck_action,
            displaced_card,
        } => match deck_action {
            DeckDrawAction::Keep(pos) => {
                let replaced = displaced_card.map(|c| c as i16);
                boards[player_index][*pos] = *drawn_card as i16;
                // action_kind_id = 1 = 'drew_deck_kept'
                DecomposedTurn {
                    action_kind_id: 1,
                    drawn_card: Some(*drawn_card as i16),
                    target_position: Some(*pos as i32),
                    replaced_card: replaced,
                    flipped_card: None,
                    pile_index: None,
                }
            }
            DeckDrawAction::DiscardAndFlip(pos) => {
                let flipped = boards[player_index][*pos];
                // action_kind_id = 2 = 'drew_deck_flipped'
                DecomposedTurn {
                    action_kind_id: 2,
                    drawn_card: Some(*drawn_card as i16),
                    target_position: Some(*pos as i32),
                    replaced_card: None,
                    flipped_card: Some(flipped),
                    pile_index: None,
                }
            }
        },
        TurnAction::DrewFromDiscard {
            pile_index,
            drawn_card,
            placement,
            displaced_card,
        } => {
            boards[player_index][*placement] = *drawn_card as i16;
            // action_kind_id = 3 = 'drew_discard'
            DecomposedTurn {
                action_kind_id: 3,
                drawn_card: Some(*drawn_card as i16),
                target_position: Some(*placement as i32),
                replaced_card: Some(*displaced_card as i16),
                flipped_card: None,
                pile_index: Some(*pile_index as i32),
            }
        }
    }
}

/// Reconstruct a TurnAction from database row and board state.
fn reconstruct_turn_action(row: &TurnDbRow, boards: &[Vec<i16>]) -> TurnAction {
    let player = row.player_index as usize;
    match row.action_kind_id {
        // 1 = drew_deck_kept
        1 => TurnAction::DrewFromDeck {
            drawn_card: row.drawn_card.unwrap_or(0) as i8,
            action: DeckDrawAction::Keep(row.target_position.unwrap_or(0) as usize),
            displaced_card: row.replaced_card.map(|c| c as i8),
        },
        // 2 = drew_deck_flipped
        2 => {
            let pos = row.target_position.unwrap_or(0) as usize;
            let _flipped_value = row
                .flipped_card
                .unwrap_or_else(|| boards[player].get(pos).copied().unwrap_or(0));
            TurnAction::DrewFromDeck {
                drawn_card: row.drawn_card.unwrap_or(0) as i8,
                action: DeckDrawAction::DiscardAndFlip(pos),
                displaced_card: None,
            }
        }
        // 3 = drew_discard
        _ => TurnAction::DrewFromDiscard {
            pile_index: row.pile_index.unwrap_or(0) as usize,
            drawn_card: row.drawn_card.unwrap_or(0) as i8,
            placement: row.target_position.unwrap_or(0) as usize,
            displaced_card: row.replaced_card.unwrap_or(0) as i8,
        },
    }
}

/// Helper to bind filter params to a scalar count query.
fn bind_game_list_filters<'q>(
    mut query: sqlx::query::QueryScalar<'q, sqlx::Postgres, i64, sqlx::postgres::PgArguments>,
    params: &'q GameListParams,
) -> sqlx::query::QueryScalar<'q, sqlx::Postgres, i64, sqlx::postgres::PgArguments> {
    if let Some(ref name) = params.player_name {
        query = query.bind(name.as_str());
    }
    if let Some(ref rules) = params.rules {
        query = query.bind(rules.as_str());
    }
    if let Some(min_p) = params.min_players {
        query = query.bind(min_p as i64);
    }
    if let Some(max_p) = params.max_players {
        query = query.bind(max_p as i64);
    }
    query
}

/// Helper to bind filter params to a query_as for game summaries.
fn bind_game_list_filters_query_as<'q>(
    mut query: sqlx::query::QueryAs<
        'q,
        sqlx::Postgres,
        GameSummaryRow,
        sqlx::postgres::PgArguments,
    >,
    params: &'q GameListParams,
) -> sqlx::query::QueryAs<'q, sqlx::Postgres, GameSummaryRow, sqlx::postgres::PgArguments> {
    if let Some(ref name) = params.player_name {
        query = query.bind(name.as_str());
    }
    if let Some(ref rules) = params.rules {
        query = query.bind(rules.as_str());
    }
    if let Some(min_p) = params.min_players {
        query = query.bind(min_p as i64);
    }
    if let Some(max_p) = params.max_players {
        query = query.bind(max_p as i64);
    }
    query
}

// ── Room snapshot helpers ───────────────────────────────────────────

fn room_phase_to_id(phase: &RoomPhase) -> i32 {
    match phase {
        RoomPhase::Lobby => 1,
        RoomPhase::InGame => 2,
        RoomPhase::GameOver => 3,
    }
}

fn id_to_room_phase(id: Option<i32>) -> RoomPhase {
    match id {
        Some(2) => RoomPhase::InGame,
        Some(3) => RoomPhase::GameOver,
        _ => RoomPhase::Lobby,
    }
}

fn player_slot_type_to_row(slot_type: &PlayerSlotType) -> (i32, Option<&str>) {
    match slot_type {
        PlayerSlotType::Human => (1, None),
        PlayerSlotType::Bot { strategy } => (2, Some(strategy.as_str())),
        PlayerSlotType::Empty => (3, None),
    }
}

fn row_to_player_slot_type(slot_type_id: i32, strategy_name: Option<String>) -> PlayerSlotType {
    match slot_type_id {
        1 => PlayerSlotType::Human,
        2 => PlayerSlotType::Bot {
            strategy: strategy_name.unwrap_or_else(|| "Random".to_string()),
        },
        _ => PlayerSlotType::Empty,
    }
}

/// What the final commit of a game carries besides its last actions.
pub struct FinalCommit<'a> {
    /// The encoded replay bundle; `None` if it could not be built.
    pub bundle: Option<&'a [u8]>,
    pub final_scores: &'a [i32],
    pub rounds: usize,
    pub moves: u64,
    /// A ledger match is open: stage its result.
    pub ledger: bool,
    /// Report history for these seats and configuration.
    pub history: Option<(
        &'a [crate::resume::SeatRecord],
        &'a crate::resume::GameRoomConfig,
    )>,
}

/// Stage a history report inside `tx` behind a savepoint, so a rejected
/// report is logged without failing the game's commit.
async fn stage_history(
    accounts: &crate::accounts::Accounts,
    tx: &mut game_accounts::StoreTx<'_>,
    local_ref: Uuid,
    report: &game_accounts::HistoryReport,
) -> Result<(), PersistenceError> {
    sqlx08::query("SAVEPOINT history_report")
        .execute(tx.connection())
        .await?;
    match accounts
        .client()
        .report_history(tx, local_ref, report)
        .await
    {
        Ok(_) => {
            sqlx08::query("RELEASE SAVEPOINT history_report")
                .execute(tx.connection())
                .await?;
        }
        Err(e) => {
            tracing::error!(%local_ref, "history report not staged: {e}");
            sqlx08::query("ROLLBACK TO SAVEPOINT history_report")
                .execute(tx.connection())
                .await?;
        }
    }
    Ok(())
}
