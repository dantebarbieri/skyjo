//! Deploy-gate admin commands (design §8.5 step 7, test 7) against a real
//! database: `check-compat`, `export-replays` and `drain`. Skipped without
//! `DATABASE_URL`.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use tokio::sync::Mutex;

use skyjo_core::{ActionNeeded, RandomStrategy};
use skyjo_server::admin;
use skyjo_server::error::ServerError;
use skyjo_server::lobby::CreateRoomRequest;
use skyjo_server::persistence::{Persistence, PersistenceError};
use skyjo_server::resume;
use skyjo_server::room::{Room, RoomPhase};
use skyjo_server::{AppState, AppStateInner};

async fn new_state() -> Option<(AppState, String)> {
    let database_url = match std::env::var("DATABASE_URL") {
        Ok(url) => url,
        Err(_) => {
            eprintln!("Skipping test: DATABASE_URL not set");
            return None;
        }
    };
    let persistence = Persistence::connect(&database_url)
        .await
        .expect("Failed to connect to test database");
    let model_path = std::env::temp_dir().join(format!(
        "skyjo_admin_test_model_{}.json",
        std::process::id()
    ));
    Some((
        Arc::new(AppStateInner {
            lobby: skyjo_server::lobby::Lobby::new(100),
            genetic: Arc::new(Mutex::new(
                skyjo_server::genetic::GeneticTrainingState::load_or_new(model_path),
            )),
            persistence,
            rate_limiter: Arc::new(skyjo_server::rate_limit::RateLimiter::new()),
            jwt_secret: "test-secret".to_string(),
            features: Default::default(),
        }),
        database_url,
    ))
}

/// Start a game (seat 0 plays randomly, the rest are bots), register it, and
/// commit `n` steps, or play to the end (storing the replay bundle) when
/// `finish`. Returns its local_ref.
async fn play(state: &AppState, n: usize, finish: bool) -> uuid::Uuid {
    let (code, _, _) = state
        .lobby
        .create_room("Alice".to_string(), 2, None, 0, 0)
        .unwrap();
    let room = state.lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;
    guard.configure_slot(1, "Bot:Greedy").unwrap();
    guard.start_game().unwrap();
    let local_ref = guard.game_id.unwrap();
    let (seats, config) = guard.game_record.clone().unwrap();
    state
        .persistence
        .create_game_room(local_ref, &code, &seats, &config)
        .await
        .unwrap();
    let mut steps = 0;
    while (finish || steps < n) && step(&mut guard) {
        steps += 1;
        skyjo_server::ws::commit_pending(&mut guard, &state.persistence)
            .await
            .unwrap();
    }
    local_ref
}

