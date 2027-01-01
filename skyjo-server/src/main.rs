use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{ConnectInfo, Extension, Path, Query, State, WebSocketUpgrade};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{delete, get, get_service, patch, post};
use clap::Parser;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tower_http::compression::CompressionLayer;

use skyjo_server::auth::{self, AuthUser, PermissionLevel};
use skyjo_server::error::ServerError;
use skyjo_server::features::{self, Features};
use skyjo_server::genetic::{self, GeneticTrainingState};
use skyjo_server::lobby::Lobby;
use skyjo_server::messages::ServerMessage;
use skyjo_server::persistence::Persistence;
use skyjo_server::room::RoomPhase;
use skyjo_server::visitor::Visitor;
use skyjo_server::ws;
use skyjo_server::{AppState, AppStateInner};

#[derive(Parser)]
#[command(name = "skyjo-server")]
struct Args {
    /// Port to listen on.
    #[arg(long, default_value = "8080")]
    port: u16,

    /// Directory containing static frontend files (for single-binary mode).
    #[arg(long)]
    static_dir: Option<PathBuf>,

    /// Path to the genetic model file.
    #[arg(long)]
    genetic_model_path: Option<PathBuf>,

    /// Directory for persistent data (genetic model files)
    #[arg(long, env = "SKYJO_DATA_DIR", default_value = "./data")]
    data_dir: PathBuf,

    /// PostgreSQL connection URL
    #[arg(long, env = "DATABASE_URL")]
    database_url: String,

    /// JWT signing secret
    #[arg(long, env = "SKYJO_JWT_SECRET")]
    jwt_secret: Option<String>,

    /// Container-local admin listener (quiesce/release for gated deploys).
    /// Never publish this port; `game-admin` reaches it via `docker exec`.
    #[arg(long, env = "SKYJO_ADMIN_ADDR", default_value = "127.0.0.1:9090")]
    admin_addr: SocketAddr,

    #[command(flatten)]
    features: Features,
}

