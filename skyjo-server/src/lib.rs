pub mod accounts;
pub mod admin;
pub mod auth;
pub mod bot_names;
pub mod error;
pub mod features;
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
pub mod strategies;
pub mod visitor;
pub mod ws;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, get_service, post};
use serde::Serialize;
use tower_http::compression::CompressionLayer;

pub use auth::middleware::require_moderator_middleware;
pub use genetic::routes::genetic_status;

use error::ServerError;
use genetic::GeneticTrainingState;
use lobby::{
    CreateRoomRequest, CreateRoomResponse, JoinRoomRequest, JoinRoomResponse, Lobby, PartyResponse,
    RoomInfoResponse,
};
use persistence::Persistence;
use skyjo_core::genetic_nn;
use visitor::Visitor;

pub struct AppStateInner {
    pub lobby: Lobby,
    pub genetic: Arc<Mutex<GeneticTrainingState>>,
    pub persistence: Persistence,
    pub rate_limiter: Arc<crate::rate_limit::RateLimiter>,
    pub jwt_secret: String,
    pub features: features::Features,
}

pub type AppState = Arc<AppStateInner>;

/// The whole site: the API, and the pages when `static_dir` has them.
pub fn build_app(app_state: AppState, static_dir: Option<PathBuf>) -> Router {
    let features = app_state.features;

    // API routes
    let api_routes = Router::new()
        .route("/health", get(health))
        .route("/rooms", post(create_room))
        .route("/rooms/{code}", get(room_info))
        .route("/rooms/{code}/join", post(join_room))
        .route("/rooms/{code}/validate-session", get(validate_session))
        .route("/rooms/{code}/ws", get(ws::ws_upgrade))
        .route("/party/{party_id}", post(open_party))
        .route("/me/rooms", get(my_rooms))
        .route("/matchmaking/config", get(matchmaking::config_handler))
        .route("/games", get(leaderboard::list_games))
        .route("/games/{id}", get(leaderboard::get_game_detail))
        .route("/games/{id}/replay", get(leaderboard::get_game_replay))
        .route("/replays/{local_ref}", get(get_replay_bundle))
        .merge(shared::routes())
        .route(
            "/history/local",
            post(local_history::submit_local_game).layer(axum::extract::DefaultBodyLimit::max(
                local_history::MAX_BODY_BYTES,
            )),
        )
        .merge(genetic::routes::routes(&app_state, features))
        .route("/features", get(features::features).with_state(features))
        .merge(auth::routes::routes(&app_state, features));

    // Build the app — optionally serve static files for single-binary mode
    if let Some(ref static_dir) = static_dir {
        use tower_http::services::{ServeDir, ServeFile};
        let index_path = static_dir.join("index.html");
        let static_service =
            ServeDir::new(static_dir).not_found_service(ServeFile::new(&index_path));
        // Party links are shared in messages: answer 200 (the fallback is a 404)
        // so link previews work, and never serve a stale build.
        let party_page = get_service(ServeFile::new(&index_path)).layer(
            axum::middleware::map_response(|mut response: Response| async {
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
                response
            }),
        );

        let shared_page = shared::page(ServeFile::new(&index_path));

        let site = Router::new()
            .nest("/api", api_routes)
            .route_service("/party/{party_id}", party_page)
            .route("/shared/{token}", shared_page)
            .fallback_service(static_service)
            .layer(axum::middleware::from_fn_with_state(
                app_state.clone(),
                rate_limit_middleware,
            ))
            .layer(CompressionLayer::new())
            .with_state(app_state.clone());
        Router::new()
            .fallback_service(site)
            .layer(axum::middleware::map_request(remove_base_path))
    } else {
        Router::new()
            .nest("/api", api_routes)
            .layer(axum::middleware::from_fn_with_state(
                app_state.clone(),
                rate_limit_middleware,
            ))
            .layer(CompressionLayer::new())
            .with_state(app_state.clone())
    }
}

