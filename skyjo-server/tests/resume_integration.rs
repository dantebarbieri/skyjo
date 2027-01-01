//! Crash/resume tests against a real database: a game's committed action log
//! survives a "restart" (a fresh AppState over the same database) and the
//! game continues exactly where it left off. Skipped without `DATABASE_URL`.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use http_body_util::BodyExt;
use tokio::sync::Mutex;
use tower::ServiceExt;

use skyjo_core::{ActionNeeded, RandomStrategy};
use skyjo_server::persistence::Persistence;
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
        "skyjo_resume_test_model_{}.json",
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

/// Create a 3-seat room (human + 2 bots), start it and register its log.
async fn start_game(state: &AppState) -> (String, String) {
    let (code, token, _) = state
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
    (code, token.to_string())
}

/// Apply one action through the room's normal paths. Returns false at game end.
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

/// Play up to `n` actions, committing each before moving on (as ws.rs does).
async fn play_committed(state: &AppState, code: &str, n: usize) {
    let room = state.lobby.get_room(code).unwrap();
    let mut guard = room.lock().await;
    for _ in 0..n {
        if !step(&mut guard) {
            break;
        }
        skyjo_server::ws::commit_pending(&mut guard, &state.persistence)
            .await
            .unwrap();
    }
}

async fn room_status(state: &AppState, local_ref: uuid::Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM game_rooms WHERE local_ref = $1")
        .bind(local_ref)
        .fetch_one(state.persistence.pool())
        .await
        .unwrap()
}

fn replay_router(state: AppState) -> Router {
    Router::new()
        .route(
            "/api/replays/{local_ref}",
            get(skyjo_server::get_replay_bundle),
        )
        .with_state(state)
}

async fn get_replay(state: &AppState, local_ref: uuid::Uuid) -> (StatusCode, Vec<u8>) {
    let response = replay_router(state.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/api/replays/{local_ref}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, bytes.to_vec())
}

#[tokio::test]
async fn game_resumes_after_restart_and_finishes_with_replay() {
    let Some(before) = new_state().await else {
        return;
    };
    let (code, token) = start_game(&before).await;
    play_committed(&before, &code, 40).await;

    let (local_ref, snapshot, log) = {
        let room = before.lobby.get_room(&code).unwrap();
        let guard = room.lock().await;
        (
            guard.game_id.unwrap(),
            guard.game.as_ref().unwrap().snapshot(),
            guard.action_log.clone(),
        )
    };
    assert_eq!(log.len(), 40);

    // A live game's replay is not served.
    assert_eq!(
        get_replay(&before, local_ref).await.0,
        StatusCode::NOT_FOUND
    );

    // "Crash": drop all in-memory state and start a fresh server.
    drop(before);
    let after = new_state().await.unwrap();
    let resumed = skyjo_server::resume::resume_active_rooms(&after).await;
    assert!(
        resumed.iter().any(|(c, _)| *c == code),
        "room {code} should be resumed"
    );

    {
        let room = after.lobby.get_room(&code).unwrap();
        let guard = room.lock().await;
        assert_eq!(guard.phase, RoomPhase::InGame);
        assert_eq!(guard.game_id, Some(local_ref));
        assert_eq!(guard.game.as_ref().unwrap().snapshot(), snapshot);
        assert_eq!(guard.action_log, log);
        assert!(guard.uncommitted_actions().is_empty());
        assert!(guard.players.iter().all(|p| !p.connected));
    }

    // The original session token still admits the player to their seat.
    assert_eq!(after.lobby.get_session(&token), Some((code.clone(), 0)));
    assert_eq!(after.lobby.get_session("not-a-token"), None);

    // Play to the end; the final commit writes the replay bundle.
    play_committed(&after, &code, 100_000).await;
    let total = {
        let room = after.lobby.get_room(&code).unwrap();
        let guard = room.lock().await;
        assert_eq!(guard.phase, RoomPhase::GameOver);
        guard.action_log.len()
    };
    assert_eq!(room_status(&after, local_ref).await, "finished");

    let (status, body) = get_replay(&after, local_ref).await;
    assert_eq!(status, StatusCode::OK);
    let bundle: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(bundle["game"], "skyjo");
    assert_eq!(bundle["steps"].as_array().unwrap().len(), total + 1);
    assert!(bundle["header"]["outcome"]["winners"].is_array());

    // Finished games are not resumed again.
    let again = new_state().await.unwrap();
    let resumed_again = skyjo_server::resume::resume_active_rooms(&again).await;
    assert!(!resumed_again.iter().any(|(c, _)| *c == code));
}