#[tokio::main]
async fn main() {
    // Initialize tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "skyjo_server=info,tower_http=info".parse().unwrap()),
        )
        .init();

    let args = Args::parse();

    // Ensure data directory exists
    std::fs::create_dir_all(&args.data_dir).expect("Failed to create data directory");

    let genetic_model_path = args
        .genetic_model_path
        .unwrap_or_else(|| args.data_dir.join("genetic_model.json"));

    let features = args.features;
    let genetic_state = Arc::new(Mutex::new(if features.genetic_training {
        GeneticTrainingState::load_or_new(genetic_model_path)
    } else {
        GeneticTrainingState::fixed()
    }));

    // Initialize persistence (PostgreSQL)
    let persistence = Persistence::connect(&args.database_url)
        .await
        .expect("Failed to connect to PostgreSQL database");
    tracing::info!("Connected to PostgreSQL database");

    // Shared accounts (design §8) — entirely inert unless ACCOUNTS_INTERNAL_URL is set.
    match skyjo_server::accounts::AccountsConfig::from_env() {
        Ok(None) => {}
        Ok(Some(config)) => {
            let accounts = skyjo_server::accounts::Accounts::connect(&config, &args.database_url)
                .await
                .expect("Failed to initialize shared accounts");
            persistence.set_accounts(Arc::new(accounts));
            tracing::info!(game = %config.game_id, "Shared accounts enabled");
        }
        Err(e) => panic!("Invalid shared accounts configuration: {e}"),
    }

    // JWT secret — generate one if not provided or empty (warn about it)
    let jwt_secret = args
        .jwt_secret
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let secret = uuid::Uuid::new_v4().to_string();
            tracing::warn!(
                "No SKYJO_JWT_SECRET set — generated ephemeral secret. Sessions will not survive restart."
            );
            secret
        });

    // Check setup status
    match auth::user_count(persistence.pool()).await {
        Ok(0) => tracing::info!("No users found — setup wizard will be required on first access"),
        Ok(n) => tracing::info!("Database has {n} user(s)"),
        Err(e) => tracing::error!("Failed to check user count: {e}"),
    }

    let rate_limiter = Arc::new(skyjo_server::rate_limit::RateLimiter::new());

    let app_state = Arc::new(AppStateInner {
        lobby: Lobby::new(100),
        genetic: genetic_state,
        persistence: persistence.clone(),
        rate_limiter,
        jwt_secret,
        features,
    });

    // Resume in-progress games from their durable action logs first.
    let resumed_rooms = skyjo_server::resume::resume_active_rooms(&app_state).await;
    let mut restored_room_codes: Vec<String> =
        resumed_rooms.iter().map(|(code, _)| code.clone()).collect();
    if !resumed_rooms.is_empty() {
        tracing::info!("Resumed {} in-progress game(s)", resumed_rooms.len());
    }

    // Restore remaining rooms (lobbies) from snapshots (best-effort crash recovery)
    {
        match persistence.load_all_room_snapshots().await {
            Ok(snapshots) => {
                let count = snapshots.len();
                for snapshot in snapshots {
                    let code = snapshot.code.clone();
                    if !restored_room_codes.contains(&code) {
                        let room = skyjo_server::room::Room::from_snapshot(snapshot);
                        app_state.lobby.restore_room(room);
                        tracing::info!(room = %code, "Restored room from snapshot");
                        restored_room_codes.push(code.clone());
                    }
                    // Clean up snapshot after restoration
                    if let Err(e) = persistence.delete_room_snapshot(&code).await {
                        tracing::warn!(room = %code, "Failed to delete snapshot: {e}");
                    }
                }
                if count > 0 {
                    tracing::info!("Processed {count} room snapshot(s) from previous session");
                }
            }
            Err(e) => {
                tracing::warn!("Failed to load room snapshots: {e}");
            }
        }
    }

    // Mark any orphaned in-progress games as abandoned (from previous server crashes).
    // Skip games whose rooms were just restored from snapshots.
    match persistence
        .find_orphaned_in_progress_games(&restored_room_codes)
        .await
    {
        Ok(orphaned) => {
            if !orphaned.is_empty() {
                tracing::info!(
                    "Found {} orphaned in-progress game(s), marking as abandoned",
                    orphaned.len()
                );
                for game_id in orphaned {
                    if let Err(e) = persistence.update_game_state(game_id, "abandoned").await {
                        tracing::error!(game_id = %game_id, "Failed to mark orphaned game as abandoned: {e}");
                    }
                }
            }
        }
        Err(e) => {
            tracing::warn!("Failed to find orphaned in-progress games: {e}");
        }
    }

    // Reconcile the accounts ledger: resumed games keep their open matches,
    // every other unfinished match is abandoned as unrecoverable.
    if let Some(accounts) = persistence.accounts() {
        let mut resumed_ids = Vec::new();
        for (_, room) in &resumed_rooms {
            let mut room = room.lock().await;
            if let Some(id) = room.game_id {
                room.ledger_open = accounts.has_match(id).await;
                resumed_ids.push(id);
            }
        }
        accounts.recover(&resumed_ids).await;
        // Subscribe before the event stream starts so no room request is missed.
        skyjo_server::matchmaking::spawn_listener(app_state.clone());
        accounts.start();
    }

    // Restart timers, bot turns and disconnect checks for resumed games.
    for (_, room) in resumed_rooms {
        skyjo_server::resume::restart_room_tasks(&app_state, room).await;
    }

    // Spawn room cleanup + periodic snapshot task
    let cleanup_state = app_state.clone();
    let cleanup_persistence = persistence.clone();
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
                    && room.phase == skyjo_server::room::RoomPhase::InGame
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

    // Genetic mutation routes (require moderator+ auth)
    let genetic_mutation_routes = Router::new()
        .route("/genetic/train", post(genetic_train))
        .route("/genetic/stop", post(genetic_stop))
        .route("/genetic/reset", post(genetic_reset))
        .route("/genetic/load", post(genetic_load))
        .route("/genetic/saved", post(genetic_save))
        .route("/genetic/saved/import", post(genetic_import))
        .route("/genetic/saved/{name}", delete(genetic_saved_delete))
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            skyjo_server::require_moderator_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            (features.genetic_training, ServerError::TrainingOff),
            features::gone_unless,
        ));
    // Pages from before ask for the newest network, or for a saved one by its name.
    let genetic_saved_model = if features.genetic_training {
        get(genetic_saved_model)
    } else {
        get(genetic_model)
    };

    // Admin routes (require admin auth)
    let admin_routes = Router::new()
        .route("/admin/users", get(admin_list_users))
        .route("/admin/users", post(admin_create_user))
        .route(
            "/admin/users/{id}/permission",
            patch(admin_update_permission),
        )
        .route("/admin/users/{id}", delete(admin_delete_user))
        // Legacy user management retires with shared accounts (§14).
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            skyjo_server::legacy_accounts_gone_middleware,
        ))
        .route("/admin/settings", get(admin_get_settings))
        .route("/admin/settings", patch(admin_update_settings))
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            skyjo_server::require_admin_middleware,
        ));

    // Authenticated user routes
    let user_routes = Router::new()
        .route("/users/me/password", patch(update_my_password))
        .route("/users/me/display-name", patch(update_my_display_name))
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            skyjo_server::require_auth_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            skyjo_server::legacy_accounts_gone_middleware,
        ));

    // Auth routes (public)
    let auth_routes = Router::new()
        .route("/auth/login", post(auth_login))
        .route("/auth/refresh", post(auth_refresh))
        .route("/auth/logout", post(auth_logout))
        .route("/auth/setup-status", get(auth_setup_status))
        .route("/auth/setup", post(auth_setup))
        .route("/auth/register", post(auth_register))
        .route(
            "/auth/me",
            get(auth_me).layer(axum::middleware::from_fn_with_state(
                app_state.clone(),
                skyjo_server::require_auth_middleware,
            )),
        )
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            skyjo_server::legacy_accounts_gone_middleware,
        ));
    let legacy_login = Router::new()
        .merge(admin_routes)
        .merge(user_routes)
        .merge(auth_routes)
        .layer(axum::middleware::from_fn_with_state(
            (features.legacy_login, ServerError::Gone),
            features::gone_unless,
        ));

    // API routes
    let api_routes = Router::new()
        .route("/health", get(health))
        .route("/rooms", post(skyjo_server::create_room))
        .route("/rooms/{code}", get(skyjo_server::room_info))
        .route("/rooms/{code}/join", post(skyjo_server::join_room))
        .route(
            "/rooms/{code}/validate-session",
            get(skyjo_server::validate_session),
        )
        .route("/rooms/{code}/ws", get(ws_upgrade))
        .route("/party/{party_id}", post(skyjo_server::open_party))
        .route("/me/rooms", get(skyjo_server::my_rooms))
        .route(
            "/matchmaking/config",
            get(skyjo_server::matchmaking::config_handler),
        )
        .route("/games", get(skyjo_server::leaderboard::list_games))
        .route(
            "/games/{id}",
            get(skyjo_server::leaderboard::get_game_detail),
        )
        .route(
            "/games/{id}/replay",
            get(skyjo_server::leaderboard::get_game_replay),
        )
        .route("/replays/{local_ref}", get(skyjo_server::get_replay_bundle))
        .merge(skyjo_server::shared::routes())
        .route(
            "/history/local",
            post(skyjo_server::local_history::submit_local_game).layer(
                axum::extract::DefaultBodyLimit::max(skyjo_server::local_history::MAX_BODY_BYTES),
            ),
        )
        .route("/genetic/model", get(genetic_model))
        .route("/genetic/status", get(skyjo_server::genetic_status))
        .route("/genetic/saved", get(genetic_saved_list))
        .route("/genetic/saved/{name}/model", genetic_saved_model)
        .merge(genetic_mutation_routes)
        .route("/features", get(features::features).with_state(features))
        .merge(legacy_login);

    // Build the app — optionally serve static files for single-binary mode
    let app = if let Some(ref static_dir) = args.static_dir {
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

        let shared_page = skyjo_server::shared::page(ServeFile::new(&index_path));

        let site = Router::new()
            .nest("/api", api_routes)
            .route_service("/party/{party_id}", party_page)
            .route("/shared/{token}", shared_page)
            .fallback_service(static_service)
            .layer(axum::middleware::from_fn_with_state(
                app_state.clone(),
                skyjo_server::rate_limit_middleware,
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
                skyjo_server::rate_limit_middleware,
            ))
            .layer(CompressionLayer::new())
            .with_state(app_state.clone())
    };

    let addr = format!("0.0.0.0:{}", args.port);
    tracing::info!("Starting server on {addr}");
    if let Some(ref static_dir) = args.static_dir {
        tracing::info!("Serving static files from {:?}", static_dir);
    } else {
        tracing::info!("Static file serving disabled (use --static-dir to enable)");
    }

    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("Failed to bind");

    match tokio::net::TcpListener::bind(args.admin_addr).await {
        Ok(admin_listener) => {
            if !args.admin_addr.ip().is_loopback() {
                tracing::warn!(
                    "Admin listener {} is not loopback-only; do not expose it",
                    args.admin_addr
                );
            }
            tracing::info!("Admin listener on {}", args.admin_addr);
            let admin_app = skyjo_server::quiesce::admin_router(app_state.clone());
            tokio::spawn(async move {
                if let Err(e) = axum::serve(admin_listener, admin_app).await {
                    tracing::error!("Admin listener failed: {e}");
                }
            });
        }
        Err(e) => tracing::warn!(
            "Failed to bind admin listener on {}: {e}; quiesce is unavailable",
            args.admin_addr
        ),
    }

    // Graceful shutdown: listen for SIGINT (and SIGTERM on Unix)
    let shutdown_lobby = app_state.clone();
    let shutdown_persistence = persistence.clone();
    let shutdown_signal = async move {
        #[cfg(unix)]
        {
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("Failed to install SIGTERM handler");

            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    tracing::info!("Received SIGINT");
                }
                _ = sigterm.recv() => {
                    tracing::info!("Received SIGTERM");
                }
            }
        }

        #[cfg(not(unix))]
        {
            tokio::signal::ctrl_c()
                .await
                .expect("Failed to install Ctrl+C handler");
            tracing::info!("Received SIGINT");
        }

        tracing::info!("Shutdown signal received, notifying clients and snapshotting rooms...");

        // Broadcast ServerShutdown to all connected clients & snapshot rooms
        let mut snapshot_count = 0u32;
        for entry in shutdown_lobby.lobby.rooms.iter() {
            let code = entry.key().clone();
            let room = entry.value().lock().await;

            // Notify all connected players
            for (i, slot) in room.players.iter().enumerate() {
                if slot.connected {
                    let _ = room.broadcast_tx.send((i, ServerMessage::ServerShutdown));
                }
            }

            // Snapshot rooms that have active players or are in-game
            let has_connected = room.players.iter().any(|p| p.connected);
            let snapshot = if room.phase != RoomPhase::Lobby || has_connected {
                Some(room.to_snapshot())
            } else {
                None
            };

            drop(room);

            if let Some(snapshot) = snapshot {
                match shutdown_persistence.save_room_snapshot(&snapshot).await {
                    Ok(()) => {
                        snapshot_count += 1;
                    }
                    Err(err) => {
                        tracing::warn!(
                            "Failed to persist snapshot for room {} during shutdown: {}",
                            code,
                            err
                        );
                    }
                }
            }
        }
        tracing::info!("Snapshotted {snapshot_count} room(s).");

        // Close every socket with 1012 (Service Restart), then give the
        // socket tasks a short grace period to flush their close frames.
        // Upgraded websockets aren't tracked by axum's graceful shutdown.
        shutdown_lobby.lobby.shutdown.send_replace(true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while shutdown_lobby.lobby.shutdown.receiver_count() > 0
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Mark the clean stop so the next boot credits the downtime (§8.4).
        if let Some(accounts) = shutdown_persistence.accounts() {
            accounts.record_shutdown().await;
        }
        tracing::info!(
            open_sockets = shutdown_lobby.lobby.shutdown.receiver_count(),
            "Shutdown complete."
        );
    };

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal)
    .await
    .expect("Server error");
}

