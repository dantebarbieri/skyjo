//! Snapshots of rooms, so that a lobby outlives a restart.

use uuid::Uuid;

use super::{Persistence, PersistenceError};
use crate::messages::PlayerSlotType;
use crate::room::{PlayerSlotSnapshot, RoomPhase, RoomSnapshot};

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

impl Persistence {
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
}
