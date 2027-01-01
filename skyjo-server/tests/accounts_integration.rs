//! Shared-accounts integration (design §8.2–§8.4) against the dev-fake
//! accounts transport. Ledger tests need Postgres and are skipped without
//! `DATABASE_URL`; WebSocket `Hello` admission runs on an in-memory store.

use std::sync::Arc;

use game_accounts::client::unix_now;
use game_accounts::fake::FakeAccounts;
use game_accounts::{
    AbandonReason, AccessClaims, AccountKind, AccountsClient, AccountsEvent, BotProfile,
    EventEnvelope, Store, Terminal,
};
use tokio::sync::Mutex;
use uuid::Uuid;

use skyjo_core::{ActionNeeded, RandomStrategy};
use skyjo_server::accounts::{Accounts, admit_hello, should_close, store_url};
use skyjo_server::error::ServerError;
use skyjo_server::features::Features;
use skyjo_server::lobby::Lobby;
use skyjo_server::persistence::Persistence;
use skyjo_server::room::{Room, RoomPhase};
use skyjo_server::ws::{commit_pending, register_game_start};

const GAME_ID: &str = "skyjo";

fn bots() -> Vec<BotProfile> {
    ["Greedy", "Clearer"]
        .into_iter()
        .map(|strategy| BotProfile {
            strategy: strategy.into(),
            strategy_version: "1".into(),
            account_id: Uuid::new_v4(),
            name: format!("{strategy} Bot"),
        })
        .collect()
}

async fn accounts_on(store: Store) -> (Arc<Accounts>, Arc<FakeAccounts>) {
    let fake = Arc::new(FakeAccounts::default());
    fake.set_bots(bots());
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
    (Arc::new(Accounts::from_client(client)), fake)
}

async fn postgres() -> Option<(Persistence, Arc<Accounts>, Arc<FakeAccounts>)> {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        eprintln!("Skipping test: DATABASE_URL not set");
        return None;
    };
    let persistence = Persistence::connect(&url).await.unwrap();
    let store = Store::connect(&store_url(&url)).await.unwrap();
    let (accounts, fake) = accounts_on(store).await;
    persistence.set_accounts(accounts.clone());
    Some((persistence, accounts, fake))
}

fn token(fake: &FakeAccounts, account: Uuid, sid: Uuid) -> String {
    let now = unix_now();
    fake.issuer.issue(&AccessClaims {
        iss: fake.issuer.issuer.clone(),
        sub: account,
        sid,
        aud: GAME_ID.into(),
        kind: AccountKind::Full,
        name: "Alice".into(),
        flag: None,
        iat: now,
        exp: now + 600,
        kv: 1,
    })
}

fn hello(token: &str) -> String {
    serde_json::json!({ "type": "Hello", "token": token }).to_string()
}