// --- REST Handlers ---

#[derive(Deserialize)]
struct WsQuery {
    /// Room session token. Optional only when accounts are enabled: account
    /// seats authenticate with a first-frame `Hello` instead.
    #[serde(default)]
    token: Option<String>,
    /// Wire format preference: "json" (default) or "msgpack"
    #[serde(default)]
    format: Option<String>,
    /// Optional JWT access token for associating the connection with an authenticated user.
    #[serde(default)]
    access_token: Option<String>,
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

async fn ws_upgrade(
    State(state): State<AppState>,
    Path(code): Path<String>,
    Query(query): Query<WsQuery>,
    Visitor(ip): Visitor,
    ws: WebSocketUpgrade,
) -> Result<Response, ServerError> {
    let client_ip = ip.to_string();
    let Some(token) = query.token.as_deref() else {
        return ws_upgrade_hello(state, code, query, client_ip, ws).await;
    };
    // Authenticate session token
    let (room_code, player_index) = state
        .lobby
        .get_session(token)
        .ok_or(ServerError::Unauthorized)?;

    if room_code != code {
        return Err(ServerError::Unauthorized);
    }

    let room = state
        .lobby
        .get_room(&code)
        .ok_or(ServerError::RoomNotFound)?;

    // Check IP ban
    {
        let room_guard = room.lock().await;
        if room_guard.is_ip_banned(&client_ip) {
            return Err(ServerError::Banned);
        }
    }

    let initial_format = wire_format(&query);

    // Optionally extract authenticated user_id from JWT access token
    let user_id = query
        .access_token
        .as_deref()
        .and_then(|token| skyjo_server::auth::validate_access_token(token, &state.jwt_secret).ok())
        .map(|auth_user| auth_user.id);

    Ok(ws.on_upgrade(move |socket| async move {
        ws::handle_ws(
            socket,
            state,
            room,
            room_code,
            player_index,
            client_ip,
            initial_format,
            user_id,
            None,
        )
        .await;
    }))
}

fn wire_format(query: &WsQuery) -> skyjo_server::messages::WireFormat {
    match query.format.as_deref() {
        Some("msgpack" | "messagepack") => skyjo_server::messages::WireFormat::MessagePack,
        _ => skyjo_server::messages::WireFormat::Json,
    }
}

/// Accounts WebSocket admission (design §8.2): upgrade without a room token,
/// then require `{"type":"Hello","token":...}` as the first frame within 5 s.
async fn ws_upgrade_hello(
    state: AppState,
    code: String,
    query: WsQuery,
    client_ip: String,
    ws: WebSocketUpgrade,
) -> Result<Response, ServerError> {
    let Some(accounts) = state.persistence.accounts().cloned() else {
        // Accounts disabled: same rejection as a missing required query field.
        return Ok((
            StatusCode::BAD_REQUEST,
            "Failed to deserialize query string: missing field `token`",
        )
            .into_response());
    };
    let room = state
        .lobby
        .get_room(&code)
        .ok_or(ServerError::RoomNotFound)?;
    if room.lock().await.is_ip_banned(&client_ip) {
        return Err(ServerError::Banned);
    }
    let initial_format = wire_format(&query);

    Ok(ws.on_upgrade(move |mut socket| async move {
        use axum::extract::ws::{CloseFrame, Message};
        let first_frame = async {
            loop {
                match socket.recv().await {
                    Some(Ok(Message::Text(text))) => return Some(text.to_string()),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => return None,
                }
            }
        };
        let admitted = skyjo_server::accounts::admit_hello(&accounts, &room, first_frame).await;
        let (seat, player) = match admitted {
            Ok(admitted) => admitted,
            Err(e) => {
                tracing::info!(room = %code, "Accounts Hello rejected: {e}");
                let (code, reason) = if e == ServerError::AccountsUnreachable {
                    (ws::WS_CLOSE_TRY_AGAIN, "Accounts is reconnecting")
                } else {
                    (game_accounts::auth::REVOKED_CLOSE_CODE, "Unauthorized")
                };
                let _ = socket
                    .send(Message::Close(Some(CloseFrame {
                        code,
                        reason: reason.into(),
                    })))
                    .await;
                return;
            }
        };
        room.lock()
            .await
            .note_account_kind(player.id, skyjo_server::accounts::player_kind(&player));
        let welcome = skyjo_server::messages::ServerMessage::Welcome { seat };
        if let Ok(text) = serde_json::to_string(&welcome)
            && socket.send(Message::Text(text.into())).await.is_err()
        {
            return;
        }
        ws::handle_ws(
            socket,
            state,
            room,
            code,
            seat,
            client_ip,
            initial_format,
            None,
            Some(player),
        )
        .await;
    }))
}

// --- Genetic API handlers ---

async fn genetic_model(State(state): State<AppState>) -> Json<genetic::GeneticModelData> {
    let s = state.genetic.lock().await;
    Json(s.model_data())
}

#[derive(Deserialize)]
#[serde(tag = "mode")]
enum TrainRequest {
    #[serde(rename = "generations")]
    ForGenerations {
        generations: usize,
        #[serde(default)]
        unlimited: bool,
    },
    #[serde(rename = "until_generation")]
    UntilGeneration {
        target_generation: usize,
        #[serde(default)]
        unlimited: bool,
    },
    #[serde(rename = "until_fitness")]
    UntilFitness {
        target_fitness: f64,
        max_generations: Option<usize>,
        #[serde(default)]
        unlimited: bool,
    },
}

async fn genetic_train(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Visitor(ip): Visitor,
    Json(req): Json<TrainRequest>,
) -> Result<Json<genetic::TrainingStatus>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    if s.is_training {
        return Ok(Json(s.status()));
    }

