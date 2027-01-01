//! `POST /api/history/local`: browser-played games (history.md, "Browser-played
//! games"). Needs Postgres (`DATABASE_URL`); skipped without it.

use std::sync::Arc;

use axum::http::StatusCode;
use game_accounts::client::unix_now;
use game_accounts::fake::FakeAccounts;
use game_accounts::{
    AccessClaims, AccountKind, AccountsClient, AccountsEvent, BotProfile, EventEnvelope,
    HistoryEnd, HistorySeatKind, ScoreOrder, Store,
};
use skyjo_core::{
    ActionNeeded, GreedyStrategy, InteractiveGame, PlayerAction, RandomStrategy, StandardRules,
    Strategy,
};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

use skyjo_server::accounts::{Accounts, store_url};
use skyjo_server::lobby::Lobby;
use skyjo_server::persistence::Persistence;

const GAME_ID: &str = "skyjo";

async fn setup() -> Option<(
    Persistence,
    Arc<Accounts>,
    Arc<FakeAccounts>,
    Vec<BotProfile>,
)> {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        eprintln!("Skipping test: DATABASE_URL not set");
        return None;
    };
    let persistence = Persistence::connect(&url).await.unwrap();
    let store = Store::connect(&store_url(&url)).await.unwrap();
    let fake = Arc::new(FakeAccounts::default());
    let bots: Vec<BotProfile> = ["Greedy", "Clearer"]
        .into_iter()
        .map(|strategy| BotProfile {
            strategy: strategy.into(),
            strategy_version: "1".into(),
            account_id: Uuid::new_v4(),
            name: format!("{strategy} Bot"),
        })
        .collect();
    fake.set_bots(bots.clone());
    let now = unix_now();
    let client =
        AccountsClient::with_transport(&fake.issuer.issuer, GAME_ID, store, fake.clone(), now)
            .await
            .unwrap();
    client
        .apply_event(
            EventEnvelope {
                seq: 0,
                event: AccountsEvent::Snapshot {
                    revoked_sids: vec![],
                    suspended_accounts: vec![],
                    keys: fake.issuer.jwks(),
                },
            },
            now,
        )
        .await
        .unwrap();
    let accounts = Arc::new(Accounts::from_client(client));
    persistence.set_accounts(accounts.clone());
    Some((persistence, accounts, fake, bots))
}

fn token(fake: &FakeAccounts, account: Uuid, kind: AccountKind) -> String {
    let now = unix_now();
    fake.issuer.issue(&AccessClaims {
        iss: fake.issuer.issuer.clone(),
        sub: account,
        sid: Uuid::new_v4(),
        aud: GAME_ID.into(),
        kind,
        name: "Alice".into(),
        flag: None,
        iat: now,
        exp: now + 600,
        kv: 1,
    })
}

fn router(persistence: &Persistence) -> axum::Router {
    let state = Arc::new(skyjo_server::AppStateInner {
        lobby: Lobby::new(10),
        genetic: Arc::new(Mutex::new(
            skyjo_server::genetic::GeneticTrainingState::load_or_new(
                std::env::temp_dir().join("skyjo_local_history_test_model.json"),
            ),
        )),
        persistence: persistence.clone(),
        rate_limiter: Arc::new(skyjo_server::rate_limit::RateLimiter::new()),
        jwt_secret: "test-secret".to_string(),
        features: Default::default(),
    });
    axum::Router::new()
        .route(
            "/api/history/local",
            axum::routing::post(skyjo_server::local_history::submit_local_game),
        )
        .route(
            "/api/replays/{local_ref}",
            axum::routing::get(skyjo_server::get_replay_bundle),
        )
        .nest("/api", skyjo_server::shared::routes())
        .with_state(state)
}