/// A started 3-seat room: seat 0 is `human` (an account or anonymous), 1–2 bots.
async fn started_room(
    lobby: &Lobby,
    persistence: &Persistence,
    human: Option<Uuid>,
) -> Arc<Mutex<Room>> {
    let (code, _, _) = lobby
        .create_room_as("Alice".into(), human, 3, None, 0, 0)
        .unwrap();
    let room = lobby.get_room(&code).unwrap();
    {
        let mut guard = room.lock().await;
        guard.configure_slot(1, "Bot:Greedy").unwrap();
        guard.configure_slot(2, "Bot:Clearer").unwrap();
        guard.start_game().unwrap();
        register_game_start(&mut guard, persistence).await.unwrap();
    }
    room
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
async fn account_game_opens_ledger_and_reports_result_atomically() {
    let Some((persistence, accounts, fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let alice = Uuid::new_v4();
    let room = started_room(&lobby, &persistence, Some(alice)).await;
    let mut guard = room.lock().await;
    let game_id = guard.game_id.unwrap();
    assert!(guard.ledger_open);

    let entry = accounts
        .client()
        .store()
        .ledger(game_id)
        .await
        .unwrap()
        .unwrap();
    assert!(entry.terminal.is_none());
    let seats = &entry.open.item.seats;
    assert_eq!(seats[0].account_id, alice);
    assert!(!seats[0].bot);
    let bot_ids: Vec<Uuid> = accounts
        .client()
        .bots()
        .await
        .unwrap()
        .iter()
        .map(|b| b.account_id)
        .collect();
    assert!(seats[1].bot && bot_ids.contains(&seats[1].account_id));
    assert!(seats[2].bot && bot_ids.contains(&seats[2].account_id));

    while step(&mut guard) {
        commit_pending(&mut guard, &persistence).await.unwrap();
    }
    commit_pending(&mut guard, &persistence).await.unwrap();
    assert_eq!(guard.phase, RoomPhase::GameOver);

    let entry = accounts
        .client()
        .store()
        .ledger(game_id)
        .await
        .unwrap()
        .unwrap();
    let Some(Terminal::Result(result)) = entry.terminal.map(|t| t.item) else {
        panic!("final commit must stage the ledger result");
    };
    assert_eq!(result.placements.len(), 3);
    assert!(result.placements.iter().any(|p| p.place == 1));
    assert!(
        persistence
            .load_replay_bundle(game_id)
            .await
            .unwrap()
            .is_some()
    );

    for _ in 0..8 {
        accounts.client().deliver_once(unix_now()).await.unwrap();
    }
    assert!(matches!(
        fake.match_state(game_id).and_then(|m| m.terminal),
        Some(Terminal::Result(_))
    ));
}

#[tokio::test]
async fn forfeited_seat_ranks_last_in_the_result() {
    let Some((persistence, accounts, _fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let room = started_room(&lobby, &persistence, Some(Uuid::new_v4())).await;
    let mut guard = room.lock().await;
    let game_id = guard.game_id.unwrap();

    // Seat 0 forfeits; a second record (e.g. after a reconnect and another
    // drop) keeps the first.
    let at = unix_now();
    persistence.record_forfeit(game_id, 0, at).await.unwrap();
    persistence
        .record_forfeit(game_id, 0, at + 60)
        .await
        .unwrap();
    guard.convert_seat_to_bot(0, skyjo_server::room::RATED_TAKEOVER_STRATEGY);

    while step(&mut guard) {
        commit_pending(&mut guard, &persistence).await.unwrap();
    }
    commit_pending(&mut guard, &persistence).await.unwrap();

    let entry = accounts
        .client()
        .store()
        .ledger(game_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(entry.outcomes.len(), 1);
    assert_eq!(entry.outcomes[0].item.at, at);
    let Some(Terminal::Result(result)) = entry.terminal.map(|t| t.item) else {
        panic!("final commit must stage the ledger result");
    };
    let seat0 = result.placements.iter().find(|p| p.seat == 0).unwrap();
    assert_eq!(seat0.place, 3, "the forfeiter ranks below both non-leavers");
}

#[tokio::test]
async fn anonymous_game_is_not_reported() {
    let Some((persistence, accounts, _fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let room = started_room(&lobby, &persistence, None).await;
    let guard = room.lock().await;
    assert!(!guard.ledger_open);
    let game_id = guard.game_id.unwrap();
    assert!(
        accounts
            .client()
            .store()
            .ledger(game_id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn recovery_abandons_games_that_did_not_resume() {
    let Some((persistence, accounts, _fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let lost = started_room(&lobby, &persistence, Some(Uuid::new_v4())).await;
    let resumed = started_room(&lobby, &persistence, Some(Uuid::new_v4())).await;
    let lost_id = lost.lock().await.game_id.unwrap();
    let resumed_id = resumed.lock().await.game_id.unwrap();

    // Simulated restart: only `resumed` came back.
    accounts.recover(&[resumed_id]).await;

    let lost_entry = accounts
        .client()
        .store()
        .ledger(lost_id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        lost_entry.terminal.map(|t| t.item),
        Some(Terminal::Abandon {
            reason: AbandonReason::Unrecoverable
        })
    ));
    let resumed_entry = accounts
        .client()
        .store()
        .ledger(resumed_id)
        .await
        .unwrap()
        .unwrap();
    assert!(resumed_entry.terminal.is_none());
    assert!(accounts.has_match(resumed_id).await);
}

async fn memory_accounts() -> (Arc<Accounts>, Arc<FakeAccounts>) {
    accounts_on(Store::connect("sqlite::memory:").await.unwrap()).await
}

fn account_room(lobby: &Lobby, account: Uuid) -> Arc<Mutex<Room>> {
    let (code, session, _) = lobby
        .create_room_as("Alice".into(), Some(account), 2, None, 0, 0)
        .unwrap();
    assert!(session.is_none(), "account seats get no room session token");
    lobby.get_room(&code).unwrap()
}

#[tokio::test]
async fn hello_admits_the_accounts_seat() {
    let (accounts, fake) = memory_accounts().await;
    let lobby = Lobby::new(10);
    let alice = Uuid::new_v4();
    let room = account_room(&lobby, alice);
    let frame = hello(&token(&fake, alice, Uuid::new_v4()));
    let (seat, player) = admit_hello(&accounts, &room, async { Some(frame) })
        .await
        .unwrap();
    assert_eq!(seat, 0);
    assert_eq!(player.id, alice);
}

#[tokio::test]
async fn hello_rejects_strangers_and_bad_frames() {
    let (accounts, fake) = memory_accounts().await;
    let lobby = Lobby::new(10);
    let room = account_room(&lobby, Uuid::new_v4());

    let stranger = hello(&token(&fake, Uuid::new_v4(), Uuid::new_v4()));
    let rejected = admit_hello(&accounts, &room, async { Some(stranger) }).await;
    assert!(matches!(rejected, Err(ServerError::Unauthorized)));

    for frame in [
        Some(r#"{"type":"Action"}"#.to_string()),
        Some(hello("not-a-jwt")),
        None,
    ] {
        let rejected = admit_hello(&accounts, &room, async { frame }).await;
        assert!(matches!(rejected, Err(ServerError::Unauthorized)));
    }
}

#[tokio::test]
async fn rejoin_by_account_returns_the_same_seat() {
    let lobby = Lobby::new(10);
    let alice = Uuid::new_v4();
    let bob = Uuid::new_v4();
    let room = account_room(&lobby, alice);
    let code = room.lock().await.code.clone();
    let (_, bob_seat) = lobby
        .join_room_as(&code, "Bob".into(), Some(bob))
        .await
        .unwrap();
    let (_, again) = lobby
        .join_room_as(&code, "Bob".into(), Some(bob))
        .await
        .unwrap();
    assert_eq!(bob_seat, again);
    let mine = lobby.rooms_for_account(bob).await;
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].0, code);
    assert_eq!(mine[0].1, bob_seat);
}

#[tokio::test]
async fn revocation_closes_only_the_revoked_session() {
    let (accounts, fake) = memory_accounts().await;
    let alice = Uuid::new_v4();
    let sid = Uuid::new_v4();
    let player = accounts.verify(&token(&fake, alice, sid)).unwrap();
    let verifier = accounts.client().verifier();

    let other = EventEnvelope {
        seq: 1,
        event: AccountsEvent::Revoked {
            sid: Uuid::new_v4(),
            until: unix_now() + 600,
        },
    };
    assert!(!should_close(verifier, &player, Some(&other)));
    let mine = EventEnvelope {
        seq: 2,
        event: AccountsEvent::Revoked {
            sid,
            until: unix_now() + 600,
        },
    };
    assert!(should_close(verifier, &player, Some(&mine)));
    let suspended = EventEnvelope {
        seq: 3,
        event: AccountsEvent::Suspended { account_id: alice },
    };
    assert!(should_close(verifier, &player, Some(&suspended)));
}

// ── Game history (history.md) ──────────────────────────────────────

use game_accounts::{HistoryEnd, HistorySeatKind, ScoreOrder, SeatEnd, SeatResult};

fn guest_token(fake: &FakeAccounts, account: Uuid) -> String {
    let now = unix_now();
    fake.issuer.issue(&AccessClaims {
        iss: fake.issuer.issuer.clone(),
        sub: account,
        sid: Uuid::new_v4(),
        aud: GAME_ID.into(),
        kind: AccountKind::Guest,
        name: "Guest".into(),
        flag: None,
        iat: now,
        exp: now + 600,
        kv: 1,
    })
}

/// A started 3-seat room: seat 0 `owner` (with `kind`), seat 1 an anonymous
/// human, seat 2 a Greedy bot.
async fn mixed_room(
    lobby: &Lobby,
    persistence: &Persistence,
    owner: Option<(Uuid, AccountKind)>,
) -> Arc<Mutex<Room>> {
    let (code, _, _) = lobby
        .create_room_as("Alice".into(), owner.as_ref().map(|o| o.0), 3, None, 0, 0)
        .unwrap();
    lobby.join_room_as(&code, "Bob".into(), None).await.unwrap();
    let room = lobby.get_room(&code).unwrap();
    {
        let mut guard = room.lock().await;
        if let Some((id, kind)) = owner {
            guard.note_account_kind(id, kind);
        }
        guard.configure_slot(2, "Bot:Greedy").unwrap();
        for p in guard.players.iter_mut() {
            p.ready = true;
        }
        guard.start_game().unwrap();
        register_game_start(&mut guard, persistence).await.unwrap();
    }
    room
}

async fn play_out(guard: &mut Room, persistence: &Persistence) {
    while step(guard) {
        commit_pending(guard, persistence).await.unwrap();
    }
    commit_pending(guard, persistence).await.unwrap();
    assert_eq!(guard.phase, RoomPhase::GameOver);
}

async fn deliver(accounts: &Accounts) {
    for _ in 0..8 {
        accounts.client().deliver_once(unix_now()).await.unwrap();
    }
}

#[tokio::test]
async fn finished_game_reports_history_with_every_seat_kind() {
    let Some((persistence, accounts, fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let alice = Uuid::new_v4();
    let room = mixed_room(&lobby, &persistence, Some((alice, AccountKind::Full))).await;
    let mut guard = room.lock().await;
    let game_id = guard.game_id.unwrap();
    assert!(
        !guard.ledger_open,
        "an anonymous seat means no ledger match"
    );
    play_out(&mut guard, &persistence).await;
    let ActionNeeded::GameOver { final_scores, .. } =
        guard.game.as_ref().unwrap().get_action_needed()
    else {
        panic!("game over");
    };
    // Staged in the same transaction as the final commit.
    assert!(
        accounts
            .client()
            .store()
            .history_report(game_id)
            .await
            .unwrap()
            .is_some()
    );
    deliver(&accounts).await;
    let report = fake.history(game_id).expect("history delivered");
    assert_eq!(report.end, HistoryEnd::Completed);
    assert_eq!(report.score_order, Some(ScoreOrder::Asc));
    assert!(!report.rated);
    assert!(report.replay.available);
    assert_eq!(report.rules_version, skyjo_core::RULES_REV.to_string());
    assert_eq!(report.moves, guard.action_log.len() as u64);
    let kinds: Vec<_> = report.seats.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        vec![
            HistorySeatKind::Full,
            HistorySeatKind::Anonymous,
            HistorySeatKind::Bot
        ]
    );
    assert_eq!(report.seats[0].account_id, Some(alice));
    assert_eq!(report.seats[1].account_id, None);
    assert_eq!(report.seats[2].bot.as_ref().unwrap().strategy, "Greedy");
    assert!(report.seats[2].bot.as_ref().unwrap().difficulty.is_none());
    let best = *final_scores.iter().min().unwrap();
    let winners = final_scores.iter().filter(|&&s| s == best).count();
    for seat in &report.seats {
        let total = final_scores[seat.seat as usize];
        assert_eq!(seat.score, Some(f64::from(total)));
        assert_eq!(seat.scores["total"], f64::from(total));
        let expected_place = 1 + final_scores.iter().filter(|&&s| s < total).count();
        assert_eq!(seat.place, Some(expected_place as u16));
        assert_eq!(seat.end, SeatEnd::Completed);
        let expected = match (total == best, winners) {
            (true, 1) => SeatResult::Win,
            (true, _) => SeatResult::Draw,
            _ => SeatResult::Loss,
        };
        assert_eq!(seat.result, expected);
    }
}

#[tokio::test]
async fn forfeit_is_reported_as_forfeit_and_opponent_forfeit() {
    let Some((persistence, accounts, fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let room = started_room(&lobby, &persistence, Some(Uuid::new_v4())).await;
    let mut guard = room.lock().await;
    let game_id = guard.game_id.unwrap();
    // A human action first, then seat 0 forfeits and the bot takes over.
    while guard.game.as_ref().unwrap().current_player_index() != Some(0) {
        step(&mut guard);
    }
    step(&mut guard);
    commit_pending(&mut guard, &persistence).await.unwrap();
    persistence
        .record_forfeit(game_id, 0, unix_now())
        .await
        .unwrap();
    guard.convert_seat_to_bot(0, skyjo_server::room::RATED_TAKEOVER_STRATEGY);
    play_out(&mut guard, &persistence).await;
    deliver(&accounts).await;
    let report = fake.history(game_id).expect("history delivered");
    assert_eq!(report.end, HistoryEnd::Completed);
    assert_eq!(report.seats[0].end, SeatEnd::Forfeit);
    assert_eq!(report.seats[0].result, SeatResult::Loss);
    assert_eq!(report.seats[0].place, Some(3));
    assert_eq!(report.seats[0].kind, HistorySeatKind::Full);
    assert!(
        report.seats[1..]
            .iter()
            .all(|s| s.end == SeatEnd::OpponentForfeit)
    );
}

#[tokio::test]
async fn abandoned_game_reports_no_result() {
    let Some((persistence, accounts, fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let room = mixed_room(
        &lobby,
        &persistence,
        Some((Uuid::new_v4(), AccountKind::Full)),
    )
    .await;
    let game_id = {
        let mut guard = room.lock().await;
        for _ in 0..12 {
            step(&mut guard);
            commit_pending(&mut guard, &persistence).await.unwrap();
        }
        guard.game_id.unwrap()
    };
    persistence
        .set_game_room_status(game_id, "abandoned")
        .await
        .unwrap();
    persistence.report_abandoned_history(game_id).await;
    deliver(&accounts).await;
    let report = fake.history(game_id).expect("history delivered");
    assert_eq!(report.end, HistoryEnd::Abandoned);
    assert!(!report.replay.available);
    for seat in &report.seats {
        assert_eq!(seat.result, SeatResult::None);
        assert_eq!(seat.end, SeatEnd::Abandoned);
        assert_eq!(seat.place, None);
    }
}

#[tokio::test]
async fn guest_only_and_logged_out_games_are_not_reported() {
    let Some((persistence, accounts, fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let guest = mixed_room(
        &lobby,
        &persistence,
        Some((Uuid::new_v4(), AccountKind::Guest)),
    )
    .await;
    let anon = mixed_room(&lobby, &persistence, None).await;
    let mut ids = Vec::new();
    for room in [guest, anon] {
        let mut guard = room.lock().await;
        play_out(&mut guard, &persistence).await;
        ids.push(guard.game_id.unwrap());
    }
    deliver(&accounts).await;
    for id in ids {
        assert!(fake.history(id).is_none());
        assert!(
            accounts
                .client()
                .store()
                .history_report(id)
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn failed_final_commit_stages_no_history() {
    let Some((persistence, accounts, _fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let room = mixed_room(
        &lobby,
        &persistence,
        Some((Uuid::new_v4(), AccountKind::Full)),
    )
    .await;
    let mut guard = room.lock().await;
    let game_id = guard.game_id.unwrap();
    // Stop before the final commit.
    while step(&mut guard) && guard.phase != RoomPhase::GameOver {
        commit_pending(&mut guard, &persistence).await.unwrap();
    }
    assert_eq!(guard.phase, RoomPhase::GameOver);
    // Re-sending an already committed action violates the log's key, so
    // the whole final transaction (history included) rolls back.
    let (seats, config) = guard.game_record.clone().unwrap();
    let dup = vec![guard.action_log[0].clone()];
    let result = persistence
        .commit_game_actions_with_result(
            game_id,
            &dup,
            skyjo_server::persistence::FinalCommit {
                bundle: None,
                final_scores: &[1, 2, 3],
                rounds: 1,
                moves: 1,
                ledger: false,
                history: Some((&seats, &config)),
            },
        )
        .await;
    assert!(result.is_err());
    assert!(
        accounts
            .client()
            .store()
            .history_report(game_id)
            .await
            .unwrap()
            .is_none()
    );
    // The real final commit then stages it.
    commit_pending(&mut guard, &persistence).await.unwrap();
    assert!(
        accounts
            .client()
            .store()
            .history_report(game_id)
            .await
            .unwrap()
            .is_some()
    );
}
// ── Replay access ──────────────────────────────────────────────────

async fn replay_status(
    persistence: &Persistence,
    local_ref: Uuid,
    bearer: Option<&str>,
) -> axum::http::StatusCode {
    use tower::ServiceExt;
    let state = Arc::new(skyjo_server::AppStateInner {
        lobby: Lobby::new(10),
        genetic: Arc::new(Mutex::new(
            skyjo_server::genetic::GeneticTrainingState::load_or_new(
                std::env::temp_dir().join("skyjo_history_test_model.json"),
            ),
        )),
        persistence: persistence.clone(),
        rate_limiter: Arc::new(skyjo_server::rate_limit::RateLimiter::new()),
        jwt_secret: "test-secret".to_string(),
        features: Default::default(),
    });
    let router = axum::Router::new()
        .route(
            "/api/replays/{local_ref}",
            axum::routing::get(skyjo_server::get_replay_bundle),
        )
        .with_state(state);
    let mut req = axum::http::Request::builder().uri(format!("/api/replays/{local_ref}"));
    if let Some(token) = bearer {
        req = req.header("Authorization", format!("Bearer {token}"));
    }
    router
        .oneshot(req.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn replay_requires_a_seated_account() {
    use axum::http::StatusCode;
    let Some((persistence, _accounts, fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let alice = Uuid::new_v4();
    let room = mixed_room(&lobby, &persistence, Some((alice, AccountKind::Full))).await;
    let mut guard = room.lock().await;
    let game_id = guard.game_id.unwrap();
    let alice_token = token(&fake, alice, Uuid::new_v4());
    step(&mut guard);
    commit_pending(&mut guard, &persistence).await.unwrap();
    assert_eq!(
        replay_status(&persistence, game_id, Some(&alice_token)).await,
        StatusCode::NOT_FOUND,
        "live game"
    );
    play_out(&mut guard, &persistence).await;
    assert_eq!(
        replay_status(&persistence, game_id, Some(&alice_token)).await,
        StatusCode::OK
    );
    assert_eq!(
        replay_status(&persistence, game_id, None).await,
        StatusCode::NOT_FOUND
    );
    let stranger = token(&fake, Uuid::new_v4(), Uuid::new_v4());
    assert_eq!(
        replay_status(&persistence, game_id, Some(&stranger)).await,
        StatusCode::NOT_FOUND
    );
    let guest = guest_token(&fake, Uuid::new_v4());
    assert_eq!(
        replay_status(&persistence, game_id, Some(&guest)).await,
        StatusCode::NOT_FOUND
    );

    let anon = mixed_room(&lobby, &persistence, None).await;
    let mut anon = anon.lock().await;
    play_out(&mut anon, &persistence).await;
    assert_eq!(
        replay_status(&persistence, anon.game_id.unwrap(), None).await,
        StatusCode::OK
    );
}

// ── Leaderboard privacy ────────────────────────────────────────────

const JWT_SECRET: &str = "test-secret";

fn leaderboard_router(persistence: &Persistence) -> axum::Router {
    let features = Features {
        game_list: true,
        ..Features::default()
    };
    leaderboard_router_with(persistence, features)
}

fn leaderboard_router_with(persistence: &Persistence, features: Features) -> axum::Router {
    use axum::routing::get;
    let state = Arc::new(skyjo_server::AppStateInner {
        lobby: Lobby::new(10),
        genetic: Arc::new(Mutex::new(
            skyjo_server::genetic::GeneticTrainingState::load_or_new(
                std::env::temp_dir().join("skyjo_leaderboard_test_model.json"),
            ),
        )),
        persistence: persistence.clone(),
        rate_limiter: Arc::new(skyjo_server::rate_limit::RateLimiter::new()),
        jwt_secret: JWT_SECRET.to_string(),
        features,
    });
    axum::Router::new()
        .route("/api/games", get(skyjo_server::leaderboard::list_games))
        .route(
            "/api/games/{id}",
            get(skyjo_server::leaderboard::get_game_detail),
        )
        .route(
            "/api/games/{id}/replay",
            get(skyjo_server::leaderboard::get_game_replay),
        )
        .with_state(state)
}

async fn get_text(
    router: &axum::Router,
    uri: &str,
    bearer: Option<&str>,
) -> (axum::http::StatusCode, String) {
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder().uri(uri);
    if let Some(token) = bearer {
        req = req.header("Authorization", format!("Bearer {token}"));
    }
    let res = router
        .clone()
        .oneshot(req.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

async fn public_id(persistence: &Persistence, game_id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT public_id FROM games WHERE id = $1")
        .bind(game_id)
        .fetch_one(persistence.pool())
        .await
        .unwrap()
}

/// Whether `bearer` may open the replay; the detail's flag must agree with the
/// replay endpoint, and a refusal must look like a missing game.
async fn may_open(router: &axum::Router, public_id: Uuid, bearer: Option<&str>) -> bool {
    use axum::http::StatusCode;
    let (status, body) = get_text(router, &format!("/api/games/{public_id}"), bearer).await;
    assert_eq!(status, StatusCode::OK, "the score sheet stays public");
    let detail: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(!detail["rounds"].as_array().unwrap().is_empty());
    let (status, body) = get_text(router, &format!("/api/games/{public_id}/replay"), bearer).await;
    let opened = status == StatusCode::OK;
    if !opened {
        let missing = format!("/api/games/{}/replay", Uuid::new_v4());
        assert_eq!((status, body), get_text(router, &missing, bearer).await);
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    assert_eq!(detail["can_replay"], opened);
    opened
}

/// Save a finished room game to the leaderboard, as the WebSocket handler does.
async fn save_to_leaderboard(room: &Room, persistence: &Persistence) -> Uuid {
    let game_id = room.game_id.unwrap();
    let (seats, _) = room.game_record.as_ref().unwrap();
    let players: Vec<_> = seats
        .iter()
        .map(|s| {
            let strategy = match &s.slot_type {
                skyjo_server::messages::PlayerSlotType::Bot { strategy } => Some(strategy.as_str()),
                _ => None,
            };
            (s.seat, s.name.as_str(), s.user_id, strategy)
        })
        .collect();
    let history = room.game.as_ref().unwrap().build_history();
    persistence
        .save_complete_game(game_id, &room.code, "Standard", Some(1), &history, &players)
        .await
        .unwrap();
    public_id(persistence, game_id).await
}

fn bot_history() -> skyjo_core::GameHistory {
    let mut room = Room::new("BOTS22".into(), "Alice".into(), 2, None, 0, 0);
    room.configure_slot(1, "Bot:Greedy").unwrap();
    room.start_game().unwrap();
    while step(&mut room) {}
    room.game.as_ref().unwrap().build_history()
}

/// A finished game without a `game_rooms` row, from before games had one.
async fn save_old_game(
    persistence: &Persistence,
    players: &[(usize, &str, Option<Uuid>, Option<&str>)],
) -> (Uuid, Uuid) {
    let game_id = Uuid::new_v4();
    persistence
        .save_complete_game(
            game_id,
            "OLD234",
            "Standard",
            Some(1),
            &bot_history(),
            players,
        )
        .await
        .unwrap();
    (game_id, public_id(persistence, game_id).await)
}

async fn legacy_user(persistence: &Persistence) -> (Uuid, String) {
    let user = skyjo_server::auth::create_user(
        persistence.pool(),
        &format!("lb_{}", Uuid::new_v4().simple()),
        "password123",
        "Legacy",
        skyjo_server::auth::PermissionLevel::User,
    )
    .await
    .unwrap();
    let token = skyjo_server::auth::create_access_token(&user, JWT_SECRET).unwrap();
    (user.id, token)
}

#[tokio::test]
async fn leaderboard_replay_opens_only_for_seated_accounts() {
    let Some((persistence, _accounts, fake)) = postgres().await else {
        return;
    };
    let router = leaderboard_router(&persistence);
    let lobby = Lobby::new(10);
    let stranger = token(&fake, Uuid::new_v4(), Uuid::new_v4());
    let other_guest = guest_token(&fake, Uuid::new_v4());
    for kind in [AccountKind::Full, AccountKind::Guest] {
        let id = Uuid::new_v4();
        let own = match kind {
            AccountKind::Guest => guest_token(&fake, id),
            _ => token(&fake, id, Uuid::new_v4()),
        };
        let room = mixed_room(&lobby, &persistence, Some((id, kind))).await;
        let mut guard = room.lock().await;
        play_out(&mut guard, &persistence).await;
        let public_id = save_to_leaderboard(&guard, &persistence).await;

        assert!(may_open(&router, public_id, Some(&own)).await);
        assert!(!may_open(&router, public_id, None).await);
        assert!(!may_open(&router, public_id, Some("not-a-token")).await);
        assert!(!may_open(&router, public_id, Some(&stranger)).await);
        assert!(!may_open(&router, public_id, Some(&other_guest)).await);

        // The seed and deck of an unfinished game stay private to everyone.
        persistence
            .update_game_state(guard.game_id.unwrap(), "in_progress")
            .await
            .unwrap();
        assert!(!may_open(&router, public_id, Some(&own)).await);
    }
}

#[tokio::test]
async fn leaderboard_replay_of_an_anonymous_game_is_closed_but_its_link_works() {
    let Some((persistence, _accounts, fake)) = postgres().await else {
        return;
    };
    let router = leaderboard_router(&persistence);
    let lobby = Lobby::new(10);
    let room = mixed_room(&lobby, &persistence, None).await;
    let mut guard = room.lock().await;
    play_out(&mut guard, &persistence).await;
    let public_id = save_to_leaderboard(&guard, &persistence).await;
    let account = token(&fake, Uuid::new_v4(), Uuid::new_v4());
    assert!(!may_open(&router, public_id, None).await);
    assert!(!may_open(&router, public_id, Some(&account)).await);
    assert_eq!(
        replay_status(&persistence, guard.game_id.unwrap(), None).await,
        axum::http::StatusCode::OK
    );
    assert_eq!(
        replay_status(&persistence, public_id, None).await,
        axum::http::StatusCode::NOT_FOUND
    );
}

/// What someone can read about games in the list and the score sheets.
async fn public_text(router: &axum::Router, ids: &[Uuid], bearer: Option<&str>) -> String {
    let (status, mut text) = get_text(router, "/api/games?per_page=100", bearer).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let list: serde_json::Value = serde_json::from_str(&text).unwrap();
    // Other tests save games with the same names.
    text = list["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| ids.iter().any(|id| g["id"] == id.to_string()))
        .map(|g| g.to_string())
        .collect();
    for id in ids {
        assert!(text.contains(&id.to_string()));
        for page in ["", "/replay"] {
            let uri = format!("/api/games/{id}{page}");
            text += &get_text(router, &uri, bearer).await.1;
        }
    }
    text
}

/// The listed games a query finds, by public id.
async fn found(router: &axum::Router, query: &str, bearer: Option<&str>) -> Vec<String> {
    let uri = format!("/api/games?per_page=100&{query}");
    let (status, text) = get_text(router, &uri, bearer).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{query}");
    let list: serde_json::Value = serde_json::from_str(&text).unwrap();
    let games = list["games"].as_array().unwrap();
    assert!(games.len() == 100 || list["total"] == games.len());
    games
        .iter()
        .map(|g| g["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn names_are_only_in_the_callers_own_games() {
    let Some((persistence, _accounts, fake)) = postgres().await else {
        return;
    };
    let router = leaderboard_router(&persistence);
    let lobby = Lobby::new(10);
    let owner = Uuid::new_v4();
    let room = mixed_room(&lobby, &persistence, Some((owner, AccountKind::Full))).await;
    let mut guard = room.lock().await;
    play_out(&mut guard, &persistence).await;
    let room_game = save_to_leaderboard(&guard, &persistence).await;
    let bot = guard.players[2].name.clone();

    let (user, legacy) = legacy_user(&persistence).await;
    let tag = Uuid::new_v4().simple().to_string();
    let [ada, ben, cleo, dora] = ["Ada", "Ben", "Cleo", "Dora"].map(|n| format!("{n}{tag}"));
    let stand_in = format!("{cleo} (Bot)");
    let genetic = format!("Genetic:{dora}");
    let (_, old_game) = save_old_game(
        &persistence,
        &[
            (0, &ada, Some(user), None),
            (1, &stand_in, None, Some("Greedy")),
        ],
    )
    .await;
    // Nobody can prove to be Ben, and a host typed a bot's name and strategy.
    let (_, typed_game) = save_old_game(
        &persistence,
        &[(0, &ben, None, None), (1, &dora, None, Some(&genetic))],
    )
    .await;
    let (_, bot_game) = save_old_game(
        &persistence,
        &[
            (0, "Mia", None, Some("Greedy")),
            (1, &stand_in, None, Some("Greedy")),
        ],
    )
    .await;
    let ids = [room_game, old_game, typed_game, bot_game];
    let secrets = [tag.as_str(), "Alice", "Bob", &guard.code, "OLD234"];

    let own = token(&fake, owner, Uuid::new_v4());
    let stranger = token(&fake, Uuid::new_v4(), Uuid::new_v4());
    for bearer in [None, Some("not-a-token"), Some(stranger.as_str())] {
        let text = public_text(&router, &ids, bearer).await;
        for secret in secrets {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        for shown in ["Player 1", "Player 2", "Computer 2", "\"Mia\"", &bot] {
            assert!(text.contains(shown), "{shown} not in {text}");
        }
        let day = |text: &str| text.matches("T00:00:00Z").count();
        assert_eq!(day(&text), 8, "only the day: {text}");
        assert!(!text.contains("\"yours\":true") && !text.contains("your_score"));
        for name in [&ada, &ben, &cleo, &dora, &format!("Bot ({genetic})")] {
            for name in [name.clone(), format!("{name} (Bot)")] {
                let query = format!("player_name={}", name.replace(' ', "%20"));
                assert!(found(&router, &query, bearer).await.is_empty(), "{name}");
            }
        }
        for name in ["Alice", "Bob"] {
            let games = found(&router, &format!("player_name={name}"), bearer).await;
            assert!(!games.contains(&room_game.to_string()));
        }
        let uri = "/api/games?mine=true";
        let (status, body) = get_text(&router, uri, bearer).await;
        if bearer == Some(&stranger) {
            assert!(body.contains("\"total\":0"));
        } else {
            assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        }
    }
    let games = found(&router, "player_name=Mia", None).await;
    assert!(games.contains(&bot_game.to_string()));

    // Without the list, pages from before get an empty one, or only the caller's own games.
    let off = leaderboard_router_with(&persistence, Features::default());
    for bearer in [None, Some(stranger.as_str())] {
        for query in ["", "player_name=Mia"] {
            assert!(found(&off, query, bearer).await.is_empty());
        }
    }
    for (bearer, mine) in [(&own, room_game), (&legacy, old_game)] {
        for query in ["", "mine=true"] {
            assert_eq!(found(&off, query, Some(bearer)).await, [mine.to_string()]);
        }
    }
    for id in &ids {
        // Score sheets still open from their links.
        let uri = format!("/api/games/{id}");
        assert_eq!(get_text(&off, &uri, None).await.0, 200);
    }

    // Each person sees their own game as it was, and no other.
    for (bearer, mine, names, others) in [
        (&own, room_game, ["Alice", "Bob"], [&ada, &ben]),
        (&legacy, old_game, [&ada, &stand_in], [&ben, &dora]),
    ] {
        let text = public_text(&router, &ids, Some(bearer)).await;
        for name in names {
            assert!(text.contains(name), "{name} not in {text}");
            let query = format!("player_name={}", name.replace(' ', "%20"));
            let games = found(&router, &query, Some(bearer)).await;
            assert_eq!(games, [mine.to_string()]);
        }
        for name in others {
            assert!(!text.contains(name.as_str()), "{name} in {text}");
            let query = format!("player_name={name}");
            assert!(found(&router, &query, Some(bearer)).await.is_empty());
        }
        let games = found(&router, "mine=true", Some(bearer)).await;
        assert_eq!(games, [mine.to_string()]);
    }
    let games = found(&router, &format!("user_id={user}"), Some(&legacy)).await;
    assert_eq!(games, [old_game.to_string()]);
}

#[tokio::test]
async fn a_bot_name_finds_no_person_who_used_it() {
    let Some((persistence, _accounts, _fake)) = postgres().await else {
        return;
    };
    let router = leaderboard_router(&persistence);
    let (_, person) = save_old_game(
        &persistence,
        &[
            (0, "Mia 77", None, None),
            (1, "Leo 77", None, Some("Greedy")),
        ],
    )
    .await;
    let games = found(&router, "player_name=Mia%2077", None).await;
    assert!(!games.contains(&person.to_string()));
    let games = found(&router, "player_name=Leo%2077", None).await;
    assert!(games.contains(&person.to_string()));

    // The bot was a person when the game began.
    let lobby = Lobby::new(10);
    let room = mixed_room(&lobby, &persistence, None).await;
    let mut guard = room.lock().await;
    play_out(&mut guard, &persistence).await;
    let public_id = save_to_leaderboard(&guard, &persistence).await;
    sqlx::query(
        "UPDATE game_players SET player_name = 'Zoe 77', strategy_name = 'Greedy'
         WHERE game_id = $1 AND player_index = 1",
    )
    .bind(guard.game_id.unwrap())
    .execute(persistence.pool())
    .await
    .unwrap();
    let games = found(&router, "player_name=Zoe%2077", None).await;
    assert!(!games.contains(&public_id.to_string()));
    let (_, text) = get_text(&router, &format!("/api/games/{public_id}"), None).await;
    assert!(!text.contains("Zoe"), "{text}");
}

#[tokio::test]
async fn the_link_to_an_anonymous_game_names_nobody() {
    let Some((persistence, _accounts, _fake)) = postgres().await else {
        return;
    };
    let lobby = Lobby::new(10);
    let room = mixed_room(&lobby, &persistence, None).await;
    let mut guard = room.lock().await;
    play_out(&mut guard, &persistence).await;
    let (state, _) = seat_router(&persistence);
    let router = axum::Router::new()
        .route(
            "/api/replays/{local_ref}",
            axum::routing::get(skyjo_server::get_replay_bundle),
        )
        .with_state(state);
    let uri = format!("/api/replays/{}", guard.game_id.unwrap());
    let (status, text) = get_text(&router, &uri, None).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(text.contains("Player 1") && text.contains(&guard.players[2].name));
    for secret in ["Alice", "Bob", "\"seed\"", "shared_by"] {
        assert!(!text.contains(secret), "{secret}");
    }
}

#[tokio::test]
async fn leaderboard_replay_of_a_bot_only_game_is_open() {
    let Some((persistence, _accounts, _fake)) = postgres().await else {
        return;
    };
    let router = leaderboard_router(&persistence);
    let players = [
        (0, "Mia", None, Some("Greedy")),
        (1, "Leo", None, Some("Clearer")),
    ];
    let (_, public_id) = save_old_game(&persistence, &players).await;
    assert!(may_open(&router, public_id, None).await);

    let players = [(0, "Ada", None, None), (1, "Leo", None, Some("Clearer"))];
    let (_, public_id) = save_old_game(&persistence, &players).await;
    assert!(!may_open(&router, public_id, None).await);
}

#[tokio::test]
async fn leaderboard_replay_matches_legacy_users_only_through_the_account_map() {
    let Some((persistence, _accounts, fake)) = postgres().await else {
        return;
    };
    let router = leaderboard_router(&persistence);
    let (user, own) = legacy_user(&persistence).await;
    let (_, other) = legacy_user(&persistence).await;
    let players = [
        (0, "Ada", Some(user), None),
        (1, "Leo", None, Some("Greedy")),
    ];
    let (_, public_id) = save_old_game(&persistence, &players).await;
    assert!(may_open(&router, public_id, Some(&own)).await);
    assert!(!may_open(&router, public_id, Some(&other)).await);

    // An account that happens to share the legacy id is not that person.
    let same_id = token(&fake, user, Uuid::new_v4());
    assert!(!may_open(&router, public_id, Some(&same_id)).await);

    let account = Uuid::new_v4();
    let mapped = token(&fake, account, Uuid::new_v4());
    assert!(!may_open(&router, public_id, Some(&mapped)).await);
    skyjo_server::legacy_sync::apply(
        persistence.pool(),
        &[skyjo_server::legacy_sync::Mapping {
            legacy_user_id: user,
            account_id: account,
        }],
    )
    .await
    .unwrap();
    assert!(may_open(&router, public_id, Some(&mapped)).await);
}

#[tokio::test]
async fn public_responses_contain_no_internal_ids() {
    use axum::http::StatusCode;
    let Some((persistence, _accounts, fake)) = postgres().await else {
        return;
    };
    let router = leaderboard_router(&persistence);
    let lobby = Lobby::new(10);
    let alice = Uuid::new_v4();
    let room = mixed_room(&lobby, &persistence, Some((alice, AccountKind::Full))).await;
    let mut guard = room.lock().await;
    let game_id = guard.game_id.unwrap();
    let live = serde_json::to_string(&guard.get_player_state(0).unwrap()).unwrap();
    play_out(&mut guard, &persistence).await;
    let public_id = save_to_leaderboard(&guard, &persistence).await;
    assert_ne!(public_id, game_id);

    let (user, legacy) = legacy_user(&persistence).await;
    let players = [
        (0, "Ada", Some(user), None),
        (1, "Leo", None, Some("Greedy")),
    ];
    let (old_id, old_public) = save_old_game(&persistence, &players).await;

    let own = token(&fake, alice, Uuid::new_v4());
    let mut bodies = vec![
        live,
        serde_json::to_string(&guard.lobby_state()).unwrap(),
        serde_json::to_string(&guard.get_player_state(0).unwrap()).unwrap(),
    ];
    for bearer in [None, Some(own.as_str()), Some(legacy.as_str())] {
        let (status, list) = get_text(&router, "/api/games?per_page=100", bearer).await;
        assert_eq!(status, StatusCode::OK);
        assert!(list.contains(&public_id.to_string()));
        assert!(list.contains(&old_public.to_string()));
        bodies.push(list);
        for id in [public_id, old_public] {
            bodies.push(
                get_text(&router, &format!("/api/games/{id}"), bearer)
                    .await
                    .1,
            );
        }
    }
    bodies.push(
        get_text(
            &router,
            &format!("/api/games/{public_id}/replay"),
            Some(&own),
        )
        .await
        .1,
    );
    for body in &bodies {
        for secret in [game_id, old_id, alice, user] {
            assert!(!body.contains(&secret.to_string()), "{secret} in {body}");
        }
        assert!(!body.contains("user_id") && !body.contains("local_ref"));
    }

    // Scores are still matched to the caller, and internal ids are not accepted.
    let (_, list) = get_text(&router, "/api/games?per_page=100", Some(&legacy)).await;
    let list: serde_json::Value = serde_json::from_str(&list).unwrap();
    let games = list["games"].as_array().unwrap();
    let old = games
        .iter()
        .find(|g| g["id"] == old_public.to_string())
        .unwrap();
    assert_eq!(old["your_score"], old["players"][0]["final_score"]);
    let (status, _) = get_text(&router, &format!("/api/games/{game_id}"), Some(&own)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn public_id_migration_gives_existing_and_new_games_their_own_id() {
    let Some((persistence, _accounts, _fake)) = postgres().await else {
        return;
    };
    // A temporary `games` table shadows the real one on this connection.
    let mut tx = persistence.pool().begin().await.unwrap();
    sqlx::raw_sql(
        "CREATE TEMP TABLE games (id UUID PRIMARY KEY DEFAULT gen_random_uuid()) ON COMMIT DROP;
         INSERT INTO games SELECT gen_random_uuid() FROM generate_series(1, 50);",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("../../migrations/009_public_game_ids.sql"))
        .execute(&mut *tx)
        .await
        .unwrap();
    // The previous build inserts without naming the column.
    sqlx::query("INSERT INTO games (id) VALUES (gen_random_uuid())")
        .execute(&mut *tx)
        .await
        .unwrap();
    let (distinct, same): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(DISTINCT public_id), COUNT(*) FILTER (WHERE public_id = id) FROM games",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!((distinct, same), (51, 0));
    tx.rollback().await.unwrap();
}

// ── Playing without an account ─────────────────────────────────────

/// The seat routes of a server with accounts on.
fn seat_router(persistence: &Persistence) -> (Arc<skyjo_server::AppStateInner>, axum::Router) {
    use axum::routing::{get, post};
    let state = Arc::new(skyjo_server::AppStateInner {
        lobby: Lobby::new(20),
        genetic: Arc::new(Mutex::new(
            skyjo_server::genetic::GeneticTrainingState::load_or_new(
                std::env::temp_dir().join("skyjo_history_test_model.json"),
            ),
        )),
        persistence: persistence.clone(),
        rate_limiter: Arc::new(skyjo_server::rate_limit::RateLimiter::new()),
        jwt_secret: "test-secret".to_string(),
        features: Default::default(),
    });
    let router = axum::Router::new()
        .route("/api/rooms", post(skyjo_server::create_room))
        .route("/api/rooms/{code}/join", post(skyjo_server::join_room))
        .route("/api/party/{party_id}", post(skyjo_server::open_party))
        .route("/api/me/rooms", get(skyjo_server::my_rooms))
        .with_state(state.clone());
    (state, router)
}

async fn ask(
    router: &axum::Router,
    method: &str,
    uri: &str,
    authorization: Option<&str>,
) -> (axum::http::StatusCode, serde_json::Value) {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(value) = authorization {
        req = req.header("Authorization", value);
    }
    let body = r#"{"player_name":"Mom","num_players":2}"#;
    let response = router
        .clone()
        .oneshot(req.body(axum::body::Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

#[tokio::test]
async fn a_name_is_enough_for_casual_play() {
    use axum::http::StatusCode;
    let Some((persistence, _accounts, _fake)) = postgres().await else {
        return;
    };
    let (state, router) = seat_router(&persistence);
    let (status, room) = ask(&router, "POST", "/api/rooms", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(room["session_token"].is_string());
    let code = room["room_code"].as_str().unwrap();

    let (status, seat) = ask(&router, "POST", &format!("/api/rooms/{code}/join"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(seat["session_token"].is_string());

    let party = format!("/api/party/{}", Uuid::new_v4());
    for _ in 0..2 {
        let (status, seat) = ask(&router, "POST", &party, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(seat["session_token"].is_string());
    }

    let room = state.lobby.get_room(code).unwrap();
    let room = room.lock().await;
    assert!(room.players.iter().all(|p| p.account_id.is_none()));
}

#[tokio::test]
async fn a_bad_token_is_refused_not_treated_as_no_account() {
    use axum::http::StatusCode;
    let Some((persistence, _accounts, fake)) = postgres().await else {
        return;
    };
    let (state, router) = seat_router(&persistence);
    let (code, _, _) = state
        .lobby
        .create_room("Alice".into(), 4, None, 0, 0)
        .unwrap();
    let now = unix_now();
    let expired = fake.issuer.issue(&AccessClaims {
        iss: fake.issuer.issuer.clone(),
        sub: Uuid::new_v4(),
        sid: Uuid::new_v4(),
        aud: GAME_ID.into(),
        kind: AccountKind::Full,
        name: "Alice".into(),
        flag: None,
        iat: now - 7200,
        exp: now - 3600,
        kv: 1,
    });
    let (join, party) = (
        format!("/api/rooms/{code}/join"),
        format!("/api/party/{}", Uuid::new_v4()),
    );
    for bad in [&format!("Bearer {expired}"), "Bearer nonsense", "Bearer "] {
        for uri in ["/api/rooms", &join, &party] {
            let (status, _) = ask(&router, "POST", uri, Some(bad)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} with {bad}");
        }
    }
    let room = state.lobby.get_room(&code).unwrap();
    let empty = |p: &skyjo_server::room::PlayerSlot| {
        p.slot_type == skyjo_server::messages::PlayerSlotType::Empty
    };
    assert_eq!(
        room.lock()
            .await
            .players
            .iter()
            .filter(|p| empty(p))
            .count(),
        3
    );
}

#[tokio::test]
async fn an_unreachable_accounts_service_is_not_held_against_the_player() {
    use axum::http::StatusCode;
    let Some((persistence, accounts, fake)) = postgres().await else {
        return;
    };
    let (state, router) = seat_router(&persistence);
    let alice = Uuid::new_v4();
    let token = token(&fake, alice, Uuid::new_v4());
    let bearer = format!("Bearer {token}");
    let room = account_room(&state.lobby, alice);
    let join = format!("/api/rooms/{}/join", room.lock().await.code);
    let finished = started_room(&state.lobby, &persistence, Some(alice)).await;
    let replay = finished.lock().await.game_id.unwrap();
    let party = format!("/api/party/{}", Uuid::new_v4());

    accounts.client().verifier().require_snapshot().unwrap();
    for (method, uri) in [
        ("POST", "/api/rooms"),
        ("POST", &join),
        ("POST", &party),
        ("GET", "/api/me/rooms"),
    ] {
        let (status, body) = ask(&router, method, uri, Some(&bearer)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
        assert_eq!(body["error"]["code"], "AccountsUnreachable");
    }
    assert_eq!(
        replay_status(&persistence, replay, Some(&bearer)).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let admitted = admit_hello(&accounts, &room, async { Some(hello(&token)) }).await;
    assert!(matches!(admitted, Err(ServerError::AccountsUnreachable)));
    assert_eq!(room.lock().await.players[0].account_id, Some(alice));
    // Playing by name doesn't depend on accounts.
    let (status, _) = ask(&router, "POST", "/api/rooms", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_token_signed_with_a_new_key_is_tried_again() {
    let (accounts, fake) = memory_accounts().await;
    let lobby = Lobby::new(10);
    let alice = Uuid::new_v4();
    let room = account_room(&lobby, alice);
    accounts
        .client()
        .verifier()
        .replace_jwks(game_accounts::Jwks { keys: vec![] })
        .unwrap();
    let hello = hello(&token(&fake, alice, Uuid::new_v4()));
    let admitted = admit_hello(&accounts, &room, async { Some(hello) }).await;
    assert!(matches!(admitted, Err(ServerError::AccountsUnreachable)));
}

#[tokio::test]
async fn account_seats_and_lists_need_the_account() {
    use axum::http::StatusCode;
    let Some((persistence, _accounts, fake)) = postgres().await else {
        return;
    };
    let (state, router) = seat_router(&persistence);
    let alice = Uuid::new_v4();
    let room = account_room(&state.lobby, alice);
    let code = room.lock().await.code.clone();
    let bearer = format!("Bearer {}", token(&fake, alice, Uuid::new_v4()));

    let (status, _) = ask(&router, "GET", "/api/me/rooms", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, mine) = ask(&router, "GET", "/api/me/rooms", Some(&bearer)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mine[0]["room_code"], code.as_str());
    assert_eq!(mine[0]["player_index"], 0);

    // Someone using the account's name gets another seat, not the account's.
    let join = format!("/api/rooms/{code}/join");
    let (status, seat) = ask(&router, "POST", &join, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(seat["player_index"], 0);
    assert_eq!(room.lock().await.players[0].account_id, Some(alice));
}

#[tokio::test]
async fn matched_rooms_are_closed_to_people_without_the_account() {
    use axum::http::StatusCode;
    let Some((persistence, _accounts, fake)) = postgres().await else {
        return;
    };
    let (state, router) = seat_router(&persistence);
    let alice = Uuid::new_v4();
    let room = account_room(&state.lobby, alice);
    let code = {
        let mut room = room.lock().await;
        room.matchmaking = Some(skyjo_server::matchmaking::Matchmade::resumed(
            &skyjo_server::matchmaking::QueueInfo {
                request_id: Uuid::new_v4(),
                pool: "skyjo:ffa".into(),
                rated: true,
                variant: String::new(),
                turn_secs: 60,
            },
        ));
        room.code.clone()
    };
    let join = format!("/api/rooms/{code}/join");
    let stranger = format!("Bearer {}", token(&fake, Uuid::new_v4(), Uuid::new_v4()));
    for authorization in [None, Some(stranger.as_str())] {
        let (status, body) = ask(&router, "POST", &join, authorization).await;
        assert_ne!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], "MatchmadeRoom");
    }
    let bearer = format!("Bearer {}", token(&fake, alice, Uuid::new_v4()));
    let (status, seat) = ask(&router, "POST", &join, Some(&bearer)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(seat["player_index"], 0);
    assert!(seat["session_token"].is_null());
}

// ── Public links to replays ────────────────────────────────────────

type Answer = (u16, axum::http::HeaderMap, String);

/// The share endpoints, as `main` serves them, with fresh rate limits.
fn share_router(persistence: &Persistence) -> axum::Router {
    let (state, _) = seat_router(persistence);
    axum::Router::new().nest(
        "/api",
        skyjo_server::shared::routes()
            .route(
                "/replays/{local_ref}",
                axum::routing::get(skyjo_server::get_replay_bundle),
            )
            .with_state(state),
    )
}

async fn send(router: &axum::Router, method: &str, path: &str, token: Option<&str>) -> Answer {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder().method(method).uri(path);
    if let Some(token) = token {
        req = req.header("Authorization", format!("Bearer {token}"));
    }
    let req = req.body(axum::body::Body::empty()).unwrap();
    let response = router.clone().oneshot(req).await.unwrap();
    let (status, headers) = (response.status().as_u16(), response.headers().clone());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8(bytes.to_vec()).unwrap())
}

/// The link after a share request, which must work.
async fn share(router: &axum::Router, method: &str, game: Uuid, token: &str) -> Option<String> {
    let path = format!("/api/replays/{game}/share");
    let (status, headers, text) = send(router, method, &path, Some(token)).await;
    assert_eq!(status, 200, "{method}: {text}");
    assert_eq!(headers["cache-control"], "private, no-store");
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    body["url"].as_str().map(String::from)
}

/// The list of a player's links, which must work.
async fn shares(router: &axum::Router, token: &str) -> serde_json::Value {
    let (status, headers, text) = send(router, "GET", "/api/shares", Some(token)).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(headers["cache-control"], "private, no-store");
    serde_json::from_str::<serde_json::Value>(&text).unwrap()["shares"].take()
}

async fn apply(accounts: &Accounts, event: AccountsEvent) {
    let envelope = EventEnvelope { seq: 0, event };
    let client = accounts.client();
    client.apply_event(envelope, unix_now()).await.unwrap();
}

#[tokio::test]
async fn players_share_a_replay_with_links_of_their_own() {
    use serde_json::json;
    let Some((persistence, accounts, fake)) = postgres().await else {
        return;
    };
    let router = share_router(&persistence);
    let lobby = Lobby::new(10);
    let (alice, gwen) = (Uuid::new_v4(), Uuid::new_v4());
    let alice_token = token(&fake, alice, Uuid::new_v4());
    let guest = guest_token(&fake, gwen);
    let stranger = token(&fake, Uuid::new_v4(), Uuid::new_v4());

    let (code, _, _) = lobby
        .create_room_as("Alice".into(), Some(alice), 4, None, 0, 0)
        .unwrap();
    for (name, account) in [("Guest-Gwendolyn", Some(gwen)), ("Zebulon", None)] {
        let joined = lobby.join_room_as(&code, name.into(), account).await;
        joined.unwrap();
    }
    let room = lobby.get_room(&code).unwrap();
    let mut guard = room.lock().await;
    let party = Uuid::new_v4();
    guard.party_id = Some(party);
    guard.configure_slot(3, "Bot:Greedy").unwrap();
    guard.players.iter_mut().for_each(|p| p.ready = true);
    guard.start_game().unwrap();
    register_game_start(&mut guard, &persistence).await.unwrap();
    let game = guard.game_id.unwrap();
    let bot = guard.players[3].name.clone();
    let session = guard.players[2].session_token.clone().unwrap().to_string();

    let missing = format!("/api/replays/{}", Uuid::new_v4());
    let missing = send(&router, "GET", &missing, Some(&alice_token)).await;
    let refused = async |method: &str, game: &str, token: Option<&str>| {
        let path = format!("/api/replays/{game}/share");
        let (status, headers, text) = send(&router, method, &path, token).await;
        assert_eq!((status, &text), (404, &missing.2), "{method} {token:?}");
        assert_eq!(headers["cache-control"], "private, no-store");
    };
    for method in ["GET", "POST", "DELETE"] {
        refused(method, &game.to_string(), Some(&alice_token)).await;
    }
    assert_eq!(guard.replay_ref(0), None, "a live game");
    play_out(&mut guard, &persistence).await;
    let refs = [Some(game), Some(game), None, None, None];
    assert_eq!([0, 1, 2, 3, 4].map(|seat| guard.replay_ref(seat)), refs);
    save_to_leaderboard(&guard, &persistence).await;
    let public_id = public_id(&persistence, game).await;

    let anonymous = mixed_room(&lobby, &persistence, None).await;
    let mut anonymous = anonymous.lock().await;
    play_out(&mut anonymous, &persistence).await;
    let anonymous = anonymous.game_id.unwrap().to_string();
    for method in ["GET", "POST", "DELETE"] {
        for token in [None, Some("garbage"), Some(stranger.as_str())] {
            refused(method, &game.to_string(), token).await;
        }
        refused(method, &anonymous, Some(&alice_token)).await;
        refused(method, &public_id.to_string(), Some(&alice_token)).await;
        refused(method, "nothing", Some(&alice_token)).await;
    }

    assert_eq!(share(&router, "GET", game, &alice_token).await, None);
    let alices = share(&router, "POST", game, &alice_token).await.unwrap();
    for method in ["POST", "GET"] {
        let again = share(&router, method, game, &alice_token).await;
        assert_eq!(again.as_ref(), Some(&alices));
    }
    assert_eq!(share(&router, "GET", game, &guest).await, None);
    let guests = share(&router, "POST", game, &guest).await.unwrap();
    assert_ne!(guests, alices);

    // Each one's list has their own link only, and nobody else gets a list.
    let id = game.to_string();
    assert_eq!(shares(&router, &alice_token).await, json!({ &id: alices }));
    assert_eq!(shares(&router, &guest).await, json!({ &id: guests }));
    assert_eq!(shares(&router, &stranger).await, json!({}));
    for token in [None, Some("garbage")] {
        assert_eq!(send(&router, "GET", "/api/shares", token).await.0, 401);
    }

    let bot_ids = accounts.client().bots().await.unwrap();
    let ids = [game, public_id, party, alice, gwen];
    let ids = ids.into_iter().chain(bot_ids.iter().map(|b| b.account_id));
    let ids: Vec<Uuid> = ids.collect();
    for (link, seat, names) in [
        (&alices, 0, ["Alice", "Player 2", "Player 3", &bot]),
        (
            &guests,
            1,
            ["Player 1", "Guest-Gwendolyn", "Player 3", &bot],
        ),
    ] {
        let (status, headers, text) = send(&router, "GET", &format!("/api{link}"), None).await;
        assert_eq!(status, 200);
        for (name, value) in game_accounts::share::SHARED_HEADERS {
            assert_eq!(headers[name], value);
        }
        assert_eq!(headers["content-type"], "application/json");
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["shared_by"], seat);
        for (i, name) in names.iter().enumerate() {
            assert_eq!(body["header"]["seats"][i]["display_name"], *name);
        }
        let steps = body["steps"].as_array().unwrap();
        assert_eq!(steps.len(), guard.action_log.len() + 1);
        assert!(
            steps
                .iter()
                .all(|s| s["view_after"]["player_names"] == json!(names))
        );

        let mut secrets = vec![
            code.clone(),
            session.clone(),
            guard.game_seed.unwrap().to_string(),
        ];
        secrets.push(skyjo_server::resume::token_hash(&session));
        secrets.extend(
            ids.iter()
                .flat_map(|id| [id.to_string(), id.simple().to_string()]),
        );
        let everyone = ["Alice", "Guest-Gwendolyn", "Zebulon"];
        let others = everyone.iter().filter(|name| **name != names[seat]);
        secrets.extend(others.map(|name| name.to_string()));
        for secret in secrets {
            assert!(!text.contains(&secret), "{secret} is in the public copy");
        }
    }

    // Stopping one leaves the other, and the old link never comes back.
    assert_eq!(share(&router, "DELETE", game, &alice_token).await, None);
    assert_eq!(share(&router, "GET", game, &alice_token).await, None);
    assert_eq!(shares(&router, &alice_token).await, json!({}));
    let status = async |link: &str| send(&router, "GET", &format!("/api{link}"), None).await.0;
    assert_eq!((status(&alices).await, status(&guests).await), (404, 200));
    let renewed = share(&router, "POST", game, &alice_token).await.unwrap();
    assert_ne!(renewed, alices);
    assert_eq!((status(&alices).await, status(&renewed).await), (404, 200));
    let (dead, headers, text) = send(&router, "GET", &format!("/api{alices}"), None).await;
    let unknown = format!("/api/shared/{}", "0".repeat(40));
    let unknown = send(&router, "GET", &unknown, None).await;
    assert_eq!((dead, text), (unknown.0, unknown.2));
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["x-robots-tag"], "noindex, nofollow, noarchive");
    assert_eq!(status(&format!("/shared/{game}")).await, 404);

    // A deploy pauses changes, and says to try again. Links stay open.
    let gate = persistence.gate();
    gate.quiesce(std::time::Duration::from_secs(30)).await;
    let path = format!("/api/replays/{game}/share");
    let paused = send(&router, "DELETE", &path, Some(&alice_token)).await;
    assert_eq!((paused.0, status(&renewed).await), (503, 200));
    gate.release(None).await;

    // Accounts being away changes nothing. Alice deleting her account does.
    accounts.client().verifier().require_snapshot().unwrap();
    assert_eq!((status(&renewed).await, status(&guests).await), (200, 200));
    for path in ["/api/shares", &path] {
        let answer = send(&router, "GET", path, Some(&alice_token)).await;
        assert_eq!(answer.0, 503, "tokens cannot be checked");
    }
    let snapshot = AccountsEvent::Snapshot {
        revoked_sids: vec![],
        suspended_accounts: vec![],
        keys: fake.issuer.jwks(),
    };
    apply(&accounts, snapshot).await;
    apply(&accounts, AccountsEvent::Suspended { account_id: alice }).await;
    assert_eq!((status(&renewed).await, status(&guests).await), (404, 200));
}

#[tokio::test]
async fn a_replay_of_another_version_is_not_shared_but_its_link_can_be_stopped() {
    let Some((persistence, _accounts, fake)) = postgres().await else {
        return;
    };
    let router = share_router(&persistence);
    let alice = Uuid::new_v4();
    let alice_token = token(&fake, alice, Uuid::new_v4());
    let room = started_room(&Lobby::new(10), &persistence, Some(alice)).await;
    let mut guard = room.lock().await;
    play_out(&mut guard, &persistence).await;
    let game = guard.game_id.unwrap();
    let link = share(&router, "POST", game, &alice_token).await.unwrap();

    let store = async |bundle: Vec<u8>| {
        sqlx::query("UPDATE game_replays SET bundle = $2 WHERE local_ref = $1")
            .bind(game)
            .bind(bundle)
            .execute(persistence.pool())
            .await
            .unwrap();
    };
    let finished = persistence.finished_game(game).await.unwrap().unwrap();
    store(b"not a bundle".to_vec()).await;
    let (status, headers, text) = send(&router, "GET", &format!("/api{link}"), None).await;
    assert_eq!(status, 422);
    assert_eq!(headers["cache-control"], "no-store");
    assert!(text.contains("another version"));
    let kept = share(&router, "GET", game, &alice_token).await;
    assert_eq!(kept, Some(link));
    assert_eq!(share(&router, "DELETE", game, &alice_token).await, None);
    let path = format!("/api/replays/{game}/share");
    for method in ["GET", "POST"] {
        let answer = send(&router, method, &path, Some(&alice_token)).await;
        assert_eq!(answer.0, 404);
    }
    // Other tests read every replay in this database.
    store(finished.bundle).await;
}

#[tokio::test]
async fn links_are_rate_limited_and_need_accounts() {
    use skyjo_server::rate_limit::limits;
    let Some((persistence, _accounts, _fake)) = postgres().await else {
        return;
    };
    let router = share_router(&persistence);
    let shared = format!("/api/shared/{}", "0".repeat(40));
    let share = format!("/api/replays/{}/share", Uuid::new_v4());
    for (method, path, limit) in [
        ("GET", &shared, &limits::SHARED_VIEW),
        ("POST", &share, &limits::SHARE),
    ] {
        for _ in 0..limit.max_tokens as usize {
            assert_eq!(send(&router, method, path, None).await.0, 404);
        }
        // Tokens come back slowly, so one more may pass on a slow machine.
        let mut last = 404;
        for _ in 0..20 {
            last = send(&router, method, path, None).await.0;
            if last == 429 {
                break;
            }
        }
        assert_eq!(last, 429);
    }
    let (_, headers, _) = send(&router, "GET", &shared, None).await;
    assert_eq!(headers["cache-control"], "no-store", "errors too");

    let url = std::env::var("DATABASE_URL").unwrap();
    let router = share_router(&Persistence::connect(&url).await.unwrap());
    for path in ["/api/shares", &shared, &share] {
        assert_eq!(send(&router, "GET", path, Some("any")).await.0, 404);
    }
}

#[tokio::test]
async fn the_page_of_a_shared_replay_is_private_and_names_its_data() {
    use tower_http::services::ServeFile;
    let index = std::env::temp_dir().join(format!("skyjo-shared-{}.html", Uuid::new_v4()));
    std::fs::write(&index, "<title>Skyjo</title>").unwrap();
    let page = skyjo_server::shared::page(ServeFile::new(&index));
    let router = axum::Router::new().route("/shared/{token}", page);
    let token = "0123456789abcdef0123456789abcdef01234567";
    let (status, headers, text) = send(&router, "GET", &format!("/shared/{token}"), None).await;
    assert_eq!((status, text.as_str()), (200, "<title>Skyjo</title>"));
    for (name, value) in game_accounts::share::SHARED_HEADERS {
        assert_eq!(headers[name], value);
    }
    assert_eq!(
        headers["link"],
        format!("</skyjo/api/shared/{token}>; rel=\"alternate\"; type=\"application/json\"")
    );
    let (_, headers, _) = send(&router, "GET", "/shared/x%0d%0aSet-Cookie:a", None).await;
    assert!(!headers.contains_key("link"));
    std::fs::remove_file(index).unwrap();
}
