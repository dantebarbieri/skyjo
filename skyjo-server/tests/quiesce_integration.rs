//! Quiesce barrier (design §8.5 test 11) against a real database.
//! Skipped without `DATABASE_URL`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tokio::sync::Mutex;
use tower::ServiceExt;

use skyjo_core::{ActionNeeded, RandomStrategy};
use skyjo_server::error::ServerError;
use skyjo_server::lobby::CreateRoomRequest;
use skyjo_server::persistence::Persistence;
use skyjo_server::quiesce;
use skyjo_server::room::{Room, RoomPhase};
use skyjo_server::{AppState, AppStateInner};

async fn new_state() -> Option<AppState> {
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
        "skyjo_quiesce_test_model_{}.json",
        std::process::id()
    ));
    Some(Arc::new(AppStateInner {
        lobby: skyjo_server::lobby::Lobby::new(100),
        genetic: Arc::new(Mutex::new(
            skyjo_server::genetic::GeneticTrainingState::load_or_new(model_path),
        )),
        persistence,
        rate_limiter: Arc::new(skyjo_server::rate_limit::RateLimiter::new()),
        jwt_secret: "test-secret".to_string(),
        features: Default::default(),
    }))
}

async fn start_game(state: &AppState) -> String {
    let (code, _, _) = state
        .lobby
        .create_room("Alice".to_string(), 3, None, 0, 0)
        .unwrap();
    let room = state.lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;
    guard.configure_slot(1, "Bot:Greedy").unwrap();
    guard.configure_slot(2, "Bot:Clearer").unwrap();
    guard.start_game().unwrap();
    let (seats, config) = guard.game_record.clone().unwrap();
    state
        .persistence
        .create_game_room(guard.game_id.unwrap(), &code, &seats, &config)
        .await
        .unwrap();
    code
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

async fn action_rows(state: &AppState, local_ref: uuid::Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM game_actions WHERE local_ref = $1")
        .bind(local_ref)
        .fetch_one(state.persistence.pool())
        .await
        .unwrap()
}

async fn room_rows(state: &AppState) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM game_rooms")
        .fetch_one(state.persistence.pool())
        .await
        .unwrap()
}

/// (a) writes are rejected with `paused` and leave no rows; (c) play resumes
/// after release.
#[tokio::test]
async fn quiesce_rejects_writes_then_play_resumes() {
    let Some(state) = new_state().await else {
        return;
    };
    let code = start_game(&state).await;
    let room = state.lobby.get_room(&code).unwrap();
    let local_ref = room.lock().await.game_id.unwrap();
    {
        let mut guard = room.lock().await;
        for _ in 0..3 {
            assert!(step(&mut guard));
            skyjo_server::ws::commit_pending(&mut guard, &state.persistence)
                .await
                .unwrap();
        }
    }
    let committed = action_rows(&state, local_ref).await;
    assert_eq!(committed, 3);

    let status = quiesce::quiesce(&state, Duration::from_secs(60)).await;
    assert!(status.quiesced);

    // Action commits are rejected and write nothing.
    {
        let mut guard = room.lock().await;
        assert!(step(&mut guard));
        let err = skyjo_server::ws::commit_pending(&mut guard, &state.persistence)
            .await
            .unwrap_err();
        assert!(matches!(err, ServerError::Paused(ms) if ms > 0), "{err:?}");
    }
    assert_eq!(action_rows(&state, local_ref).await, committed);

    // Room creation is rejected too, before any row is written.
    let rooms_before = room_rows(&state).await;
    let err = skyjo_server::create_room(
        State(state.clone()),
        axum::http::HeaderMap::new(),
        Json(CreateRoomRequest {
            player_name: "Bob".to_string(),
            num_players: 2,
            rules: None,
        }),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ServerError::Updating));
    let game_ref = uuid::Uuid::new_v4();
    let (seats, config) = room.lock().await.game_record.clone().unwrap();
    assert!(
        state
            .persistence
            .create_game_room(game_ref, "QUIESC", &seats, &config)
            .await
            .is_err()
    );
    assert_eq!(room_rows(&state).await, rooms_before);

    // Release: the client's resend commits and play continues.
    assert!(quiesce::release(&state).await.is_some());
    {
        let mut guard = room.lock().await;
        if guard.uncommitted_actions().is_empty() {
            assert!(step(&mut guard));
        }
        skyjo_server::ws::commit_pending(&mut guard, &state.persistence)
            .await
            .unwrap();
        assert_eq!(guard.phase, RoomPhase::InGame);
    }
    assert!(action_rows(&state, local_ref).await > committed);
}

