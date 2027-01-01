//! Party links (`POST /api/party/{party_id}`): one room per link, for as long
//! as the room lives. Skipped without `DATABASE_URL`.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, StatusCode};
use axum::routing::post;
use http_body_util::BodyExt;
use serde_json::Value;
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

use skyjo_server::error::ServerError;
use skyjo_server::persistence::Persistence;
use skyjo_server::room::{Room, RoomPhase};
use skyjo_server::{AppState, AppStateInner};

async fn new_state() -> Option<AppState> {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!("Skipping test: DATABASE_URL not set");
        return None;
    };
    let persistence = Persistence::connect(&database_url)
        .await
        .expect("Failed to connect to test database");
    let model_path = std::env::temp_dir().join(format!(
        "skyjo_party_test_model_{}.json",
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

fn router(state: &AppState) -> Router {
    Router::new()
        .route("/api/party/{party_id}", post(skyjo_server::open_party))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            skyjo_server::rate_limit_middleware,
        ))
        .layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1))))
        .with_state(state.clone())
}

async fn open(state: &AppState, party: &str, name: &str) -> (StatusCode, Value) {
    let response = router(state)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/party/{party}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "player_name": name }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn first_open_creates_a_default_room_and_the_second_joins_it() {
    let Some(state) = new_state().await else {
        return;
    };
    let party = Uuid::new_v4().to_string();

    let (status, first) = open(&state, &party, "Alice").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["created"], true);
    assert_eq!(first["player_index"], 0);
    let code = first["room_code"].as_str().unwrap();
    let token = first["session_token"].as_str().unwrap();
    assert_eq!(state.lobby.get_session(token), Some((code.to_string(), 0)));

    let (status, second) = open(&state, &party, "Bob").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["created"], false);
    assert_eq!(second["room_code"], code);
    assert_eq!(second["player_index"], 1);

    let room = state.lobby.get_room(code).unwrap();
    let room = room.lock().await;
    assert_eq!(room.creator, 0);
    assert_eq!(room.num_players, 2);
    assert_eq!(room.rules_name, "Standard");
    assert_eq!(room.turn_timer_secs, Some(60));
    assert_eq!(room.players[1].name, "Bob");
}

/// `count` players open the link at the same moment.
async fn open_at_once(
    state: &AppState,
    party: Uuid,
    count: usize,
) -> Vec<Result<(skyjo_server::lobby::NewSeat, bool), ServerError>> {
    let start = Arc::new(tokio::sync::Barrier::new(count));
    let opens: Vec<_> = (0..count)
        .map(|i| {
            let (state, start) = (state.clone(), start.clone());
            tokio::spawn(async move {
                let name = format!("Player {i}");
                let create = || {
                    state
                        .lobby
                        .create_room_as(name.clone(), None, 2, None, 0, 0)
                };
                start.wait().await;
                state
                    .lobby
                    .open_party(party, name.clone(), None, create)
                    .await
            })
        })
        .collect();
    let mut results = Vec::new();
    for open in opens {
        results.push(open.await.unwrap());
    }
    results
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn simultaneous_opens_share_one_room_of_up_to_eight() {
    let Some(state) = new_state().await else {
        return;
    };
    for round in 1..=50 {
        let party = Uuid::new_v4();
        let results = open_at_once(&state, party, 9).await;
        let seated: Vec<_> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        let codes: HashSet<_> = seated.iter().map(|((code, _, _), _)| code).collect();
        let seats: HashSet<_> = seated.iter().map(|((_, _, seat), _)| *seat).collect();
        assert_eq!(codes.len(), 1);
        assert_eq!(seats, (0..8).collect());
        assert_eq!(seated.iter().filter(|(_, created)| *created).count(), 1);
        let refused: Vec<_> = results.iter().filter_map(|r| r.as_ref().err()).collect();
        assert_eq!(refused, [&ServerError::RoomFull]);
        assert_eq!(state.lobby.rooms.len(), round);
        let room = state.lobby.get_room(codes.iter().next().unwrap()).unwrap();
        assert_eq!(room.lock().await.num_players, 8);
    }
}

#[tokio::test]
async fn room_only_grows_when_a_normal_join_would_be_refused() {
    let Some(state) = new_state().await else {
        return;
    };
    let party = Uuid::new_v4().to_string();
    let (_, first) = open(&state, &party, "Alice").await;
    let code = first["room_code"].as_str().unwrap();
    let room = state.lobby.get_room(code).unwrap();
    room.lock().await.configure_slot(1, "Bot:Greedy").unwrap();

    // Like any join, the bot's seat goes first.
    assert_eq!(open(&state, &party, "Bob").await.1["player_index"], 1);
    room.lock().await.players[1].ready = true;
    assert_eq!(open(&state, &party, "Carol").await.1["player_index"], 2);
    // The room code grows the room too, and nobody has to ready up again.
    let (_, seat) = state.lobby.join_room(code, "Dave".into()).await.unwrap();
    assert_eq!(seat, 3);
    let room = room.lock().await;
    assert_eq!(room.num_players, 4);
    assert!(room.players[1].ready);
}

#[tokio::test]
async fn ordinary_rooms_do_not_grow() {
    let Some(state) = new_state().await else {
        return;
    };
    let (code, _, _) = state
        .lobby
        .create_room("Alice".into(), 2, None, 0, 0)
        .unwrap();
    state.lobby.join_room(&code, "Bob".into()).await.unwrap();
    let refused = state.lobby.join_room(&code, "Carol".into()).await;
    assert_eq!(refused.unwrap_err(), ServerError::RoomFull);
}

#[tokio::test]
async fn invalid_party_id_or_name_creates_nothing() {
    let Some(state) = new_state().await else {
        return;
    };
    let (status, body) = open(&state, "not-a-uuid", "Alice").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "PartyLinkInvalid");

    let (status, _) = open(&state, &Uuid::new_v4().to_string(), "  ").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(state.lobby.rooms.is_empty());
    assert!(state.lobby.parties.is_empty());
}