    // Only allow unlimited training from localhost
    let is_local = addr.ip().is_loopback() && ip.is_loopback();

    let (generations, mode, target_fitness) = match req {
        TrainRequest::ForGenerations {
            generations,
            unlimited,
        } => {
            let gens = if unlimited && is_local {
                generations.min(10_000_000)
            } else {
                generations.min(50_000)
            };
            (gens, "generations".to_string(), 0.0)
        }
        TrainRequest::UntilGeneration {
            target_generation,
            unlimited,
        } => {
            let current = s.generation;
            if target_generation <= current {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Target generation {target_generation} must be greater than current generation {current}"
                    ),
                ));
            }
            let gens = if unlimited && is_local {
                (target_generation - current).min(10_000_000)
            } else {
                (target_generation - current).min(50_000)
            };
            (gens, "until_generation".to_string(), 0.0)
        }
        TrainRequest::UntilFitness {
            target_fitness,
            max_generations,
            unlimited,
        } => {
            let allow_unlimited = unlimited && is_local;
            let default_cap = if allow_unlimited { 10_000_000 } else { 50_000 };
            let max_cap = if allow_unlimited { 10_000_000 } else { 50_000 };
            let cap = max_generations.unwrap_or(default_cap).min(max_cap);
            (cap, "until_fitness".to_string(), target_fitness)
        }
    };

    s.is_training = true;
    s.training_start_generation = s.generation;
    s.training_target_generation = s.generation.saturating_add(generations);
    s.training_mode = mode;
    s.training_target_fitness = target_fitness;
    s.training_start_fitness = if s.best_fitness.is_finite() {
        s.best_fitness
    } else {
        0.0
    };
    s.training_started_at = Some(std::time::Instant::now());
    s.training_last_gen_elapsed_ms = 0;
    let status = s.status();
    drop(s);

    let genetic = state.genetic.clone();
    tokio::spawn(async move {
        genetic::train_generations(genetic, generations).await;
    });

    Ok(Json(status))
}

