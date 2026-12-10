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