#[tokio::test]
async fn full_or_started_room_returns_the_join_error() {
    let Some(state) = new_state().await else {
        return;
    };
    let party = Uuid::new_v4();
    let code = open_at_once(&state, party, 8).await.remove(0).unwrap().0.0;

    let (status, body) = open(&state, &party.to_string(), "Ninth").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "RoomFull");

    let small = Uuid::new_v4().to_string();
    let (_, first) = open(&state, &small, "Alice").await;
    open(&state, &small, "Bob").await;
    let room = state
        .lobby
        .get_room(first["room_code"].as_str().unwrap())
        .unwrap();
    room.lock().await.phase = RoomPhase::InGame;
    let (status, body) = open(&state, &small, "Carol").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "GameAlreadyStarted");
    assert_eq!(room.lock().await.num_players, 2);
    assert_eq!(
        state
            .lobby
            .get_room(&code)
            .unwrap()
            .lock()
            .await
            .num_players,
        8
    );
}

#[tokio::test]
async fn account_returns_to_its_seat() {
    let Some(state) = new_state().await else {
        return;
    };
    let (party, alice) = (Uuid::new_v4(), Uuid::new_v4());
    let open = || {
        state
            .lobby
            .open_party(party, "Alice".into(), Some(alice), || {
                state
                    .lobby
                    .create_room_as("Alice".into(), Some(alice), 2, None, 0, 0)
            })
    };
    let ((code, _, seat), created) = open().await.unwrap();
    assert!(created);
    assert_eq!(open().await.unwrap(), ((code, None, seat), false));
}

#[tokio::test]
async fn link_makes_a_fresh_room_once_the_old_one_is_gone() {
    let Some(state) = new_state().await else {
        return;
    };
    let party = Uuid::new_v4().to_string();
    let (_, first) = open(&state, &party, "Alice").await;
    state
        .lobby
        .cleanup_stale_rooms(Duration::ZERO, Duration::ZERO);
    assert!(state.lobby.parties.is_empty());

    let (status, second) = open(&state, &party, "Bob").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["created"], true);
    assert_ne!(second["room_code"], first["room_code"]);
}

#[tokio::test]
async fn new_party_rooms_wait_for_a_deploy_but_joins_do_not() {
    let Some(state) = new_state().await else {
        return;
    };
    let party = Uuid::new_v4().to_string();
    open(&state, &party, "Alice").await;
    state.persistence.set_draining(true);

    let (status, body) = open(&state, &Uuid::new_v4().to_string(), "Carol").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"]["code"], "Draining");
    assert_eq!(open(&state, &party, "Bob").await.0, StatusCode::OK);
}

#[tokio::test]
async fn new_party_rooms_count_against_the_creation_limit() {
    let Some(state) = new_state().await else {
        return;
    };
    for _ in 0..5 {
        let (status, _) = open(&state, &Uuid::new_v4().to_string(), "Alice").await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _) = open(&state, &Uuid::new_v4().to_string(), "Alice").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn link_survives_a_restart_in_the_lobby() {
    let Some(before) = new_state().await else {
        return;
    };
    let party = Uuid::new_v4();
    let (_, first) = open(&before, &party.to_string(), "Alice").await;
    open(&before, &party.to_string(), "Bob").await;
    let code = first["room_code"].as_str().unwrap();
    let snapshot = {
        let room = before.lobby.get_room(code).unwrap();
        room.lock().await.to_snapshot()
    };
    before
        .persistence
        .save_room_snapshot(&snapshot)
        .await
        .unwrap();

    let after = new_state().await.unwrap();
    let saved = after
        .persistence
        .load_all_room_snapshots()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.code == code)
        .unwrap();
    assert_eq!(saved.party_id, Some(party));
    after.lobby.restore_room(Room::from_snapshot(saved));
    after.persistence.delete_room_snapshot(code).await.unwrap();

    // The old anonymous sessions are gone, so both players rejoin by link.
    for (name, seat) in [("Bob", 0), ("Alice", 1)] {
        let (status, body) = open(&after, &party.to_string(), name).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["room_code"], code);
        assert_eq!(body["created"], false);
        assert_eq!(body["player_index"], seat);
    }
}

