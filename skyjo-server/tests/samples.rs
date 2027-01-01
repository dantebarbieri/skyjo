//! Databases that older versions left behind must always open: see
//! `samples/README.md`. Each is restored into a database of its own, which
//! this build migrates as it would on a deploy. Skipped without
//! `DATABASE_URL`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use game_accounts::client::unix_now;
use game_accounts::fake::FakeAccounts;
use game_accounts::{AccountsClient, Store};
use http_body_util::BodyExt;
use serde::Deserialize;
use sqlx::{Connection, PgConnection};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

use skyjo_core::{ActionNeeded, RandomStrategy};
use skyjo_server::accounts::{Accounts, store_url};
use skyjo_server::admin;
use skyjo_server::persistence::{Persistence, Viewer};
use skyjo_server::resume::{REPLAY_FORMAT, ReplayBundle, resume_active_rooms};
use skyjo_server::room::{Room, RoomPhase};
use skyjo_server::{AppState, AppStateInner};

/// What the sample's generator saw in the games it played.
#[derive(Deserialize)]
struct Manifest {
    migrations: usize,
    finished: Vec<Finished>,
    running: Vec<Running>,
    lobby: Lobby,
    party: Option<Party>,
    share: Option<Share>,
}

#[derive(Deserialize)]
struct Finished {
    kind: String,
    local_ref: Uuid,
    names: Vec<String>,
    final_scores: Vec<i32>,
    account: Option<Uuid>,
    /// Missing before the log of every move (migration 006).
    actions: Option<usize>,
}

impl Finished {
    /// Such a game is kept as a replay, without a score sheet.
    fn on_one_device(&self) -> bool {
        self.kind == "on one device"
    }
}

#[derive(Deserialize)]
struct Running {
    kind: String,
    room_code: String,
    tokens: Vec<Option<String>>,
    names: Vec<String>,
    scores: Vec<i32>,
    round_number: usize,
    needs: String,
    local_ref: Option<Uuid>,
    actions: Option<usize>,
}

#[derive(Deserialize)]
struct Lobby {
    room_code: String,
    /// Whether that version kept it when it stopped.
    saved: bool,
}

#[derive(Deserialize)]
struct Party {
    party_id: Uuid,
    room_code: String,
}

#[derive(Deserialize)]
struct Share {
    url: String,
}

fn samples() -> Vec<(String, PathBuf)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../samples/databases");
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .map(|path| (path.file_stem().unwrap().to_str().unwrap().into(), path))
        .collect();
    found.sort();
    found
}

/// A database of its own for one sample, as it was when the old server stopped.
async fn restore(server_url: &str, name: &str, manifest: &Path) -> String {
    let database = format!("sample_{}", name.replace('-', "_"));
    let mut admin = PgConnection::connect(server_url).await.unwrap();
    for sql in [
        format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"),
        format!("CREATE DATABASE {database}"),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut admin)
            .await
            .unwrap();
    }
    let (base, _) = server_url.rsplit_once('/').unwrap();
    let url = format!("{base}/{database}");
    let dump = std::fs::read(manifest.with_extension("sql.zst")).unwrap();
    let sql = String::from_utf8(zstd::decode_all(dump.as_slice()).unwrap()).unwrap();
    let mut copy = PgConnection::connect(&url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&mut copy)
        .await
        .unwrap();
    url
}

async fn state(url: &str) -> AppState {
    let persistence = Persistence::connect(url).await.unwrap();
    let store = Store::connect(&store_url(url)).await.unwrap();
    let fake = Arc::new(FakeAccounts::default());
    let client = AccountsClient::with_transport(
        &fake.issuer.issuer,
        "skyjo",
        store,
        fake.clone(),
        unix_now(),
    )
    .await
    .unwrap();
    persistence.set_accounts(Arc::new(Accounts::from_client(client)));
    let model = std::env::temp_dir().join(format!("skyjo_samples_{}.json", std::process::id()));
    Arc::new(AppStateInner {
        lobby: skyjo_server::lobby::Lobby::new(100),
        genetic: Arc::new(Mutex::new(
            skyjo_server::genetic::GeneticTrainingState::load_or_new(model),
        )),
        persistence,
        rate_limiter: Arc::new(skyjo_server::rate_limit::RateLimiter::new()),
        jwt_secret: "test-secret".to_string(),
        features: Default::default(),
    })
}