#[tokio::test]
async fn corrupt_log_is_marked_unrecoverable() {
    let Some(before) = new_state().await else {
        return;
    };
    let (code, _) = start_game(&before).await;
    play_committed(&before, &code, 6).await;
    let local_ref = {
        let room = before.lobby.get_room(&code).unwrap();
        room.lock().await.game_id.unwrap()
    };
    sqlx::query("UPDATE game_actions SET state_hash = '\\x00' WHERE local_ref = $1 AND idx = 2")
        .bind(local_ref)
        .execute(before.persistence.pool())
        .await
        .unwrap();
    drop(before);

    let after = new_state().await.unwrap();
    let resumed = skyjo_server::resume::resume_active_rooms(&after).await;
    assert!(!resumed.iter().any(|(c, _)| *c == code));
    assert!(after.lobby.get_room(&code).is_none());
    assert_eq!(room_status(&after, local_ref).await, "unrecoverable");
}

#[tokio::test]
async fn failed_commit_rolls_back_unbroadcast_actions() {
    let Some(state) = new_state().await else {
        return;
    };
    let (code, _) = start_game(&state).await;
    play_committed(&state, &code, 5).await;

    let room = state.lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;
    let committed = guard.game.as_ref().unwrap().snapshot();
    let local_ref = guard.game_id.unwrap();

    // Make the next commit fail (the FK target disappears).
    sqlx::query("DELETE FROM game_rooms WHERE local_ref = $1")
        .bind(local_ref)
        .execute(state.persistence.pool())
        .await
        .unwrap();

    assert!(step(&mut guard));
    assert_eq!(guard.uncommitted_actions().len(), 1);
    let result = skyjo_server::ws::commit_pending(&mut guard, &state.persistence).await;
    assert!(result.is_err());
    assert_eq!(guard.action_log.len(), 5);
    assert_eq!(guard.game.as_ref().unwrap().snapshot(), committed);
}

/// A game began with the network of its time, and keeps it after an update that has another.
#[tokio::test]
async fn a_game_with_genetic_goes_on_with_its_own_network() {
    let Some(before) = new_state().await else {
        return;
    };
    let (code, _, _) = before
        .lobby
        .create_room("Alice".to_string(), 2, None, 228_885_000, 9625)
        .unwrap();
    let own = vec![0.25_f32; skyjo_core::GENOME_SIZE];
    {
        let room = before.lobby.get_room(&code).unwrap();
        let mut guard = room.lock().await;
        guard.configure_slot(1, "Bot:Genetic:Gen 50").unwrap();
        guard.genetic_genome = Some(own.clone());
        guard.start_game().unwrap();
        let (seats, config) = guard.game_record.clone().unwrap();
        before
            .persistence
            .create_game_room(guard.game_id.unwrap(), &code, &seats, &config)
            .await
            .unwrap();
    }
    play_committed(&before, &code, 12).await;
    drop(before);

    let after = new_state().await.unwrap();
    let resumed = skyjo_server::resume::resume_active_rooms(&after).await;
    assert!(resumed.iter().any(|(c, _)| *c == code));
    let room = after.lobby.get_room(&code).unwrap();
    assert_eq!(room.lock().await.genetic_genome.as_ref(), Some(&own));
    play_committed(&after, &code, 100_000).await;
    assert_eq!(room.lock().await.phase, RoomPhase::GameOver);
}