async fn genetic_stop(State(state): State<AppState>) -> Json<genetic::TrainingStatus> {
    let mut s = state.genetic.lock().await;
    if s.is_training {
        s.is_training = false;
        // training_started_at is cleared by the training loop when it detects is_training=false
    }
    Json(s.status())
}

async fn genetic_reset(
    State(state): State<AppState>,
) -> Result<Json<genetic::TrainingStatus>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    if s.is_training {
        return Err((
            StatusCode::CONFLICT,
            "Cannot reset while training is in progress. Stop training first.".to_string(),
        ));
    }
    s.reset();
    Ok(Json(s.status()))
}

async fn genetic_load(
    State(state): State<AppState>,
    Json(req): Json<SaveRequest>,
) -> Result<Json<genetic::TrainingStatus>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    if s.is_training {
        return Err((
            StatusCode::CONFLICT,
            "Cannot load while training is in progress. Stop training first.".to_string(),
        ));
    }
    let name = req
        .name
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?;
    s.load_saved(&name)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(s.status()))
}

async fn genetic_saved_list(
    State(state): State<AppState>,
) -> Json<Vec<genetic::SavedGenerationInfo>> {
    let s = state.genetic.lock().await;
    Json(s.list_saved_generations())
}

#[derive(Deserialize)]
struct SaveRequest {
    name: Option<String>,
}

async fn genetic_save(
    State(state): State<AppState>,
    Json(req): Json<SaveRequest>,
) -> Result<Json<genetic::SavedGenerationInfo>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    s.save_generation(req.name)
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))
}

async fn genetic_saved_delete(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    s.delete_saved_generation(&name)
        .map(|()| Json(serde_json::json!({ "deleted": name })))
        .map_err(|e| (StatusCode::NOT_FOUND, e))
}

#[derive(Deserialize)]
struct ImportRequest {
    name: String,
    genome: Vec<f32>,
    generation: Option<usize>,
    total_games_trained: Option<usize>,
    best_fitness: Option<f64>,
    lineage_hash: Option<String>,
    architecture_version: Option<u32>,
}

async fn genetic_import(
    State(state): State<AppState>,
    Json(req): Json<ImportRequest>,
) -> Result<Json<genetic::SavedGenerationInfo>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    s.import_generation(
        req.name,
        req.genome,
        req.generation.unwrap_or(0),
        req.total_games_trained.unwrap_or(0),
        req.best_fitness.unwrap_or(0.0),
        req.lineage_hash,
        req.architecture_version,
    )
    .map(Json)
    .map_err(|e| (StatusCode::BAD_REQUEST, e))
}

