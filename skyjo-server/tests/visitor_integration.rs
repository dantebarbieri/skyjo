//! Rate limits and room bans follow the visitor, not nginx, which every
//! connection comes from. Skipped without `DATABASE_URL`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, StatusCode};
use axum::routing::post;
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

use skyjo_server::persistence::Persistence;
use skyjo_server::{AppState, AppStateInner};

const NGINX: [u8; 4] = [172, 18, 0, 4];
const ANN: &str = "203.0.113.1";
const BO: &str = "203.0.113.2";

async fn new_state() -> Option<AppState> {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!("Skipping test: DATABASE_URL not set");
        return None;
    };
    let persistence = Persistence::connect(&database_url)
        .await
        .expect("Failed to connect to test database");
    let model_path = std::env::temp_dir().join(format!(
        "skyjo_visitor_test_model_{}.json",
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

/// Create a room (`/api/rooms`) or open a new party from `peer`, with the
/// headers a request can carry.
async fn create(state: &AppState, uri: &str, peer: [u8; 4], real_ip: &str) -> StatusCode {
    Router::new()
        .route("/api/rooms", post(skyjo_server::create_room))
        .route("/api/party/{party_id}", post(skyjo_server::open_party))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            skyjo_server::rate_limit_middleware,
        ))
        .layer(MockConnectInfo(SocketAddr::from((peer, 1))))
        .with_state(state.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .header("x-real-ip", real_ip)
                .header("x-forwarded-for", Uuid::new_v4().to_string())
                .body(Body::from(r#"{"player_name":"Ann","num_players":2}"#))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn visitors_behind_nginx_have_their_own_limits() {
    let Some(state) = new_state().await else {
        return;
    };
    for _ in 0..5 {
        assert_eq!(
            create(&state, "/api/rooms", NGINX, ANN).await,
            StatusCode::OK
        );
    }
    let party = format!("/api/party/{}", Uuid::new_v4());
    for uri in ["/api/rooms", &party] {
        assert_eq!(
            create(&state, uri, NGINX, ANN).await,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(create(&state, uri, NGINX, BO).await, StatusCode::OK);
    }
}

#[tokio::test]
async fn a_made_up_header_does_not_escape_the_limit() {
    let Some(state) = new_state().await else {
        return;
    };
    let mut last = StatusCode::OK;
    for i in 0..6 {
        let made_up = format!("203.0.113.{i}");
        last = create(&state, "/api/rooms", [8, 8, 4, 4], &made_up).await;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

/// A game saved as in progress, with these bans. Returns its id, room code and
/// the session token of its only person.
async fn save_game(state: &AppState, banned: &[&str]) -> (Uuid, String, String) {
    let (code, token, _) = state
        .lobby
        .create_room("Ann".into(), 2, None, 0, 0)
        .unwrap();
    let room = state.lobby.get_room(&code).unwrap();
    let mut room = room.lock().await;
    room.banned_ips = banned.iter().map(|ip| ip.to_string()).collect();
    room.configure_slot(1, "Bot:Greedy").unwrap();
    room.start_game().unwrap();
    let id = room.game_id.unwrap();
    let (seats, config) = room.game_record.clone().unwrap();
    state
        .persistence
        .create_game_room(id, &code, &seats, &config)
        .await
        .unwrap();
    (id, code, token.to_string())
}

struct Server(Child, u16);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Server {
    /// Starts the real server, which brings back the saved games.
    fn start() -> Self {
        let free = || TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
        let (port, admin) = (free().unwrap().port(), free().unwrap());
        let data = std::env::temp_dir().join(format!("skyjo_visitor_test_{port}"));
        let child = Command::new(env!("CARGO_BIN_EXE_skyjo-server"))
            .args(["--port", &port.to_string()])
            .args(["--admin-addr", &admin.to_string()])
            .arg("--data-dir")
            .arg(data)
            .env_remove("ACCOUNTS_INTERNAL_URL")
            .spawn()
            .unwrap();
        let server = Self(child, port);
        for _ in 0..200 {
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return server;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the server did not start");
    }

    /// Status of a WebSocket upgrade that nginx passes on for `visitor`.
    fn upgrade(&self, code: &str, token: &str, visitor: &str) -> u16 {
        let mut stream = TcpStream::connect(("127.0.0.1", self.1)).unwrap();
        write!(
            stream,
            "GET /api/rooms/{code}/ws?token={token} HTTP/1.1\r\nHost: skyjo\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nX-Real-IP: {visitor}\r\n\r\n"
        )
        .unwrap();
        let mut head = [0; 12];
        stream.read_exact(&mut head).unwrap();
        String::from_utf8_lossy(&head[9..]).parse().unwrap()
    }
}

#[tokio::test]
async fn a_ban_keeps_out_one_visitor() {
    let Some(state) = new_state().await else {
        return;
    };
    let (_, code, token) = save_game(&state, &[ANN]).await;
    let server = Server::start();
    assert_eq!(server.upgrade(&code, &token, ANN), 403);
    assert_eq!(server.upgrade(&code, &token, BO), 101);
}

#[tokio::test]
async fn bans_of_the_proxy_are_forgotten() {
    let Some(state) = new_state().await else {
        return;
    };
    let (id, code, _) = save_game(&state, &["172.18.0.4"]).await;
    let mut lobby = skyjo_server::room::Room::new("BANMIG".into(), "Ann".into(), 2, None, 0, 0);
    lobby.banned_ips.push("172.18.0.4".into());
    let store = &state.persistence;
    store
        .save_room_snapshot(&lobby.to_snapshot())
        .await
        .unwrap();

    sqlx::raw_sql(include_str!("../../migrations/010_visitor_bans.sql"))
        .execute(store.pool())
        .await
        .unwrap();

    let after = new_state().await.unwrap();
    skyjo_server::resume::resume_active_rooms(&after).await;
    let room = after.lobby.get_room(&code).unwrap();
    let room = room.lock().await;
    assert_eq!(room.game_id, Some(id));
    assert!(room.banned_ips.is_empty());
    let saved = store.load_all_room_snapshots().await.unwrap();
    let saved = saved.into_iter().find(|s| s.code == "BANMIG").unwrap();
    assert!(saved.banned_ips.is_empty());
    store.delete_room_snapshot("BANMIG").await.unwrap();
}
