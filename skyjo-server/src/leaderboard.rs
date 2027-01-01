use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppState;
use crate::error::ServerError;
use crate::persistence::{GameDetail, GameListResponse};

// ── Query params ────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct ListGamesQuery {
    pub page: Option<i32>,
    pub per_page: Option<i32>,
    /// Older pages could also ask for everyone's games, and get the caller's own.
    #[serde(default)]
    pub mine: bool,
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

/// `GET /api/games?mine=true` — the caller's own finished games.
pub async fn list_games(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ListGamesQuery>,
) -> Result<Json<GameListResponse>, ServerError> {
    let account = match viewer(&state, &headers) {
        Err(ServerError::AccountsUnreachable) if !query.mine => None,
        result => result?,
    };
    if query.mine && account.is_none() {
        return Err(ServerError::Unauthorized);
    }
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(20).clamp(1, 100);
    let response = state
        .persistence
        .own_games(account, page, per_page)
        .await
        .map_err(persistence_error_to_server_error)?;
    Ok(Json(response))
}

/// `GET /api/games/:id` — Game detail with round-by-round scores. People have
/// names only if the caller played too.
pub async fn get_game_detail(
    State(state): State<AppState>,
    Path(public_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<GameDetailApiResponse>, ServerError> {
    let game_id = state
        .persistence
        .resolve_public_game_id(public_id)
        .await
        .map_err(persistence_error_to_server_error)?;
    let viewer = match viewer(&state, &headers) {
        // The score sheet is public, so it doesn't wait for accounts.
        Err(ServerError::AccountsUnreachable) => None,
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
    headers: HeaderMap,
) -> Result<Json<skyjo_core::history::GameHistory>, ServerError> {
    let game_id = state
        .persistence
        .resolve_public_game_id(public_id)
        .await
        .map_err(persistence_error_to_server_error)?;
    let viewer = viewer(&state, &headers)?;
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

/// The shared account whose game token the caller sends.
fn viewer(state: &AppState, headers: &HeaderMap) -> Result<Option<Uuid>, ServerError> {
    let caller = match state.persistence.accounts() {
        Some(accounts) => accounts.known_caller(headers)?,
        None => None,
    };
    Ok(caller.map(|player| player.id))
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