async fn genetic_saved_model(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<genetic::GeneticModelData>, (StatusCode, String)> {
    let s = state.genetic.lock().await;
    s.get_saved_generation_model(&name)
        .map(Json)
        .map_err(|e| (StatusCode::NOT_FOUND, e))
}

// --- Auth Handlers ---

#[derive(Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

#[derive(Serialize)]
struct LoginResponse {
    access_token: String,
    user: UserInfo,
}

#[derive(Serialize)]
struct UserInfo {
    id: String,
    username: String,
    display_name: String,
    permission: PermissionLevel,
}

impl From<&auth::User> for UserInfo {
    fn from(u: &auth::User) -> Self {
        Self {
            id: u.id.to_string(),
            username: u.username.clone(),
            display_name: u.display_name.clone(),
            permission: u.permission_level,
        }
    }
}

/// Build a Set-Cookie value for the refresh token.
/// Omits `Secure` flag when not behind HTTPS to support plain HTTP dev/docker setups.
fn refresh_cookie(token: &str, max_age_secs: i64, secure: bool) -> String {
    let secure_flag = if secure { " Secure;" } else { "" };
    format!(
        "refresh_token={token}; HttpOnly;{secure_flag} SameSite=Strict; Path=/api/auth; Max-Age={max_age_secs}"
    )
}

fn clear_refresh_cookie(secure: bool) -> String {
    let secure_flag = if secure { " Secure;" } else { "" };
    format!("refresh_token=; HttpOnly;{secure_flag} SameSite=Strict; Path=/api/auth; Max-Age=0")
}

/// Check if the request was forwarded over HTTPS.
fn is_secure_request(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|proto| proto.eq_ignore_ascii_case("https"))
}

async fn auth_login(
    State(state): State<AppState>,
    req_headers: axum::http::HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Result<Response, ServerError> {
    let user = auth::find_user_by_username(state.persistence.pool(), &req.username)
        .await?
        .ok_or(ServerError::Unauthorized)?;

    if !auth::verify_password(&req.password, &user.password_hash)? {
        return Err(ServerError::Unauthorized);
    }

    let access_token = auth::create_access_token(&user, &state.jwt_secret)?;

    // Create refresh token
    let refresh_token = auth::generate_refresh_token();
    let token_hash = auth::hash_refresh_token(&refresh_token);
    let expires_at = auth::refresh_token_expiry();
    auth::store_refresh_token(state.persistence.pool(), user.id, &token_hash, expires_at).await?;

    let body = LoginResponse {
        access_token,
        user: UserInfo::from(&user),
    };

    let secure = is_secure_request(&req_headers);
    let mut response = Json(body).into_response();
    let cookie = refresh_cookie(&refresh_token, 7 * 24 * 60 * 60, secure);
    response
        .headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    Ok(response)
}

async fn auth_refresh(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ServerError> {
    // Extract refresh token from cookie
    let cookie_header = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let refresh_token = cookie_header
        .split(';')
        .filter_map(|c| {
            let c = c.trim();
            c.strip_prefix("refresh_token=")
        })
        .next()
        .ok_or(ServerError::Unauthorized)?;

    let token_hash = auth::hash_refresh_token(refresh_token);

    let user_id = auth::validate_refresh_token(state.persistence.pool(), &token_hash)
        .await?
        .ok_or(ServerError::Unauthorized)?;

    // Revoke old refresh token
    auth::revoke_refresh_token(state.persistence.pool(), &token_hash).await?;

    let user = auth::find_user_by_id(state.persistence.pool(), user_id)
        .await?
        .ok_or(ServerError::Unauthorized)?;

    let access_token = auth::create_access_token(&user, &state.jwt_secret)?;

    // Issue new refresh token (rotation)
    let new_refresh_token = auth::generate_refresh_token();
    let new_token_hash = auth::hash_refresh_token(&new_refresh_token);
    let expires_at = auth::refresh_token_expiry();
    auth::store_refresh_token(
        state.persistence.pool(),
        user.id,
        &new_token_hash,
        expires_at,
    )
    .await?;

    let body = LoginResponse {
        access_token,
        user: UserInfo::from(&user),
    };

    let mut response = Json(body).into_response();
    let secure = is_secure_request(&headers);
    let cookie = refresh_cookie(&new_refresh_token, 7 * 24 * 60 * 60, secure);
    response
        .headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    Ok(response)
}

async fn auth_logout(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ServerError> {
    let cookie_header = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if let Some(refresh_token) = cookie_header
        .split(';')
        .filter_map(|c| {
            let c = c.trim();
            c.strip_prefix("refresh_token=")
        })
        .next()
    {
        let token_hash = auth::hash_refresh_token(refresh_token);
        auth::revoke_refresh_token(state.persistence.pool(), &token_hash).await?;
    }

    let secure = is_secure_request(&headers);
    let mut response = Json(serde_json::json!({"ok": true})).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&clear_refresh_cookie(secure)).unwrap(),
    );
    Ok(response)
}

async fn auth_me(Extension(user): Extension<AuthUser>) -> Json<UserInfo> {
    Json(UserInfo {
        id: user.id.to_string(),
        username: user.username,
        display_name: user.display_name,
        permission: user.permission,
    })
}

// --- Setup Handlers ---

#[derive(Serialize)]
struct SetupStatus {
    needs_setup: bool,
    registration_enabled: bool,
}

async fn auth_setup_status(
    State(state): State<AppState>,
) -> Result<Json<SetupStatus>, ServerError> {
    let count = auth::user_count(state.persistence.pool()).await?;
    let reg = auth::get_app_setting(state.persistence.pool(), "registration_enabled")
        .await?
        .unwrap_or_else(|| "false".to_string());
    Ok(Json(SetupStatus {
        needs_setup: count == 0,
        registration_enabled: reg == "true",
    }))
}

#[derive(Deserialize)]
struct SetupRequest {
    username: String,
    password: String,
    confirm_password: String,
    display_name: Option<String>,
}

async fn auth_setup(
    State(state): State<AppState>,
    req_headers: axum::http::HeaderMap,
    Json(req): Json<SetupRequest>,
) -> Result<Response, ServerError> {
    // Only allow setup when no users exist
    let count = auth::user_count(state.persistence.pool()).await?;
    if count > 0 {
        return Err(ServerError::InvalidAction(
            "Setup already completed — an admin account exists".to_string(),
        ));
    }

    let username = req.username.trim().to_string();
    if username.is_empty() {
        return Err(ServerError::InvalidAction(
            "Username cannot be empty".to_string(),
        ));
    }
    if req.password.len() < 8 {
        return Err(ServerError::InvalidAction(
            "Password must be at least 8 characters".to_string(),
        ));
    }
    if req.password != req.confirm_password {
        return Err(ServerError::InvalidAction(
            "Passwords do not match".to_string(),
        ));
    }

    let display_name = req
        .display_name
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| username.clone());

    let user = auth::create_user(
        state.persistence.pool(),
        &username,
        &req.password,
        &display_name,
        PermissionLevel::Admin,
    )
    .await?;

    tracing::info!("Setup complete: created admin account '{}'", user.username);

    // Auto-login the new admin
    let access_token = auth::create_access_token(&user, &state.jwt_secret)?;
    let refresh_token = auth::generate_refresh_token();
    let token_hash = auth::hash_refresh_token(&refresh_token);
    let expires_at = auth::refresh_token_expiry();
    auth::store_refresh_token(state.persistence.pool(), user.id, &token_hash, expires_at).await?;

    let body = LoginResponse {
        access_token,
        user: UserInfo::from(&user),
    };

    let secure = is_secure_request(&req_headers);
    let mut response = Json(body).into_response();
    let cookie = refresh_cookie(&refresh_token, 7 * 24 * 60 * 60, secure);
    response
        .headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    Ok(response)
}

