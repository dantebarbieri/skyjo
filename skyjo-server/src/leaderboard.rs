use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppState;
use crate::auth::{self, AuthUser};
use crate::error::ServerError;
use crate::persistence::{GameDetail, GameListParams, GameListResponse, Viewer};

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
    /// Only the caller's own games.
    #[serde(default)]
    pub mine: bool,
    /// The older way to ask for them, with a legacy token.
    pub user_id: Option<Uuid>,
    pub min_players: Option<i32>,
    pub max_players: Option<i32>,
    pub rules: Option<String>,
}

// ── Response types ──────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct GameDetailApiResponse {
    #[serde(flatten)]
    pub game: GameDetail,
    /// Whether this caller may load the full replay.
    pub can_replay: bool,
}

// ── Handlers ────────────────────────────────────────────────────────

/// `GET /api/games` — List completed games. People have names only in the
/// caller's own games.
pub async fn list_games(
    State(state): State<AppState>,
    optional_auth: OptionalAuth,
    headers: HeaderMap,
    Query(query): Query<ListGamesQuery>,
) -> Result<Json<GameListResponse>, ServerError> {
    // user_id filtering requires authentication and is restricted to the caller's own ID.
    if let Some(requested_id) = query.user_id {
        let auth_user = optional_auth.0.as_ref().ok_or(ServerError::Unauthorized)?;
        if auth_user.id != requested_id {
            return Err(ServerError::Forbidden);
        }
    }
    let mine = query.mine || query.user_id.is_some();
    let viewer = match viewer(&state, &headers, &optional_auth) {
        Err(ServerError::AccountsUnreachable) if !mine => Viewer::default(),
        result => result?,
    };
    if mine && viewer.account.is_none() && viewer.user.is_none() {
        return Err(ServerError::Unauthorized);
    }

    let params = GameListParams {
        page: query.page,
        per_page: query.per_page,
        sort_by: query.sort_by,
        sort_order: query.sort_order,
        player_name: query.player_name,
        // Without the list of everyone's games, pages from before show one without strangers' games.
        mine: mine || !state.features.game_list,
        min_players: query.min_players,
        max_players: query.max_players,
        rules: query.rules,
    };
    let response = state
        .persistence
        .list_games(&params, viewer)
        .await
        .map_err(persistence_error_to_server_error)?;
    Ok(Json(response))
}

/// `GET /api/games/:id` — Game detail with round-by-round scores. People have
/// names only if the caller played too.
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
    let viewer = match viewer(&state, &headers, &optional_auth) {
        // The score sheet is public, so it doesn't wait for accounts.
        Err(ServerError::AccountsUnreachable) => Viewer::default(),
        result => result?,
    };
    let game = state
        .persistence
        .get_game_detail(game_id, viewer)
        .await
        .map_err(persistence_error_to_server_error)?;
    let can_replay = state
        .persistence
        .can_open_replay(game_id, viewer)
        .await
        .map_err(persistence_error_to_server_error)?;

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
    let viewer = viewer(&state, &headers, &optional_auth)?;
    let allowed = state
        .persistence
        .can_open_replay(game_id, viewer)
        .await
        .map_err(persistence_error_to_server_error)?;
    if !allowed {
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

/// Whose Bearer token it is: a shared account's game token or a legacy Skyjo one.
fn viewer(
    state: &AppState,
    headers: &HeaderMap,
    legacy: &OptionalAuth,
) -> Result<Viewer, ServerError> {
    let account = match state.persistence.accounts() {
        Some(accounts) => accounts.known_caller(headers)?,
        None => None,
    };
    Ok(Viewer {
        account: account.map(|p| p.id),
        user: legacy.0.as_ref().map(|u| u.id),
    })
}

/// Convert `PersistenceError` to `ServerError`, mapping `NotFound` to 404.
fn persistence_error_to_server_error(e: crate::persistence::PersistenceError) -> ServerError {
    match e {
        crate::persistence::PersistenceError::NotFound(_) => ServerError::GameNotFound,
        other => ServerError::InternalError(format!("persistence error: {other}")),
    }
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