fn step(room: &mut Room) {
    match room.game.as_ref().unwrap().get_action_needed() {
        ActionNeeded::RoundOver { .. } => room.continue_round().unwrap(),
        _ if room.is_current_player_bot() => {
            room.apply_bot_action().unwrap();
        }
        _ => {
            let game = room.game.as_mut().unwrap();
            let seat = game.current_player_index().unwrap();
            let action = game.get_bot_action(&RandomStrategy).unwrap();
            room.apply_action(seat, action).unwrap();
        }
    }
}

fn needs(action: &ActionNeeded) -> String {
    serde_json::to_value(action).unwrap()["type"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The score sheet, the moves and the replay of a finished game.
async fn open_finished(store: &Persistence, sample: &str, game: &Finished) {
    let what = format!("{sample}, {}", game.kind);
    let viewer = Viewer {
        account: game.account,
        user: None,
    };
    if !game.on_one_device() {
        let sheet = store.get_game_detail(game.local_ref, viewer).await.unwrap();
        let totals: Vec<i64> = sheet.players.iter().map(|p| p.final_score.into()).collect();
        let expected: Vec<i64> = game.final_scores.iter().map(|&s| s.into()).collect();
        assert_eq!(totals, expected, "{what}");
        assert_eq!(sheet.yours, game.account.is_some(), "{what}");
        if sheet.yours {
            let names: Vec<_> = sheet.players.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(names, game.names, "{what}");
            assert!(store.can_open_replay(game.local_ref, viewer).await.unwrap());
        }
        let moves = store
            .reconstruct_game_history(game.local_ref)
            .await
            .unwrap();
        assert_eq!(moves.final_scores, game.final_scores, "{what}");
    }

    let bundle = store.load_replay_bundle(game.local_ref).await.unwrap();
    assert_eq!(bundle.is_some(), game.actions.is_some(), "{what}");
    if let Some(json) = bundle {
        let bundle: ReplayBundle = serde_json::from_slice(&json).unwrap();
        assert_eq!(bundle.replay_format, REPLAY_FORMAT, "{what}");
        assert_eq!(bundle.steps.len(), game.actions.unwrap() + 1, "{what}");
        let outcome = bundle.header.outcome.unwrap();
        assert_eq!(outcome.final_scores, game.final_scores, "{what}");
    }
}

/// A game that was interrupted goes on where it was, with everyone's old
/// token, and can be finished.
async fn play_on(state: &AppState, sample: &str, game: &Running) {
    let what = format!("{sample}, {}", game.kind);
    for (seat, token) in game.tokens.iter().enumerate() {
        if let Some(token) = token {
            let session = state.lobby.get_session(token);
            assert_eq!(session, Some((game.room_code.clone(), seat)), "{what}");
        }
    }
    let room = state.lobby.get_room(&game.room_code).unwrap();
    let mut room = room.lock().await;
    assert_eq!(room.game_id, game.local_ref, "{what}");
    assert_eq!(room.action_log.len(), game.actions.unwrap(), "{what}");
    let table = room.game.as_ref().unwrap();
    assert_eq!(needs(&table.get_action_needed()), game.needs, "{what}");
    let now = table.snapshot();
    assert_eq!(now.player_names, game.names, "{what}");
    assert_eq!(now.round_number, game.round_number, "{what}");
    assert_eq!(now.cumulative_scores, game.scores, "{what}");

    while room.phase == RoomPhase::InGame {
        step(&mut room);
        skyjo_server::ws::commit_pending(&mut room, &state.persistence)
            .await
            .unwrap();
    }
    let replay = state
        .persistence
        .load_replay_bundle(game.local_ref.unwrap());
    assert!(replay.await.unwrap().is_some(), "{what}");
}

async fn open_link(state: &AppState, url: &str) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .uri(url)
        .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            1,
        ))))
        .body(Body::empty())
        .unwrap();
    let routes = skyjo_server::shared::routes().with_state(state.clone());
    let response = routes.oneshot(request).await.unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