#[derive(Deserialize)]
struct RegisterRequest {
    username: String,
    password: String,
    confirm_password: String,
    display_name: Option<String>,
}

async fn auth_register(
    State(state): State<AppState>,
    req_headers: axum::http::HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> Result<Response, ServerError> {
    // Check if registration is enabled
    let reg = auth::get_app_setting(state.persistence.pool(), "registration_enabled")
        .await?
        .unwrap_or_else(|| "false".to_string());
    if reg != "true" {
        return Err(ServerError::Forbidden);
    }

    let username = req.username.trim().to_string();
    if username.is_empty() {
        return Err(ServerError::InvalidAction(
            "Username cannot be empty".to_string(),
        ));
    }
    if req.password.len() < 8 {
        return Err(ServerError::InvalidAction(
            "Password must be at least 8 characters".to_string(),
        ));
    }
    if req.password != req.confirm_password {
        return Err(ServerError::InvalidAction(
            "Passwords do not match".to_string(),
        ));
    }

    let display_name = req.display_name.unwrap_or_else(|| username.clone());

    let user = auth::create_user(
        state.persistence.pool(),
        &username,
        &req.password,
        &display_name,
        PermissionLevel::User,
    )
    .await?;

    tracing::info!("New user registered: '{}'", user.username);

    // Auto-login the new user
    let access_token = auth::create_access_token(&user, &state.jwt_secret)?;
    let refresh_token = auth::generate_refresh_token();
    let token_hash = auth::hash_refresh_token(&refresh_token);
    let expires_at = auth::refresh_token_expiry();
    auth::store_refresh_token(state.persistence.pool(), user.id, &token_hash, expires_at).await?;

    let body = LoginResponse {
        access_token,
        user: UserInfo::from(&user),
    };

    let secure = is_secure_request(&req_headers);
    let mut response = Json(body).into_response();
    let cookie = refresh_cookie(&refresh_token, 7 * 24 * 60 * 60, secure);
    response
        .headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    Ok(response)
}

// --- Admin Handlers ---

#[derive(Serialize)]
struct AdminUserInfo {
    id: String,
    username: String,
    display_name: String,
    permission: PermissionLevel,
    created_at: String,
}

async fn admin_list_users(
    State(state): State<AppState>,
) -> Result<Json<Vec<AdminUserInfo>>, ServerError> {
    let users = auth::list_all_users(state.persistence.pool()).await?;
    let infos: Vec<AdminUserInfo> = users
        .iter()
        .map(|u| AdminUserInfo {
            id: u.id.to_string(),
            username: u.username.clone(),
            display_name: u.display_name.clone(),
            permission: u.permission_level,
            created_at: u.created_at.to_rfc3339(),
        })
        .collect();
    Ok(Json(infos))
}

#[derive(Deserialize)]
struct CreateUserRequest {
    username: String,
    display_name: Option<String>,
    permission: Option<PermissionLevel>,
}

#[derive(Serialize)]
struct CreateUserResponse {
    user: AdminUserInfo,
    password: String,
}

async fn admin_create_user(
    State(state): State<AppState>,
    Json(req): Json<CreateUserRequest>,
) -> Result<Json<CreateUserResponse>, ServerError> {
    let username = req.username.trim().to_string();
    if username.is_empty() {
        return Err(ServerError::InvalidAction(
            "Username cannot be empty".to_string(),
        ));
    }

    let password = auth::generate_random_password();
    let display_name = req
        .display_name
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| username.clone());
    if display_name.len() > 32 {
        return Err(ServerError::InvalidAction(
            "Display name must be 32 characters or fewer".to_string(),
        ));
    }
    let permission = req.permission.unwrap_or(PermissionLevel::User);

    let user = auth::create_user(
        state.persistence.pool(),
        &username,
        &password,
        &display_name,
        permission,
    )
    .await?;

    Ok(Json(CreateUserResponse {
        user: AdminUserInfo {
            id: user.id.to_string(),
            username: user.username,
            display_name: user.display_name,
            permission: user.permission_level,
            created_at: user.created_at.to_rfc3339(),
        },
        password,
    }))
}