fn step(room: &mut Room) -> bool {
    if room.phase != RoomPhase::InGame {
        return false;
    }
    match room.game.as_ref().unwrap().get_action_needed() {
        ActionNeeded::GameOver { .. } => false,
        ActionNeeded::RoundOver { .. } => {
            room.continue_round().unwrap();
            true
        }
        _ if room.is_current_player_bot() => {
            room.apply_bot_action().unwrap();
            true
        }
        _ => {
            let game = room.game.as_mut().unwrap();
            let seat = game.current_player_index().unwrap();
            let action = game.get_bot_action(&RandomStrategy).unwrap();
            room.apply_action(seat, action).unwrap();
            true
        }
    }
}
#[tokio::test]
async fn check_compat_and_export_replays_read_the_live_store() {
    let Some((state, url)) = new_state().await else {
        return;
    };
    let good = play(&state, 10, false).await;
    let corrupt = play(&state, 10, false).await;
    let finished = play(&state, 0, true).await;
    // A finished room whose bundle never committed: export builds it.
    let unbundled = play(&state, 0, true).await;
    sqlx::query("DELETE FROM game_replays WHERE local_ref = $1")
        .bind(unbundled)
        .execute(state.persistence.pool())
        .await
        .unwrap();
    // An engine change that alters replay without a RULES_REV bump looks like
    // a stored state_hash the candidate doesn't reproduce.
    sqlx::query("UPDATE game_actions SET state_hash = '\\x00' WHERE local_ref = $1 AND idx = 4")
        .bind(corrupt)
        .execute(state.persistence.pool())
        .await
        .unwrap();

    let store = Persistence::connect_read_only(&url).await.unwrap();
    let report = admin::check_compat(&store).await.unwrap();
    assert!(!report.is_compatible());
    let bad: Vec<_> = report.incompatible.iter().map(|i| i.local_ref).collect();
    assert!(bad.contains(&corrupt));
    assert!(!bad.contains(&good));
    assert!(!bad.contains(&finished), "finished games aren't checked");

    // The read-only connection can't write.
    assert!(
        sqlx::query("UPDATE game_rooms SET updated_at = NOW() WHERE local_ref = $1")
            .bind(good)
            .execute(store.pool())
            .await
            .is_err()
    );

    let dir = std::env::temp_dir().join(format!("skyjo-export-{}", uuid::Uuid::new_v4()));
    let export = admin::export_replays(&store, &dir).await.unwrap();
    let source = |r: uuid::Uuid| {
        export
            .exported
            .iter()
            .find(|e| e.local_ref == r)
            .map(|e| e.source)
    };
    assert_eq!(source(finished), Some("stored"));
    assert_eq!(source(unbundled), Some("generated"));
    assert_eq!(source(good), None, "active games aren't exported");
    for r in [finished, unbundled] {
        let json = std::fs::read(dir.join(format!("{r}.json"))).unwrap();
        let bundle: resume::ReplayBundle = serde_json::from_slice(&json).unwrap();
        assert!(bundle.header.outcome.is_some());
    }
    assert!(dir.join("index.json").exists());
    std::fs::remove_dir_all(&dir).ok();

    for r in [good, corrupt] {
        state
            .persistence
            .set_game_room_status(r, "abandoned")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn drain_stops_new_games_but_not_games_in_progress() {
    let Some((state, _)) = new_state().await else {
        return;
    };
    let running = play(&state, 4, false).await;

    state.persistence.set_draining(true);
    let created = skyjo_server::create_room(
        State(state.clone()),
        axum::http::HeaderMap::new(),
        Json(CreateRoomRequest {
            player_name: "Bob".to_string(),
            num_players: 2,
            rules: None,
        }),
    )
    .await;
    assert!(matches!(created, Err(ServerError::Draining)));

    // A lobby room that already exists can't start a new game either.
    let (code, _, _) = state
        .lobby
        .create_room("Carol".to_string(), 2, None, 0, 0)
        .unwrap();
    let room = state.lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;
    guard.configure_slot(1, "Bot:Greedy").unwrap();
    guard.start_game().unwrap();
    let (seats, config) = guard.game_record.clone().unwrap();
    let err = state
        .persistence
        .create_game_room(guard.game_id.unwrap(), &code, &seats, &config)
        .await
        .unwrap_err();
    assert!(matches!(err, PersistenceError::Draining));
    drop(guard);

    // The game in progress still commits.
    state
        .persistence
        .commit_game_actions(running, &[], None)
        .await
        .unwrap();

    state.persistence.set_draining(false);
    let created = skyjo_server::create_room(
        State(state.clone()),
        axum::http::HeaderMap::new(),
        Json(CreateRoomRequest {
            player_name: "Bob".to_string(),
            num_players: 2,
            rules: None,
        }),
    )
    .await;
    assert!(created.is_ok());
    state
        .persistence
        .set_game_room_status(running, "abandoned")
        .await
        .unwrap();
}

/// A production store that predates migration 006 has no durable log. The
/// read-only check must report zero active games (not fail), and the store
/// must then migrate to the current schema on boot.
#[tokio::test]
async fn check_compat_on_pre_006_store() {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        eprintln!("Skipping test: DATABASE_URL not set");
        return;
    };
    let admin_pool = sqlx::PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql("DROP SCHEMA IF EXISTS pre006_compat CASCADE; CREATE SCHEMA pre006_compat")
        .execute(&admin_pool)
        .await
        .unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let scoped = format!("{url}{sep}options=-c%20search_path%3Dpre006_compat");

    // Build the schema exactly as production has it: 001..005 applied.
    let pool = sqlx::PgPool::connect(&scoped).await.unwrap();
    sqlx::raw_sql(
        "CREATE TABLE _migrations (name TEXT PRIMARY KEY, applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW())",
    )
    .execute(&pool)
    .await
    .unwrap();
    for (name, sql) in [
        (
            "001_initial",
            include_str!("../../migrations/001_initial.sql"),
        ),
        (
            "002_users_auth",
            include_str!("../../migrations/002_users_auth.sql"),
        ),
        (
            "003_leaderboard",
            include_str!("../../migrations/003_leaderboard.sql"),
        ),
        (
            "004_snapshot_normalization",
            include_str!("../../migrations/004_snapshot_normalization.sql"),
        ),
        (
            "005_fix_num_rounds",
            include_str!("../../migrations/005_fix_num_rounds.sql"),
        ),
    ] {
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO _migrations (name) VALUES ($1)")
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
    }
    pool.close().await;

    let store = Persistence::connect_read_only(&scoped).await.unwrap();
    assert!(!store.has_durable_log().await.unwrap());
    let report = admin::check_compat(&store).await.unwrap();
    assert!(report.is_compatible());
    assert!(!report.durable_log);
    assert_eq!(report.active, 0);
    let dir = std::env::temp_dir().join(format!("skyjo_pre006_export_{}", std::process::id()));
    let export = admin::export_replays(&store, &dir).await.unwrap();
    assert!(export.exported.is_empty() && export.failed.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
    store.pool().close().await;

    // The server's boot migrates it (006, 007); the check then sees the log.
    let migrated = Persistence::connect(&scoped).await.unwrap();
    migrated.pool().close().await;
    let store = Persistence::connect_read_only(&scoped).await.unwrap();
    let report = admin::check_compat(&store).await.unwrap();
    assert!(report.durable_log);
    assert!(report.is_compatible());
    store.pool().close().await;

    sqlx::raw_sql("DROP SCHEMA pre006_compat CASCADE")
        .execute(&admin_pool)
        .await
        .unwrap();
}
