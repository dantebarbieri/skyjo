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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_opens_share_one_room() {
    let Some(state) = new_state().await else {
        return;
    };
    for _ in 0..50 {
        let party = Uuid::new_v4();
        let before = state.lobby.rooms.len();
        let opens = ["Alice", "Bob"].map(|name| {
            let state = state.clone();
            tokio::spawn(async move {
                let create = || state.lobby.create_room_as(name.into(), None, 2, None, 0, 0);
                state
                    .lobby
                    .open_party(party, name.into(), None, create)
                    .await
                    .unwrap()
            })
        });
        let mut codes = HashSet::new();
        let mut created = 0;
        for open in opens {
            let ((code, _, _), new) = open.await.unwrap();
            codes.insert(code);
            created += usize::from(new);
        }
        assert_eq!((codes.len(), created), (1, 1));
        assert_eq!(state.lobby.rooms.len(), before + 1);
    }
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
    let party = Uuid::new_v4().to_string();
    let (_, first) = open(&state, &party, "Alice").await;
    open(&state, &party, "Bob").await;

    let (status, body) = open(&state, &party, "Carol").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "RoomFull");

    let room = state
        .lobby
        .get_room(first["room_code"].as_str().unwrap())
        .unwrap();
    room.lock().await.phase = RoomPhase::InGame;
    let (status, body) = open(&state, &party, "Carol").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "GameAlreadyStarted");
    assert_eq!(state.lobby.rooms.len(), 1);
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
