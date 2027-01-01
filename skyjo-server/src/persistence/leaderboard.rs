//! The list of finished games: a caller's own, or everyone's.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::score_sheets::{GamePlayerSummary, Viewer, shown_time};
use super::{Persistence, PersistenceError};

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

#[derive(Debug, sqlx::FromRow)]
struct GameSummaryRow {
    game_id: Uuid,
    rules_name: String,
    num_players: i32,
    num_rounds: i32,
    created_at: DateTime<Utc>,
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

impl Persistence {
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
}
