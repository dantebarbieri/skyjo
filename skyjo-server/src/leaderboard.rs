use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppState;
use crate::auth::{self, AuthUser};
use crate::error::ServerError;
use crate::persistence::{GameDetail, GameListParams, GameSummary};

// ── Optional auth extractor ─────────────────────────────────────────

/// Extracts an authenticated user from the JWT `Authorization` header,
/// returning `None` if the header is missing or invalid instead of
/// rejecting the request.
pub struct OptionalAuth(pub Option<AuthUser>);

impl axum::extract::FromRequestParts<AppState> for OptionalAuth {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let user = parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|h| h.strip_prefix("Bearer "))
            .and_then(|token| auth::validate_access_token(token, &state.jwt_secret).ok());

        Ok(OptionalAuth(user))
    }
}

// ── Query params ────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct ListGamesQuery {
    pub page: Option<i32>,
    pub per_page: Option<i32>,
    pub sort_by: Option<String>,
    pub sort_order: Option<String>,
    pub player_name: Option<String>,
    pub user_id: Option<Uuid>,
    pub min_players: Option<i32>,
    pub max_players: Option<i32>,
    pub rules: Option<String>,
}

// ── Response types ──────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct GameListApiResponse {
    pub games: Vec<GameSummaryWithScore>,
    pub total: i64,
    pub page: i32,
    pub per_page: i32,
}

#[derive(Debug, Serialize)]
pub struct GameSummaryWithScore {
    #[serde(flatten)]
    pub game: GameSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub your_score: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct GameDetailApiResponse {
    #[serde(flatten)]
    pub game: GameDetail,
    /// Whether this caller may load the full replay.
    pub can_replay: bool,
}

// ── Handlers ────────────────────────────────────────────────────────

/// `GET /api/games` — List completed games with optional auth annotation.
pub async fn list_games(
    State(state): State<AppState>,
    optional_auth: OptionalAuth,
    Query(query): Query<ListGamesQuery>,
) -> Result<Json<GameListApiResponse>, ServerError> {
    // user_id filtering requires authentication and is restricted to the caller's own ID.
    let user_id_filter = match query.user_id {
        Some(requested_id) => {
            let auth_user = optional_auth.0.as_ref().ok_or(ServerError::Unauthorized)?;
            if auth_user.id != requested_id {
                return Err(ServerError::Forbidden);
            }
            Some(requested_id)
        }
        None => None,
    };

    let params = GameListParams {
        page: query.page,
        per_page: query.per_page,
        sort_by: query.sort_by,
        sort_order: query.sort_order,
        player_name: query.player_name,
        user_id: user_id_filter,
        min_players: query.min_players,
        max_players: query.max_players,
        rules: query.rules,
    };

    let response = state
        .persistence
        .list_games(&params)
        .await
        .map_err(|e| ServerError::InternalError(format!("persistence error: {e}")))?;

    let user_id = optional_auth.0.map(|u| u.id);

    let games = annotate_games_with_scores(&state, response.games, user_id).await;

    Ok(Json(GameListApiResponse {
        games,
        total: response.total,
        page: response.page,
        per_page: response.per_page,
    }))
}

/// `GET /api/games/:id` — Game detail with round-by-round scores.
pub async fn get_game_detail(
    State(state): State<AppState>,
    Path(public_id): Path<Uuid>,
    optional_auth: OptionalAuth,
    headers: HeaderMap,
) -> Result<Json<GameDetailApiResponse>, ServerError> {
    let game_id = state
        .persistence
        .resolve_public_game_id(public_id)
        .await
        .map_err(persistence_error_to_server_error)?;
    let game = state
        .persistence
        .get_game_detail(game_id)
        .await
        .map_err(persistence_error_to_server_error)?;
    let can_replay = match can_open_replay(&state, game_id, &headers, optional_auth).await {
        // The score sheet is public, so it doesn't wait for accounts.
        Err(ServerError::AccountsUnreachable) => false,
        result => result?,
    };

    Ok(Json(GameDetailApiResponse { game, can_replay }))
}

/// `GET /api/games/:id/replay` — Full game history for client-side replay.
///
/// Only for people who played in the game (bot-only games stay open). Anyone
/// else gets the same 404 as for a missing game.
pub async fn get_game_replay(
    State(state): State<AppState>,
    Path(public_id): Path<Uuid>,
    optional_auth: OptionalAuth,
    headers: HeaderMap,
) -> Result<Json<skyjo_core::history::GameHistory>, ServerError> {
    let game_id = state
        .persistence
        .resolve_public_game_id(public_id)
        .await
        .map_err(persistence_error_to_server_error)?;
    if !can_open_replay(&state, game_id, &headers, optional_auth).await? {
        return Err(ServerError::GameNotFound);
    }
    let history = state
        .persistence
        .reconstruct_game_history(game_id)
        .await
        .map_err(persistence_error_to_server_error)?;

    Ok(Json(history))
}

// ── Helpers ─────────────────────────────────────────────────────────

/// Whether the request's Bearer token (a shared-account game token or a legacy
/// Skyjo token) belongs to someone who may open the game's full history.
async fn can_open_replay(
    state: &AppState,
    game_id: Uuid,
    headers: &HeaderMap,
    legacy: OptionalAuth,
) -> Result<bool, ServerError> {
    let account = match state.persistence.accounts() {
        Some(accounts) => accounts.known_caller(headers)?,
        None => None,
    };
    state
        .persistence
        .can_open_replay(game_id, account.map(|p| p.id), legacy.0.map(|u| u.id))
        .await
        .map_err(persistence_error_to_server_error)
}

/// Convert `PersistenceError` to `ServerError`, mapping `NotFound` to 404.
fn persistence_error_to_server_error(e: crate::persistence::PersistenceError) -> ServerError {
    match e {
        crate::persistence::PersistenceError::NotFound(_) => ServerError::GameNotFound,
        other => ServerError::InternalError(format!("persistence error: {other}")),
    }
}

/// For each game in the list, look up the authenticated user's score
/// (if any) and attach it as `your_score`.
async fn annotate_games_with_scores(
    state: &AppState,
    games: Vec<GameSummary>,
    user_id: Option<Uuid>,
) -> Vec<GameSummaryWithScore> {
    let Some(uid) = user_id else {
        return games
            .into_iter()
            .map(|game| GameSummaryWithScore {
                game,
                your_score: None,
            })
            .collect();
    };

    let public_ids: Vec<Uuid> = games.iter().map(|g| g.id).collect();
    let scores = state
        .persistence
        .get_user_scores_for_games(&public_ids, uid)
        .await
        .unwrap_or_default();

    games
        .into_iter()
        .map(|game| {
            let your_score = scores.get(&game.id).copied();
            GameSummaryWithScore { game, your_score }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistence_not_found_maps_to_game_not_found() {
        let err = persistence_error_to_server_error(
            crate::persistence::PersistenceError::NotFound("game xyz".into()),
        );
        assert_eq!(err, ServerError::GameNotFound);
    }

    #[test]
    fn persistence_internal_maps_to_internal_error() {
        let err = persistence_error_to_server_error(crate::persistence::PersistenceError::Json(
            serde_json::from_str::<()>("bad").unwrap_err(),
        ));
        assert!(matches!(err, ServerError::InternalError(_)));
    }
}
