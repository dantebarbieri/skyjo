use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use tokio::sync::Mutex;

use skyjo_server::auth;
use skyjo_server::features::Features;
use skyjo_server::genetic::GeneticTrainingState;
use skyjo_server::lobby::Lobby;
use skyjo_server::messages::ServerMessage;
use skyjo_server::persistence::Persistence;
use skyjo_server::room::RoomPhase;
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

    skyjo_server::spawn_maintenance(&app_state);
    let app = skyjo_server::build_app(app_state.clone(), args.static_dir.clone());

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

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(app_state))
    .await
    .expect("Server error");
}

/// Graceful shutdown: listen for SIGINT (and SIGTERM on Unix)
async fn shutdown_signal(app_state: AppState) {
    let shutdown_lobby = app_state.clone();
    let shutdown_persistence = app_state.persistence.clone();
    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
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
}