#[tokio::test]
async fn databases_of_every_older_version_open() {
    let Ok(server_url) = std::env::var("DATABASE_URL") else {
        eprintln!("Skipping test: DATABASE_URL not set");
        return;
    };
    let samples = samples();
    assert!(samples.len() >= 9);
    for (name, path) in samples {
        let manifest: Manifest = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let url = restore(&server_url, &name, &path).await;

        // As the deploy gate sees it, before this build has migrated anything.
        let before = Persistence::connect_read_only(&url).await.unwrap();
        let compat = admin::check_compat(&before).await.unwrap();
        assert_eq!(compat.incompatible, [], "{name}");
        let missing = before.missing_migrations().await.unwrap();
        drop(before);

        let state = state(&url).await;
        let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _migrations")
            .fetch_one(state.persistence.pool())
            .await
            .unwrap();
        assert_eq!(manifest.migrations + missing, applied as usize, "{name}");

        let copy = Persistence::connect_read_only(&url).await.unwrap();
        let report = admin::check_stored(&copy).await.unwrap();
        assert_eq!(report.problems, BTreeMap::new(), "{name}");
        let sheets = manifest.finished.iter().filter(|g| !g.on_one_device());
        assert!(report.finished_games >= sheets.count(), "{name}");
        let replays = manifest.finished.iter().filter(|g| g.actions.is_some());
        assert!(report.stored_replays >= replays.count(), "{name}");
        assert_eq!(report.replay_links, manifest.share.iter().count(), "{name}");
        let logged = manifest.running.iter().filter(|g| g.actions.is_some());
        assert_eq!(report.running_games, logged.count(), "{name}");
        drop(copy);

        for game in &manifest.finished {
            open_finished(&state.persistence, &name, game).await;
        }
        if let Some(share) = &manifest.share {
            let (status, replay) = open_link(&state, &share.url).await;
            assert_eq!(status, StatusCode::OK, "{name}");
            let text = replay.to_string();
            assert!(text.contains("Sample Ada"), "{name}: who shared it");
            assert!(!text.contains("Sample Gus"), "{name}: who did not");
            let missing = format!("/shared/{}", "0".repeat(40));
            let (status, _) = open_link(&state, &missing).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{name}");
        }

        let resumed = resume_active_rooms(&state).await;
        assert_eq!(resumed.len(), report.running_games, "{name}");
        for game in manifest.running.iter().filter(|g| g.actions.is_some()) {
            play_on(&state, &name, game).await;
        }

        let lobbies = state.persistence.load_all_room_snapshots().await.unwrap();
        let saved = |code: &str| lobbies.iter().find(|l| l.code == code);
        let lobby = saved(&manifest.lobby.room_code);
        assert_eq!(lobby.is_some(), manifest.lobby.saved, "{name}");
        if let Some(party) = &manifest.party {
            let lobby = saved(&party.room_code).unwrap();
            assert_eq!(lobby.party_id, Some(party.party_id), "{name}");
        }
    }
}

/// A damaged store is reported, without anything from the data itself.
#[tokio::test]
async fn damage_is_found_and_reported_without_names() {
    let Ok(server_url) = std::env::var("DATABASE_URL") else {
        eprintln!("Skipping test: DATABASE_URL not set");
        return;
    };
    let (name, path) = samples().pop().unwrap();
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let url = restore(&server_url, &format!("{name}-damaged"), &path).await;
    let store = Persistence::connect(&url).await.unwrap();
    for (sql, id) in [
        (
            "UPDATE game_replays SET bundle = '\\x00' WHERE local_ref = $1",
            manifest.finished[0].local_ref,
        ),
        (
            "UPDATE round_scores SET adjusted_score = adjusted_score + 1 WHERE round_id =
             (SELECT min(id) FROM game_rounds WHERE game_id = $1)",
            manifest.finished[1].local_ref,
        ),
        (
            "UPDATE game_actions SET state_hash = '\\x00' WHERE local_ref = $1 AND idx = 2",
            manifest.running[0].local_ref.unwrap(),
        ),
        (
            "UPDATE game_actions SET action = '{\"type\":\"Sample Ann\"}' WHERE local_ref = $1 AND idx = 2",
            manifest.running[1].local_ref.unwrap(),
        ),
        (
            "DELETE FROM game_actions WHERE local_ref = $1 AND idx = 2",
            manifest.finished[2].local_ref,
        ),
    ] {
        let done = sqlx::query(sql).bind(id).execute(store.pool()).await;
        assert!(done.unwrap().rows_affected() > 0, "{sql}");
    }

    let report = admin::check_stored(&Persistence::connect_read_only(&url).await.unwrap())
        .await
        .unwrap();
    let expected = BTreeMap::from([
        ("a stored replay does not open", 1),
        ("a stored replay and its score sheet differ", 1),
        ("a stored replay does not match its log", 1),
        ("a running game cannot be resumed", 2),
    ]);
    assert_eq!(report.problems, expected);
    let printed = serde_json::to_string(&report).unwrap();
    assert!(!printed.contains("Sample"));
    assert!(!printed.contains(&manifest.running[0].room_code));
}