#[derive(Deserialize)]
struct UpdatePermissionRequest {
    permission: PermissionLevel,
}

async fn admin_update_permission(
    State(state): State<AppState>,
    Extension(admin): Extension<AuthUser>,
    Path(user_id): Path<uuid::Uuid>,
    Json(req): Json<UpdatePermissionRequest>,
) -> Result<Json<serde_json::Value>, ServerError> {
    if admin.id == user_id {
        return Err(ServerError::InvalidAction(
            "Cannot change your own permissions".to_string(),
        ));
    }

    auth::update_user_permission(state.persistence.pool(), user_id, req.permission).await?;

    Ok(Json(serde_json::json!({"ok": true})))
}

async fn admin_delete_user(
    State(state): State<AppState>,
    Extension(admin): Extension<AuthUser>,
    Path(user_id): Path<uuid::Uuid>,
) -> Result<Json<serde_json::Value>, ServerError> {
    if admin.id == user_id {
        return Err(ServerError::InvalidAction(
            "Cannot delete your own account".to_string(),
        ));
    }

    // Revoke all their tokens first
    auth::revoke_all_user_tokens(state.persistence.pool(), user_id).await?;
    auth::delete_user(state.persistence.pool(), user_id).await?;

    Ok(Json(serde_json::json!({"deleted": user_id.to_string()})))
}

#[derive(Serialize)]
struct AppSettings {
    registration_enabled: bool,
}

async fn admin_get_settings(
    State(state): State<AppState>,
) -> Result<Json<AppSettings>, ServerError> {
    let reg = auth::get_app_setting(state.persistence.pool(), "registration_enabled")
        .await?
        .unwrap_or_else(|| "false".to_string());

    Ok(Json(AppSettings {
        registration_enabled: reg == "true",
    }))
}

#[derive(Deserialize)]
struct UpdateSettingsRequest {
    registration_enabled: Option<bool>,
}

async fn admin_update_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateSettingsRequest>,
) -> Result<Json<AppSettings>, ServerError> {
    if let Some(reg) = req.registration_enabled {
        auth::set_app_setting(
            state.persistence.pool(),
            "registration_enabled",
            if reg { "true" } else { "false" },
        )
        .await?;
    }

    let reg = auth::get_app_setting(state.persistence.pool(), "registration_enabled")
        .await?
        .unwrap_or_else(|| "false".to_string());

    Ok(Json(AppSettings {
        registration_enabled: reg == "true",
    }))
}

// --- User Self-Service Handlers ---

#[derive(Deserialize)]
struct UpdatePasswordRequest {
    current_password: String,
    new_password: String,
    confirm_password: String,
}

async fn update_my_password(
    State(state): State<AppState>,
    Extension(auth_user): Extension<AuthUser>,
    Json(req): Json<UpdatePasswordRequest>,
) -> Result<Json<serde_json::Value>, ServerError> {
    let user = auth::find_user_by_id(state.persistence.pool(), auth_user.id)
        .await?
        .ok_or(ServerError::Unauthorized)?;

    if !auth::verify_password(&req.current_password, &user.password_hash)? {
        return Err(ServerError::InvalidAction(
            "Current password is incorrect".to_string(),
        ));
    }

    if req.new_password.len() < 8 {
        return Err(ServerError::InvalidAction(
            "New password must be at least 8 characters".to_string(),
        ));
    }
    if req.new_password != req.confirm_password {
        return Err(ServerError::InvalidAction(
            "Passwords do not match".to_string(),
        ));
    }

    let new_hash = auth::hash_password(&req.new_password)?;
    auth::update_user_password(state.persistence.pool(), auth_user.id, &new_hash).await?;

    // Revoke all refresh tokens (force re-login)
    auth::revoke_all_user_tokens(state.persistence.pool(), auth_user.id).await?;

    Ok(Json(serde_json::json!({"ok": true})))
}

#[derive(Deserialize)]
struct UpdateDisplayNameRequest {
    display_name: String,
}

async fn update_my_display_name(
    State(state): State<AppState>,
    Extension(auth_user): Extension<AuthUser>,
    Json(req): Json<UpdateDisplayNameRequest>,
) -> Result<Json<serde_json::Value>, ServerError> {
    let display_name = req.display_name.trim().to_string();
    if display_name.is_empty() {
        return Err(ServerError::InvalidAction(
            "Display name cannot be empty".to_string(),
        ));
    }
    if display_name.len() > 32 {
        return Err(ServerError::InvalidAction(
            "Display name must be 32 characters or fewer".to_string(),
        ));
    }

    auth::update_user_display_name(state.persistence.pool(), auth_user.id, &display_name).await?;

    Ok(Json(
        serde_json::json!({"ok": true, "display_name": display_name}),
    ))
}