/// Spawn room cleanup + periodic snapshot task
pub fn spawn_maintenance(app_state: &AppState) {
    let cleanup_state = app_state.clone();
    let cleanup_persistence = app_state.persistence.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        loop {
            interval.tick().await;
            // Reap clocks pause with the store; release credits the interval.
            if cleanup_persistence.gate().is_paused() {
                continue;
            }
            let abandoned_game_ids = cleanup_state.lobby.cleanup_stale_rooms(
                Duration::from_secs(300), // 5 min after game over
                Duration::from_secs(600), // 10 min after all disconnect
            );

            // Mark abandoned in-progress games
            for game_id in abandoned_game_ids {
                if let Err(e) = cleanup_persistence
                    .update_game_state(game_id, "abandoned")
                    .await
                {
                    tracing::error!(game_id = %game_id, "Failed to mark abandoned game: {e}");
                }
                if let Err(e) = cleanup_persistence
                    .set_game_room_status(game_id, "abandoned")
                    .await
                {
                    tracing::error!(game_id = %game_id, "Failed to mark game log abandoned: {e}");
                }
                if let Some(accounts) = cleanup_persistence.accounts() {
                    cleanup_persistence.report_abandoned_history(game_id).await;
                    accounts.abandon(game_id).await;
                }
            }

            // Clean up stale rate limiter entries
            cleanup_state.rate_limiter.cleanup(Duration::from_secs(300));

            // Periodic snapshot of active in-game rooms
            for entry in cleanup_state.lobby.rooms.iter() {
                let code = entry.key().clone();
                // Capture snapshot while holding the lock, then drop before awaiting
                let snapshot = if let Ok(room) = entry.value().try_lock()
                    && room.phase == room::RoomPhase::InGame
                {
                    Some(room.to_snapshot())
                } else {
                    None
                };
                if let Some(snapshot) = snapshot
                    && let Err(e) = cleanup_persistence.save_room_snapshot(&snapshot).await
                {
                    tracing::warn!(room = %code, "Failed to save snapshot: {e}");
                }
            }
        }
    });
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    database: &'static str,
}

async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let db_ok = sqlx::query("SELECT 1")
        .execute(state.persistence.pool())
        .await
        .is_ok();

    Json(HealthResponse {
        status: if db_ok { "ok" } else { "degraded" },
        database: if db_ok { "ok" } else { "error" },
    })
}

/// The shared host's proxy removes `/skyjo`. Without it the pages, which are
/// built for that path, still ask for it.
async fn remove_base_path(mut request: axum::extract::Request) -> axum::extract::Request {
    let uri = request.uri();
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    if let Some(rest) = path.strip_prefix("/skyjo")
        && rest.starts_with('/')
        && let Ok(rest) = rest.parse()
    {
        *request.uri_mut() = rest;
    }
    request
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
    let (code, token, player_index) = state.lobby.create_room_as(
        name,
        account_id,
        req.num_players,
        req.rules,
        genetic_nn::NETWORK_GAMES_TRAINED,
        genetic_nn::NETWORK_GENERATION,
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
            genetic_nn::NETWORK_GAMES_TRAINED,
            genetic_nn::NETWORK_GENERATION,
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
        .game_seats(local_ref)
        .await
        .map_err(|e| ServerError::InternalError(e.to_string()))?;
    let own_seat = if accounts::human_accounts(&seated).is_empty() {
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
        let id = caller.ok_or(ServerError::GameNotFound)?.id;
        seated
            .iter()
            .find(|s| accounts::is_human(s) && s.account_id == Some(id))
            .ok_or(ServerError::GameNotFound)?
            .seat
            .to_string()
    };
    match state.persistence.load_replay_bundle(local_ref).await {
        Ok(Some(json)) => Ok((
            [
                ("content-type", "application/json"),
                ("x-skyjo-seat", own_seat.as_str()),
            ],
            json,
        )
            .into_response()),
        Ok(None) => Err(ServerError::GameNotFound),
        Err(e) => Err(ServerError::InternalError(e.to_string())),
    }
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
