pub mod accounts;
pub mod admin;
pub mod auth;
pub mod bot_names;
pub mod error;
pub mod genetic;
pub mod leaderboard;
pub mod legacy_sync;
pub mod lobby;
pub mod local_history;
pub mod matchmaking;
pub mod messages;
pub mod persistence;
pub mod quiesce;
pub mod rate_limit;
pub mod resume;
pub mod room;
pub mod session;
pub mod shared;
pub mod visitor;
pub mod ws;

use std::sync::Arc;
use tokio::sync::Mutex;

use axum::extract::{Path, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Json, Response};

use error::ServerError;
use genetic::GeneticTrainingState;
use lobby::{
    CreateRoomRequest, CreateRoomResponse, JoinRoomRequest, JoinRoomResponse, Lobby, PartyResponse,
    RoomInfoResponse,
};
use persistence::Persistence;
use visitor::Visitor;

pub struct AppStateInner {
    pub lobby: Lobby,
    pub genetic: Arc<Mutex<GeneticTrainingState>>,
    pub persistence: Persistence,
    pub rate_limiter: Arc<crate::rate_limit::RateLimiter>,
    pub jwt_secret: String,
}

pub type AppState = Arc<AppStateInner>;

// --- Auth Middleware ---

/// Resolve the request's Bearer token to a user. With shared accounts enabled
/// the token is an accounts access token and the Skyjo role comes from
/// `skyjo_roles`; otherwise it is a legacy Skyjo JWT.
pub async fn authenticate_request(
    state: &AppState,
    headers: &axum::http::HeaderMap,
) -> Result<auth::AuthUser, ServerError> {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or(ServerError::Unauthorized)?;
    match state.persistence.accounts() {
        Some(accounts) => {
            let player = accounts.verify(token)?;
            let permission = state
                .persistence
                .account_role(player.id)
                .await
                .map_err(|e| ServerError::InternalError(e.to_string()))?;
            Ok(auth::AuthUser {
                id: player.id,
                username: player.name.clone(),
                display_name: player.name,
                permission,
            })
        }
        None => auth::validate_access_token(token, &state.jwt_secret),
    }
}

async fn require_permission(
    state: AppState,
    mut req: axum::extract::Request,
    next: Next,
    allowed: fn(auth::PermissionLevel) -> bool,
) -> Response {
    match authenticate_request(&state, req.headers()).await {
        Ok(user) => {
            if !allowed(user.permission) {
                return ServerError::Forbidden.into_response();
            }
            req.extensions_mut().insert(user);
            next.run(req).await
        }
        Err(e) => e.into_response(),
    }
}

/// Middleware that requires a valid JWT with moderator or admin permission.
/// Used to protect genetic mutation endpoints and other privileged routes.
pub async fn require_moderator_middleware(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    require_permission(state, req, next, |p| p != auth::PermissionLevel::User).await
}

/// Middleware that requires a valid JWT (any permission level).
pub async fn require_auth_middleware(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    require_permission(state, req, next, |_| true).await
}

/// Middleware that requires admin permission.
pub async fn require_admin_middleware(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    require_permission(state, req, next, |p| p == auth::PermissionLevel::Admin).await
}

/// Legacy Skyjo account endpoints (`/auth/*`, `/users/me/*`, `/admin/users*`)
/// answer 410 Gone once shared accounts are enabled (design §14).
pub async fn legacy_accounts_gone_middleware(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    if state.persistence.accounts().is_some() {
        return ServerError::Gone.into_response();
    }
    next.run(req).await
}

/// The caller's account, when shared accounts are enabled and a Bearer is sent.
fn request_account(
    state: &AppState,
    headers: &axum::http::HeaderMap,
) -> Result<Option<game_accounts::Player>, ServerError> {
    match state.persistence.accounts() {
        Some(accounts) => accounts.verify_bearer(headers),
        None => Ok(None),
    }
}

type SeatIdentity = (
    String,
    Option<uuid::Uuid>,
    Option<game_accounts::AccountKind>,
);

/// Who takes a seat: the caller's account under its own name, or an anonymous
/// player under the requested one.
fn request_seat(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    player_name: String,
) -> Result<SeatIdentity, ServerError> {
    Ok(match request_account(state, headers)? {
        Some(player) => (
            player.name.clone(),
            Some(player.id),
            Some(crate::accounts::player_kind(&player)),
        ),
        None => (player_name, None, None),
    })
}

/// New rooms wait while a deploy is pending.
fn check_accepting_rooms(state: &AppState) -> Result<(), ServerError> {
    if state.persistence.gate().is_paused() {
        return Err(ServerError::Updating);
    }
    if state.persistence.is_draining() {
        return Err(ServerError::Draining);
    }
    Ok(())
}