/// (b) an in-flight commit finishes first; quiesce returns only after it.
#[tokio::test]
async fn quiesce_waits_for_in_flight_commit() {
    let Some(state) = new_state().await else {
        return;
    };
    let in_flight = state.persistence.gate().enter().unwrap();
    let s = state.clone();
    let task = tokio::spawn(async move { quiesce::quiesce(&s, Duration::from_secs(60)).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !task.is_finished(),
        "quiesce returned while a write was in flight"
    );
    drop(in_flight);
    let status = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert!(status.quiesced);
    assert!(state.persistence.gate().enter().is_err());
    quiesce::release(&state).await.unwrap();
}

/// (d) the TTL releases a quiesce whose deploy script died.
#[tokio::test]
async fn quiesce_ttl_auto_releases() {
    let Some(state) = new_state().await else {
        return;
    };
    quiesce::quiesce(&state, Duration::from_secs(1)).await;
    assert!(state.persistence.gate().is_paused());
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert!(!state.persistence.gate().is_paused());
    assert!(state.persistence.gate().enter().is_ok());
}

/// (e) a paused turn timer resumes with the time it had left.
#[tokio::test]
async fn paused_turn_timer_keeps_remaining_time() {
    let Some(state) = new_state().await else {
        return;
    };
    let code = start_game(&state).await;
    let room = state.lobby.get_room(&code).unwrap();
    let before = {
        let mut guard = room.lock().await;
        guard.turn_timer_secs = Some(30);
        guard.turn_start = Some(Instant::now() - Duration::from_secs(5));
        guard.turn_deadline_secs().unwrap()
    };
    assert_eq!(before, 25);

    quiesce::quiesce(&state, Duration::from_secs(60)).await;
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert!(room.lock().await.turn_deadline_secs().unwrap() <= 23);
    let paused = quiesce::release(&state).await.unwrap();
    assert!(paused >= Duration::from_secs(2));

    let after = room.lock().await.turn_deadline_secs().unwrap();
    assert_eq!(after, before, "paused time must be credited back");
}

#[tokio::test]
async fn admin_router_quiesce_release_status() {
    let Some(state) = new_state().await else {
        return;
    };
    let app = quiesce::admin_router(state.clone());
    let call = |method: &str, uri: &str, body: &str| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    async fn json(resp: axum::response::Response) -> serde_json::Value {
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    let resp = app
        .clone()
        .oneshot(call("POST", "/admin/quiesce", r#"{"ttl_secs":0}"#))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = app
        .clone()
        .oneshot(call("POST", "/admin/quiesce", r#"{"ttl_secs":121}"#))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert!(!state.persistence.gate().is_paused());

    let resp = app
        .clone()
        .oneshot(call("POST", "/admin/quiesce", r#"{"ttl_secs":60}"#))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json(resp).await["quiesced"], true);

    let resp = app
        .clone()
        .oneshot(call("GET", "/admin/status", ""))
        .await
        .unwrap();
    let status = json(resp).await;
    assert_eq!(status["quiesced"], true);
    assert!(status["remaining_ms"].as_u64().unwrap() <= 60_000);

    let resp = app
        .clone()
        .oneshot(call("POST", "/admin/release", ""))
        .await
        .unwrap();
    assert_eq!(json(resp).await["released"], true);
    assert!(!state.persistence.gate().is_paused());
}
