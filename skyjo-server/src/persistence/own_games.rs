//! The list of finished games that someone played in.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::score_sheets::GamePlayerSummary;
use super::{Persistence, PersistenceError};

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
    /// Always: older pages mark such games in a list of all.
    pub yours: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub your_score: Option<i64>,
    pub players: Vec<GamePlayerSummary>,
}

#[derive(Debug, sqlx::FromRow)]
struct GameSummaryRow {
    game_id: Uuid,
    public_id: Uuid,
    room_code: Option<String>,
    rules_name: String,
    num_players: i32,
    num_rounds: i32,
    created_at: DateTime<Utc>,
}

impl Persistence {
    /// The finished games that `account` played in, newest first, as they were. Nobody has none.
    pub async fn own_games(
        &self,
        account: Option<Uuid>,
        page: i32,
        per_page: i32,
    ) -> Result<GameListResponse, PersistenceError> {
        let own_seats = self.own_seats(account, None).await?;
        let own: Vec<Uuid> = own_seats.keys().copied().collect();
        let total = sqlx::query_scalar(
            "SELECT COUNT(*) FROM game_summary
             WHERE game_state = 'completed' AND game_id = ANY($1)",
        )
        .bind(&own)
        .fetch_one(&self.pool)
        .await?;
        let rows: Vec<GameSummaryRow> = sqlx::query_as(
            "SELECT gs.game_id, g.public_id, g.room_code, gs.rules_name,
                    gs.num_players::INT AS num_players, gs.num_rounds::INT AS num_rounds,
                    gs.created_at
             FROM game_summary gs
             JOIN games g ON g.id = gs.game_id
             WHERE gs.game_state = 'completed' AND gs.game_id = ANY($1)
             ORDER BY gs.created_at DESC, gs.game_id
             LIMIT $2 OFFSET $3",
        )
        .bind(&own)
        .bind(per_page)
        .bind(i64::from(page - 1) * i64::from(per_page))
        .fetch_all(&self.pool)
        .await?;

        let ids: Vec<Uuid> = rows.iter().map(|row| row.game_id).collect();
        let mut players = self.load_players(&ids).await?;
        let games = rows
            .into_iter()
            .map(|row| {
                let players = players.remove(&row.game_id).unwrap_or_default();
                GameSummary {
                    id: row.public_id,
                    room_code: row.room_code,
                    rules: row.rules_name,
                    num_players: row.num_players,
                    num_rounds: row.num_rounds,
                    created_at: row.created_at,
                    yours: true,
                    your_score: players.get(own_seats[&row.game_id]).map(|p| p.final_score),
                    players,
                }
            })
            .collect();
        Ok(GameListResponse {
            games,
            total,
            page,
            per_page,
        })
    }
}