async fn note_kind(
    state: &AppState,
    code: &str,
    account_id: Option<uuid::Uuid>,
    kind: Option<game_accounts::AccountKind>,
) {
    if let (Some(id), Some(kind), Some(room)) = (account_id, kind, state.lobby.get_room(code)) {
        room.lock().await.note_account_kind(id, kind);
    }
}

// --- REST Handlers (public for integration tests) ---

pub async fn create_room(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(req): Json<CreateRoomRequest>,
) -> Result<Json<CreateRoomResponse>, ServerError> {
    check_accepting_rooms(&state)?;
    let (name, account_id, kind) = request_seat(&state, &headers, req.player_name)?;
    let (genetic_games, genetic_gen) = {
        let g = state.genetic.lock().await;
        (g.total_games_trained, g.generation)
    };
    let (code, token, player_index) = state.lobby.create_room_as(
        name,
        account_id,
        req.num_players,
        req.rules,
        genetic_games,
        genetic_gen,
    )?;
    note_kind(&state, &code, account_id, kind).await;

    Ok(Json(CreateRoomResponse {
        room_code: code,
        session_token: token.map(|t| t.to_string()),
        player_index,
    }))
}

pub async fn room_info(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> Result<Json<RoomInfoResponse>, ServerError> {
    let room_ref = state
        .lobby
        .get_room(&code)
        .ok_or(ServerError::RoomNotFound)?;

    let room = room_ref.lock().await;
    let players_joined = room
        .players
        .iter()
        .filter(|p| p.slot_type != messages::PlayerSlotType::Empty)
        .count();

    let phase = match room.phase {
        room::RoomPhase::Lobby => "lobby",
        room::RoomPhase::InGame => "in_game",
        room::RoomPhase::GameOver => "game_over",
    };

    Ok(Json(RoomInfoResponse {
        room_code: room.code.clone(),
        num_players: room.num_players,
        rules: room.rules_name.clone(),
        players_joined,
        phase: phase.to_string(),
        matchmade: room.matchmaking.is_some(),
    }))
}

pub async fn join_room(
    State(state): State<AppState>,
    Path(code): Path<String>,
    headers: axum::http::HeaderMap,
    Json(req): Json<JoinRoomRequest>,
) -> Result<Json<JoinRoomResponse>, ServerError> {
    let (name, account_id, kind) = request_seat(&state, &headers, req.player_name)?;
    let (token, player_index) = state.lobby.join_room_as(&code, name, account_id).await?;
    note_kind(&state, &code, account_id, kind).await;

    Ok(Json(JoinRoomResponse {
        session_token: token.map(|t| t.to_string()),
        player_index,
    }))
}

/// Seats a new party room starts with; it grows as more players join.
const PARTY_NUM_PLAYERS: usize = 2;

/// `POST /api/party/{party_id}`: open a party link. The first caller hosts a
/// new room with the default settings; later callers join it.
pub async fn open_party(
    State(state): State<AppState>,
    Path(party_id): Path<String>,
    Visitor(ip): Visitor,
    headers: axum::http::HeaderMap,
    Json(req): Json<JoinRoomRequest>,
) -> Result<Json<PartyResponse>, ServerError> {
    let party_id: uuid::Uuid = party_id
        .parse()
        .map_err(|_| ServerError::PartyLinkInvalid)?;
    let (name, account_id, kind) = request_seat(&state, &headers, req.player_name)?;
    let (genetic_games, genetic_gen) = {
        let g = state.genetic.lock().await;
        (g.total_games_trained, g.generation)
    };
    let create = || {
        check_accepting_rooms(&state)?;
        // The middleware counts every open as a join; a new room also counts
        // against the creation limit.
        if !state
            .rate_limiter
            .check(ip, "room_create", &rate_limit::limits::ROOM_CREATION)
        {
            return Err(ServerError::RateLimited);
        }
        state.lobby.create_room_as(
            name.clone(),
            account_id,
            PARTY_NUM_PLAYERS,
            None,
            genetic_games,
            genetic_gen,
        )
    };
    let ((room_code, token, player_index), created) = state
        .lobby
        .open_party(party_id, name.clone(), account_id, create)
        .await?;
    note_kind(&state, &room_code, account_id, kind).await;

    Ok(Json(PartyResponse {
        room_code,
        created,
        seat: JoinRoomResponse {
            session_token: token.map(|t| t.to_string()),
            player_index,
        },
    }))
}

/// `GET /api/me/rooms`: the caller's active rooms, for a "Resume game" banner.
/// Only available with shared accounts enabled.
pub async fn my_rooms(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Vec<lobby::MyRoom>>, ServerError> {
    if state.persistence.accounts().is_none() {
        return Err(ServerError::RoomNotFound);
    }
    let player = request_account(&state, &headers)?.ok_or(ServerError::Unauthorized)?;
    let rooms = state
        .lobby
        .rooms_for_account(player.id)
        .await
        .into_iter()
        .map(|(room_code, player_index, phase)| lobby::MyRoom {
            room_code,
            player_index,
            phase: match phase {
                room::RoomPhase::Lobby => "lobby",
                room::RoomPhase::InGame => "in_game",
                room::RoomPhase::GameOver => "game_over",
            }
            .to_string(),
        })
        .collect();
    Ok(Json(rooms))
}

/// Lightweight session validation endpoint.
/// Returns 200 if the session token is valid for the given room, 401 otherwise.
/// Used by clients to check session validity before attempting WebSocket reconnection.
pub async fn validate_session(
    State(state): State<AppState>,
    Path(code): Path<String>,
    axum::extract::Query(query): axum::extract::Query<lobby::ValidateSessionQuery>,
) -> Result<Json<serde_json::Value>, ServerError> {
    let token = query.token.as_deref().ok_or(ServerError::Unauthorized)?;

    let (room_code, _player_index) = state
        .lobby
        .get_session(token)
        .ok_or(ServerError::Unauthorized)?;

    if room_code != code {
        return Err(ServerError::Unauthorized);
    }

    // Treat a missing room as an invalid session for this endpoint so the
    // response matches the documented 401-only contract for failed validation.
    state
        .lobby
        .get_room(&code)
        .ok_or(ServerError::Unauthorized)?;

    Ok(Json(serde_json::json!({ "valid": true })))
}

/// Serve a finished game's replay bundle (JSON). Returns 404 while the game is
/// still in progress: full histories are only available after a game ends.
///
/// When any human seat was bound to a shared account, the caller must send
/// `Authorization: Bearer <game token>` for one of those accounts; anyone
/// else gets 404 so the replay's existence is not revealed. Games whose
/// human seats were all anonymous stay open, but without anyone's name: nobody
/// can prove to have played, and their `local_ref` was once in public lists.
pub async fn get_replay_bundle(
    State(state): State<AppState>,
    Path(local_ref): Path<uuid::Uuid>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ServerError> {
    let seated = state
        .persistence
        .human_seat_accounts(local_ref)
        .await
        .map_err(|e| ServerError::InternalError(e.to_string()))?;
    if seated.is_empty() {
        let failed = |e: String| ServerError::InternalError(e);
        let game = state.persistence.finished_game(local_ref).await;
        let game = game
            .map_err(|e| failed(e.to_string()))?
            .ok_or(ServerError::GameNotFound)?;
        let copy = tokio::task::spawn_blocking(move || {
            shared::build_nameless(&game).map(|copy| Json(copy).into_response())
        });
        return copy
            .await
            .map_err(|e| failed(e.to_string()))?
            .ok_or(ServerError::GameNotFound);
    } else {
        let caller = match state.persistence.accounts() {
            Some(accounts) => accounts.known_caller(&headers)?,
            None => None,
        };
        if !caller.is_some_and(|p| seated.contains(&p.id)) {
            return Err(ServerError::GameNotFound);
        }
    }
    match state.persistence.load_replay_bundle(local_ref).await {
        Ok(Some(json)) => Ok((
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            json,
        )
            .into_response()),
        Ok(None) => Err(ServerError::GameNotFound),
        Err(e) => Err(ServerError::InternalError(e.to_string())),
    }
}

pub async fn genetic_status(State(state): State<AppState>) -> Json<genetic::TrainingStatus> {
    let s = state.genetic.lock().await;
    Json(s.status())
}

// --- Rate Limit Middleware ---

pub async fn rate_limit_middleware(
    Visitor(ip): Visitor,
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    let (resource, config) = match (req.uri().path(), req.method()) {
        (p, &axum::http::Method::POST) if p.starts_with("/api/rooms") && !p.contains("/join") => {
            ("room_create", &rate_limit::limits::ROOM_CREATION)
        }
        (p, &axum::http::Method::POST) if p.contains("/join") || p.starts_with("/api/party/") => {
            ("room_join", &rate_limit::limits::ROOM_JOIN)
        }
        (p, &axum::http::Method::POST) if p.starts_with("/api/genetic/") => {
            ("genetic", &rate_limit::limits::GENETIC_API)
        }
        _ => return next.run(req).await,
    };

    if !state.rate_limiter.check(ip, resource, config) {
        return error::ServerError::RateLimited.into_response();
    }

    next.run(req).await
}