#[tokio::test]
async fn link_survives_a_restart_mid_game() {
    let Some(before) = new_state().await else {
        return;
    };
    let party = Uuid::new_v4().to_string();
    let (_, first) = open(&before, &party, "Alice").await;
    let code = first["room_code"].as_str().unwrap();
    {
        let room = before.lobby.get_room(code).unwrap();
        let mut room = room.lock().await;
        room.configure_slot(1, "Bot:Greedy").unwrap();
        room.start_game().unwrap();
        let (seats, config) = room.game_record.clone().unwrap();
        before
            .persistence
            .create_game_room(room.game_id.unwrap(), code, &seats, &config)
            .await
            .unwrap();
    }

    let after = new_state().await.unwrap();
    skyjo_server::resume::resume_active_rooms(&after).await;
    let (_, body) = open(&after, &party, "Bob").await;
    assert_eq!(body["error"]["code"], "GameAlreadyStarted");
    let token = first["session_token"].as_str().unwrap();
    assert_eq!(after.lobby.get_session(token), Some((code.to_string(), 0)));
}

/// Run the server's disconnect check now, as if `slot` had been away for `secs`.
async fn away(state: &AppState, code: &str, slot: usize, secs: u64) {
    let room = state.lobby.get_room(code).unwrap();
    room.lock().await.players[slot].disconnected_at =
        Some(std::time::Instant::now() - Duration::from_secs(secs));
    skyjo_server::ws::schedule_disconnect_check(room, state.clone(), Duration::ZERO);
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn absent_player_keeps_a_party_lobby_seat_for_ten_minutes() {
    let Some(state) = new_state().await else {
        return;
    };
    let party = Uuid::new_v4().to_string();
    let (_, first) = open(&state, &party, "Alice").await;
    let (_, second) = open(&state, &party, "Bob").await;
    let code = first["room_code"].as_str().unwrap();
    let token = second["session_token"].as_str().unwrap();

    away(&state, code, 1, 590).await;
    assert_eq!(state.lobby.get_session(token), Some((code.to_string(), 1)));

    away(&state, code, 1, 601).await;
    assert_eq!(state.lobby.get_session(token), None);
    let (_, again) = open(&state, &party, "Bob").await;
    assert_eq!(again["room_code"], code);
    assert_eq!(again["player_index"], 1);
    assert_eq!(again["created"], false);
}

#[tokio::test]
async fn absent_party_player_does_not_hold_up_the_game() {
    let Some(state) = new_state().await else {
        return;
    };
    let party = Uuid::new_v4().to_string();
    let (_, first) = open(&state, &party, "Alice").await;
    open(&state, &party, "Bob").await;
    let code = first["room_code"].as_str().unwrap();
    let room = state.lobby.get_room(code).unwrap();

    // The host can put a bot in an absent player's place and start.
    away(&state, code, 1, 120).await;
    {
        let mut room = room.lock().await;
        room.kick_player(1).unwrap();
        room.configure_slot(1, "Bot:Greedy").unwrap();
        room.start_game().unwrap();
    }

    // Once a game runs, the usual minute applies.
    let party = Uuid::new_v4().to_string();
    let (_, first) = open(&state, &party, "Alice").await;
    open(&state, &party, "Bob").await;
    let code = first["room_code"].as_str().unwrap();
    let room = state.lobby.get_room(code).unwrap();
    {
        let mut room = room.lock().await;
        room.players[1].ready = true;
        room.start_game().unwrap();
    }
    away(&state, code, 1, 61).await;
    assert!(room.lock().await.players[1].was_human);
}

#[tokio::test]
async fn ordinary_lobby_seats_are_still_released_after_a_minute() {
    let Some(state) = new_state().await else {
        return;
    };
    let (code, _, _) = state
        .lobby
        .create_room("Alice".into(), 2, None, 0, 0)
        .unwrap();
    let (token, _) = state.lobby.join_room(&code, "Bob".into()).await.unwrap();
    away(&state, &code, 1, 61).await;
    assert_eq!(state.lobby.get_session(token.as_str()), None);
}