async fn call(
    router: &axum::Router,
    method: &str,
    uri: &str,
    bearer: Option<&str>,
    body: Option<&serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut req = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("Content-Type", "application/json");
    if let Some(t) = bearer {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    let body = body.map_or_else(axum::body::Body::empty, |b| {
        axum::body::Body::from(serde_json::to_vec(b).unwrap())
    });
    let res = router
        .clone()
        .oneshot(req.body(body).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

/// Play a local game: seat 0 human (random moves), seats 1-2 bots.
/// `stop_early` leaves it unfinished.
fn played_record(seed: u64, stop_early: bool) -> (serde_json::Value, Vec<i32>) {
    let names = vec!["Alice".to_string(), "Greedy".into(), "Clearer".into()];
    let mut game = InteractiveGame::new(Box::new(StandardRules), 3, names.clone(), seed).unwrap();
    let mut actions: Vec<PlayerAction> = Vec::new();
    loop {
        let action = match game.get_action_needed() {
            ActionNeeded::GameOver { .. } => break,
            ActionNeeded::RoundOver { .. } => PlayerAction::ContinueToNextRound,
            _ => {
                let strategy: &dyn Strategy = match game.current_player_index() {
                    Some(0) => &RandomStrategy,
                    _ => &GreedyStrategy,
                };
                game.get_bot_action(strategy).unwrap()
            }
        };
        game.apply_action(action.clone()).unwrap();
        actions.push(action);
        if stop_early && actions.len() == 20 {
            break;
        }
    }
    let scores = match game.get_action_needed() {
        ActionNeeded::GameOver { final_scores, .. } => final_scores,
        _ => Vec::new(),
    };
    let record = serde_json::json!({
        "config": {
            "num_players": 3,
            "player_names": names,
            "player_types": ["Human", "Bot:Greedy", "Bot:Clearer"],
            "rules": "Standard",
            "seed": seed,
        },
        "actions": actions,
    });
    (record, scores)
}

fn submission(record: serde_json::Value) -> serde_json::Value {
    let now = chrono::Utc::now();
    serde_json::json!({
        "schema": 1,
        "client_game_id": Uuid::new_v4().to_string(),
        "rules_rev": skyjo_core::RULES_REV,
        "engine_build": "skyjo-wasm/test",
        "started_at": (now - chrono::Duration::minutes(10)).to_rfc3339(),
        "ended_at": (now + chrono::Duration::days(1)).to_rfc3339(),
        "human_seat": 0,
        "record": record,
    })
}

async fn deliver(accounts: &Accounts) {
    for _ in 0..8 {
        accounts.client().deliver_once(unix_now()).await.unwrap();
    }
}

#[tokio::test]
async fn stored_then_duplicate_then_conflict_and_delivered() {
    let Some((persistence, accounts, fake, bots)) = setup().await else {
        return;
    };
    let router = router(&persistence);
    let alice = Uuid::new_v4();
    let alice_token = token(&fake, alice, AccountKind::Full);
    let (record, scores) = played_record(42, false);
    let body = submission(record);
    let before = unix_now();

    let (status, json) = call(
        &router,
        "POST",
        "/api/history/local",
        Some(&alice_token),
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["status"], "stored");
    let local_ref: Uuid = json["local_ref"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        local_ref,
        skyjo_server::local_history::local_ref(
            GAME_ID,
            alice,
            body["client_game_id"].as_str().unwrap()
        )
    );
    assert_eq!(json["replay_url"], format!("/replay/{local_ref}"));

    let (status, json) = call(
        &router,
        "POST",
        "/api/history/local",
        Some(&alice_token),
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["status"], "duplicate");
    assert_eq!(json["local_ref"], local_ref.to_string());

    let mut changed = body.clone();
    changed["engine_build"] = "other".into();
    let (status, _) = call(
        &router,
        "POST",
        "/api/history/local",
        Some(&alice_token),
        Some(&changed),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    deliver(&accounts).await;
    let report = fake.history(local_ref).expect("history delivered");
    assert_eq!(report.end, HistoryEnd::Completed);
    assert!(!report.rated);
    assert_eq!(report.pool, "skyjo:casual");
    assert_eq!(report.facets["mode"], "local");
    assert_eq!(report.score_order, Some(ScoreOrder::Asc));
    assert!(report.replay.available);
    assert!(report.ended_at <= unix_now() && report.ended_at >= before);
    assert_eq!(
        report.duration_secs,
        (report.ended_at - report.started_at.unwrap()) as u64
    );
    assert!(report.duration_secs >= 590);
    assert_eq!(report.seats[0].kind, HistorySeatKind::Full);
    assert_eq!(report.seats[0].account_id, Some(alice));
    // Bot profiles are cached in the shared store, so compare against the
    // server's own lookup rather than this test's fresh profiles.
    for (seat, bot) in report.seats[1..].iter().zip(&bots) {
        assert_eq!(seat.kind, HistorySeatKind::Bot);
        let linked = accounts.bot_account(&bot.strategy).await;
        assert!(linked.is_some());
        assert_eq!(seat.account_id, linked);
        assert_eq!(seat.bot.as_ref().unwrap().strategy, bot.strategy);
    }
    for seat in &report.seats {
        let total = scores[seat.seat as usize];
        assert_eq!(seat.score, Some(f64::from(total)));
        let place = 1 + scores.iter().filter(|&&s| s < total).count();
        assert_eq!(seat.place, Some(place as u16));
    }

    // Replay: the submitter only.
    let uri = format!("/api/replays/{local_ref}");
    let (status, bundle) = call(&router, "GET", &uri, Some(&alice_token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        bundle["header"]["outcome"]["final_scores"],
        serde_json::json!(scores)
    );
    let stranger = token(&fake, Uuid::new_v4(), AccountKind::Full);
    assert_eq!(
        call(&router, "GET", &uri, Some(&stranger), None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(&router, "GET", &uri, None, None).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn guests_and_missing_tokens() {
    let Some((persistence, accounts, fake, _)) = setup().await else {
        return;
    };
    let router = router(&persistence);
    let (record, _) = played_record(7, false);
    let body = submission(record);
    let guest = Uuid::new_v4();
    let (status, json) = call(
        &router,
        "POST",
        "/api/history/local",
        Some(&token(&fake, guest, AccountKind::Guest)),
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!({ "status": "ignored" }));
    let r = skyjo_server::local_history::local_ref(
        GAME_ID,
        guest,
        body["client_game_id"].as_str().unwrap(),
    );
    assert_eq!(persistence.local_game_hash(r).await.unwrap(), None);
    deliver(&accounts).await;
    assert!(fake.history(r).is_none());

    assert_eq!(
        call(&router, "POST", "/api/history/local", None, Some(&body))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &router,
            "POST",
            "/api/history/local",
            Some("garbage"),
            Some(&body)
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn illegal_unfinished_and_unsupported_records_are_rejected() {
    let Some((persistence, _accounts, fake, _)) = setup().await else {
        return;
    };
    let router = router(&persistence);
    let alice = token(&fake, Uuid::new_v4(), AccountKind::Full);
    let post = |body: serde_json::Value| {
        let router = router.clone();
        let alice = alice.clone();
        async move {
            call(
                &router,
                "POST",
                "/api/history/local",
                Some(&alice),
                Some(&body),
            )
            .await
        }
    };

    let (unfinished, _) = played_record(3, true);
    let (status, json) = post(submission(unfinished)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(json["error"], "invalid_record");

    let (mut illegal, _) = played_record(3, false);
    illegal["actions"][5] = serde_json::json!({ "type": "ContinueToNextRound" });
    let (status, json) = post(submission(illegal)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(json["error"], "invalid_record");

    let (mut two_humans, _) = played_record(3, false);
    two_humans["config"]["player_types"][1] = "Human".into();
    assert_eq!(
        post(submission(two_humans)).await.1["error"],
        "invalid_record"
    );

    let (record, _) = played_record(3, false);
    let mut wrong_seat = submission(record.clone());
    wrong_seat["human_seat"] = 1.into();
    assert_eq!(post(wrong_seat).await.1["error"], "invalid_record");

    let mut future_rules = submission(record.clone());
    future_rules["rules_rev"] = (skyjo_core::RULES_REV + 1).into();
    let (status, json) = post(future_rules).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(json["error"], "unsupported_rules");

    let mut other_rules = record;
    other_rules["config"]["rules"] = "Chaos".into();
    assert_eq!(
        post(submission(other_rules)).await.1["error"],
        "unsupported_rules"
    );

    assert_eq!(
        post(serde_json::json!({ "schema": 1 })).await.1["error"],
        "invalid_record"
    );
}

#[tokio::test]
async fn submissions_are_rate_limited_per_account() {
    let Some((persistence, _accounts, fake, _)) = setup().await else {
        return;
    };
    let router = router(&persistence);
    let alice = token(&fake, Uuid::new_v4(), AccountKind::Full);
    let junk = serde_json::json!({ "schema": 1 });
    for _ in 0..skyjo_server::local_history::SUBMISSIONS_PER_HOUR {
        let (status, _) = call(
            &router,
            "POST",
            "/api/history/local",
            Some(&alice),
            Some(&junk),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let (status, _) = call(
        &router,
        "POST",
        "/api/history/local",
        Some(&alice),
        Some(&junk),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let bob = token(&fake, Uuid::new_v4(), AccountKind::Full);
    let (status, _) = call(
        &router,
        "POST",
        "/api/history/local",
        Some(&bob),
        Some(&junk),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

/// On a shared device anyone can be a player's or a bot's name, and nothing
/// else the browser sent is repeated either.
#[tokio::test]
async fn a_shared_local_game_repeats_nothing_that_was_typed() {
    let Some((persistence, accounts, fake, _)) = setup().await else {
        return;
    };
    let router = router(&persistence);
    let alice = token(&fake, Uuid::new_v4(), AccountKind::Full);
    for (bots, expected) in [
        (["Typed Benedict", "Mia"], ["Alice", "Computer 2", "Mia"]),
        (["alice", "Greedy"], ["Alice", "Mia", "Greedy"]),
    ] {
        let (record, _) = played_record(42, false);
        let mut body = submission(record);
        body["engine_build"] = "Typed build".into();
        body["note"] = "Typed note".into();
        let config = &mut body["record"]["config"];
        config["mode"] = "Typed mode".into();
        config["player_names"] = serde_json::json!(["Typed Grandma", bots[0], bots[1]]);
        config["player_types"][1] = "Bot:Genetic:Typed generation".into();
        let post = "/api/history/local";
        let (status, json) = call(&router, "POST", post, Some(&alice), Some(&body)).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        let local_ref: Uuid = json["local_ref"].as_str().unwrap().parse().unwrap();
        // The same upload again is still the same game.
        let (_, json) = call(&router, "POST", post, Some(&alice), Some(&body)).await;
        assert_eq!(json["status"], "duplicate");

        let uri = format!("/api/replays/{local_ref}/share");
        let (status, json) = call(&router, "POST", &uri, Some(&alice), None).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        let uri = format!("/api{}", json["url"].as_str().unwrap());
        let (status, copy) = call(&router, "GET", &uri, None, None).await;
        assert_eq!(status, StatusCode::OK, "{copy}");
        assert!(!copy.to_string().contains("Typed"));
        for (i, name) in expected.iter().enumerate() {
            assert_eq!(copy["header"]["seats"][i]["display_name"], *name);
        }
        for step in copy["steps"].as_array().unwrap() {
            assert_eq!(
                step["view_after"]["player_names"],
                serde_json::json!(expected)
            );
        }
        assert_eq!(copy["header"]["seats"][1]["bot_strategy"], "Genetic");

        deliver(&accounts).await;
        let report = fake.history(local_ref).unwrap();
        assert_eq!(report.seats[0].display_name.as_deref(), Some("Alice"));

        // Without the mark, the game is from before names came from the account.
        sqlx::query(
            "UPDATE game_rooms SET config = config #- '{local,account_name}' WHERE local_ref = $1",
        )
        .bind(local_ref)
        .execute(persistence.pool())
        .await
        .unwrap();
        let (_, copy) = call(&router, "GET", &uri, None, None).await;
        assert_eq!(copy["header"]["seats"][0]["display_name"], "Player 1");
    }
}