/// A room that waited through the update starts with the fixed network, whatever version it names.
#[tokio::test]
async fn a_waiting_room_with_genetic_starts_after_an_update() {
    for strategy in ["Bot:Genetic", "Bot:Genetic:a version nobody kept"] {
        let lobby = skyjo_server::lobby::Lobby::new(1);
        let (code, _, _) = lobby
            .create_room("Alice".to_string(), 2, None, 228_885_000, 9625)
            .unwrap();
        let snapshot = {
            let room = lobby.get_room(&code).unwrap();
            let mut guard = room.lock().await;
            guard.configure_slot(1, strategy).unwrap();
            serde_json::to_string(&guard.to_snapshot()).unwrap()
        };
        let mut room = Room::from_snapshot(serde_json::from_str(&snapshot).unwrap());
        skyjo_server::ws::snapshot_genetic(&mut room);
        room.start_game().unwrap();
        assert_eq!(room.genetic_genome, Some(skyjo_core::genetic_nn::network()));
        while step(&mut room) {}
        assert_eq!(room.phase, RoomPhase::GameOver, "{strategy}");
    }
}

/// Survivor once asked for a place that was already cleared, and the room stood still. Its
/// record ends before that move, so the room goes on after a restart.
#[tokio::test]
async fn a_room_stuck_on_survivor_goes_on_after_an_update() {
    use skyjo_core::{InteractiveGame, PlayerAction, StandardRules, SurvivorStrategy};
    use skyjo_server::messages::PlayerSlotType;

    const MOVES: usize = 325;
    let Some(before) = new_state().await else {
        return;
    };
    let (code, _, _) = before
        .lobby
        .create_room("Alice".to_string(), 3, None, 0, 0)
        .unwrap();
    let room = before.lobby.get_room(&code).unwrap();
    let local_ref = {
        let mut guard = room.lock().await;
        guard.configure_slot(1, "Bot:Survivor").unwrap();
        guard.configure_slot(2, "Bot:Survivor").unwrap();
        guard.start_game().unwrap();
        // The cards of a game that got stuck, with the bot in seat 0 and the person in seat 1.
        guard.players.swap(0, 1);
        let (seats, config) = guard.game_record.as_mut().unwrap();
        config.seed = 10893;
        let (first, second) = seats.split_at_mut(1);
        std::mem::swap(&mut first[0].slot_type, &mut second[0].slot_type);
        let (seats, config) = guard.game_record.clone().unwrap();
        guard.game_seed = Some(config.seed);
        guard.game = Some(
            InteractiveGame::new(
                Box::new(StandardRules),
                3,
                config.player_names.clone(),
                config.seed,
            )
            .unwrap(),
        );
        let local_ref = guard.game_id.unwrap();
        before
            .persistence
            .create_game_room(local_ref, &code, &seats, &config)
            .await
            .unwrap();
        for _ in 0..MOVES {
            let game = guard.game.as_mut().unwrap();
            match game.current_player_index() {
                None => guard.continue_round().unwrap(),
                Some(seat) if guard.players[seat].slot_type == PlayerSlotType::Human => {
                    let game = guard.game.as_mut().unwrap();
                    let action = game.get_bot_action(&SurvivorStrategy).unwrap();
                    guard.apply_action(seat, action).map(|_| ()).unwrap();
                }
                Some(_) => guard.apply_bot_action().map(|_| ()).unwrap(),
            }
        }
        skyjo_server::ws::commit_pending(&mut guard, &before.persistence)
            .await
            .unwrap();
        local_ref
    };

    let after = new_state().await.unwrap();
    let resumed = skyjo_server::resume::resume_active_rooms(&after).await;
    let (_, room) = resumed.iter().find(|(c, _)| *c == code).unwrap();
    assert_eq!(room.lock().await.action_log.len(), MOVES);
    skyjo_server::resume::restart_room_tasks(&after, room.clone()).await;

    for _ in 0..100 {
        if room.lock().await.committed_actions > MOVES {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let guard = room.lock().await;
    assert!(guard.committed_actions > MOVES, "the bot has to move");
    assert_eq!(
        guard.action_log[MOVES].action,
        PlayerAction::KeepDeckDraw { position: 3 }
    );
    drop(guard);
    after
        .persistence
        .set_game_room_status(local_ref, "abandoned")
        .await
        .unwrap();
}
