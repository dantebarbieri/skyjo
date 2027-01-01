//! One finished game: its players, scores, and who may see names and the replay.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Persistence, PersistenceError};

/// Who asks for games. A shared account and a legacy Skyjo user are only
/// matched through `legacy_account_map`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Viewer {
    pub account: Option<Uuid>,
    pub user: Option<Uuid>,
}

/// When a game was saved, or only the day for people who weren't in it.
pub(super) fn shown_time(at: DateTime<Utc>, yours: bool) -> DateTime<Utc> {
    if yours {
        at
    } else {
        at.date_naive().and_time(chrono::NaiveTime::MIN).and_utc()
    }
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

impl Persistence {
    /// The internal id (`local_ref` for room games) behind a public game id.
    pub async fn resolve_public_game_id(&self, public_id: Uuid) -> Result<Uuid, PersistenceError> {
        sqlx::query_scalar("SELECT id FROM games WHERE public_id = $1")
            .bind(public_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| PersistenceError::NotFound(format!("game {public_id}")))
    }

    /// The viewer's seat in each game they played, or in one of them.
    pub(super) async fn own_seats(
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
    pub(super) async fn load_players(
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
}
