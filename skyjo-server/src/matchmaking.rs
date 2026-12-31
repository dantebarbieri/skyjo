//! Queue matchmaking (design §10.2). The accounts service forms groups from
//! its queue and asks this server for a room with a `CreateRoom` event; the
//! room is reserved for the seated accounts, starts once every human seat has
//! connected, and opens its ledger match with `open_queued_match`. Runs only
//! when shared accounts are enabled; with `ACCOUNTS_INTERNAL_URL` unset no
//! listener is spawned and no room is ever matchmade.

use std::sync::Arc;
use std::time::{Duration, Instant};

use game_accounts::{
    AccountsEvent, BotProfile, MatchSource, OpenMatch, RoomRequestState, Seat, TimeControl,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppStateInner;
use crate::accounts::{Accounts, ROOM_POOL};
use crate::messages::{PlayerSlotType, ServerMessage};
use crate::room::{Room, RoomPhase, SharedRoom};

/// Rated free-for-all pool.
pub const RATED_POOL: &str = "skyjo:ffa";
/// Join window when the request has no deadline.
const DEFAULT_JOIN_SECS: u64 = 120;
const MIN_JOIN_SECS: u64 = 10;
const MAX_JOIN_SECS: u64 = 600;
/// Upper bound on the queued ledger open. Short so a pending open never holds
/// the store gate long enough to stall a deploy quiesce.
const MAX_OPEN_WAIT: Duration = Duration::from_secs(20);

/// `GET /api/matchmaking/config`: what the client needs to queue.
pub async fn config_handler(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> axum::Json<serde_json::Value> {
    axum::Json(config(state.persistence.accounts().is_some()))
}

fn config(enabled: bool) -> serde_json::Value {
    serde_json::json!({
        "enabled": enabled,
        "game": "skyjo",
        "rules_version": skyjo_core::RULES_REV.to_string(),
        "variant": "",
        "pools": [
            { "pool": RATED_POOL, "rated": true },
            { "pool": ROOM_POOL, "rated": false },
        ],
    })
}

/// What a matchmade room remembers about its request. Stored in the game's
/// durable config so a resumed game stays matchmade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueInfo {
    pub request_id: Uuid,
    pub pool: String,
    pub rated: bool,
    /// As queued: accounts opens the match only under the same name.
    pub variant: String,
    pub turn_secs: u32,
}

#[derive(Debug, Clone)]
pub struct Matchmade {
    pub info: QueueInfo,
    /// The room is removed if the game hasn't started by then.
    pub deadline: Instant,
    /// Set once the start (ledger open) is under way or done.
    pub starting: bool,
}

impl Matchmade {
    /// A matchmade game resumed after a restart: already started.
    pub fn resumed(info: &QueueInfo) -> Self {
        Self {
            info: info.clone(),
            deadline: Instant::now(),
            starting: true,
        }
    }
}

/// Lobby-visible matchmaking status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchmakingStatus {
    pub pool: String,
    pub rated: bool,
    pub starting: bool,
    pub join_secs_remaining: u64,
}

impl Matchmade {
    pub fn status(&self) -> MatchmakingStatus {
        MatchmakingStatus {
            pool: self.info.pool.clone(),
            rated: self.info.rated,
            starting: self.starting,
            join_secs_remaining: self
                .deadline
                .saturating_duration_since(Instant::now())
                .as_secs(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatPlan {
    Human { account_id: Uuid },
    Bot { account_id: Uuid, strategy: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomPlan {
    pub info: QueueInfo,
    pub rules_name: String,
    pub seats: Vec<SeatPlan>,
    pub join_secs: u64,
}

/// A `CreateRoom` request, as received.
pub struct CreateRoomRequest<'a> {
    pub request_id: Uuid,
    pub seats: &'a [Seat],
    pub pool: &'a str,
    pub rules_version: String,
    pub variant: &'a str,
    pub rated: bool,
    pub time_control: &'a TimeControl,
    pub join_deadline: Option<i64>,
}

/// Validate a `CreateRoom` request against this server and resolve its bot
/// seats. `Err` carries the reason reported back as `failed`.
pub fn plan_room(
    req: &CreateRoomRequest<'_>,
    bots: &[BotProfile],
    now_unix: i64,
) -> Result<RoomPlan, String> {
    let n = req.seats.len();
    if !(2..=8).contains(&n) {
        return Err(format!("unsupported seat count {n}"));
    }
    let mut order: Vec<u16> = req.seats.iter().map(|s| s.seat).collect();
    order.sort_unstable();
    if order.iter().enumerate().any(|(i, s)| usize::from(*s) != i) {
        return Err("seats must be numbered 0..n".into());
    }
    let mut accounts: Vec<Uuid> = req.seats.iter().map(|s| s.account_id).collect();
    accounts.sort_unstable();
    accounts.dedup();
    if accounts.len() != n {
        return Err("an account holds more than one seat".into());
    }
    match req.pool {
        RATED_POOL if req.rated => {}
        ROOM_POOL if !req.rated => {}
        RATED_POOL | ROOM_POOL => return Err("pool and rated flag disagree".into()),
        other => return Err(format!("unknown pool {other}")),
    }
    if req.rules_version != skyjo_core::RULES_REV.to_string() {
        return Err(format!(
            "rules version {} is not served (this server runs {})",
            req.rules_version,
            skyjo_core::RULES_REV
        ));
    }
    let rules_name = if req.variant.is_empty() {
        "Standard".to_string()
    } else {
        crate::room::available_rules()
            .into_iter()
            .find(|r| r.eq_ignore_ascii_case(req.variant))
            .ok_or_else(|| format!("unknown variant {}", req.variant))?
    };
    let turn_secs = match req.time_control {
        TimeControl::Realtime { turn_secs } => *turn_secs,
        TimeControl::Correspondence { .. } => {
            return Err("correspondence games are not supported".into());
        }
    };
    let strategies = crate::room::available_strategies();
    let mut seats = vec![None; n];
    for s in req.seats {
        let profile = bots.iter().find(|b| b.account_id == s.account_id);
        let plan = match profile {
            Some(p) => {
                let strategy = strategies
                    .iter()
                    .find(|st| st.eq_ignore_ascii_case(&p.strategy))
                    .ok_or_else(|| format!("bot strategy {} is not available", p.strategy))?;
                SeatPlan::Bot {
                    account_id: s.account_id,
                    strategy: strategy.clone(),
                }
            }
            None if s.bot => return Err(format!("unknown bot account {}", s.account_id)),
            None => SeatPlan::Human {
                account_id: s.account_id,
            },
        };
        seats[usize::from(s.seat)] = Some(plan);
    }
    let seats: Vec<SeatPlan> = seats.into_iter().map(|s| s.expect("permutation")).collect();
    if !seats.iter().any(|s| matches!(s, SeatPlan::Human { .. })) {
        return Err("a matchmade room needs at least one human seat".into());
    }
    // Games with a bot seat are always casual; bots are rated only for comparison.
    if req.rated && seats.iter().any(|s| matches!(s, SeatPlan::Bot { .. })) {
        return Err("bot_present: rated games cannot include bots".into());
    }
    let join_secs = req
        .join_deadline
        .map(|d| u64::try_from(d.saturating_sub(now_unix)).unwrap_or(0))
        .unwrap_or(DEFAULT_JOIN_SECS)
        .clamp(MIN_JOIN_SECS, MAX_JOIN_SECS);
    Ok(RoomPlan {
        info: QueueInfo {
            request_id: req.request_id,
            pool: req.pool.to_string(),
            rated: req.rated,
            variant: req.variant.to_string(),
            turn_secs,
        },
        rules_name,
        seats,
        join_secs,
    })
}

/// Build the reserved lobby for a plan. Humans keep a placeholder name until
/// they join with their token.
pub fn build_room(code: String, plan: &RoomPlan) -> Room {
    let n = plan.seats.len();
    let mut room = Room::new(
        code,
        "Player 1".to_string(),
        n,
        Some(plan.rules_name.clone()),
        0,
        0,
    );
    for (i, seat) in plan.seats.iter().enumerate() {
        let slot = &mut room.players[i];
        match seat {
            SeatPlan::Human { account_id } => {
                slot.name = format!("Player {}", i + 1);
                slot.slot_type = PlayerSlotType::Human;
                slot.account_id = Some(*account_id);
            }
            SeatPlan::Bot {
                account_id,
                strategy,
            } => {
                slot.slot_type = PlayerSlotType::Bot {
                    strategy: strategy.clone(),
                };
                slot.account_id = Some(*account_id);
            }
        }
    }
    room.creator = plan
        .seats
        .iter()
        .position(|s| matches!(s, SeatPlan::Human { .. }))
        .unwrap_or(0);
    room.turn_timer_secs =
        (plan.info.turn_secs > 0).then(|| u64::from(plan.info.turn_secs).clamp(10, 300));
    room.matchmaking = Some(Matchmade {
        info: plan.info.clone(),
        deadline: Instant::now() + Duration::from_secs(plan.join_secs),
        starting: false,
    });
    room.name_bots();
    room
}

/// The queued ledger open for a matchmade room about to start.
pub fn queue_open(local_ref: Uuid, room: &Room) -> Option<OpenMatch> {
    let info = &room.matchmaking.as_ref()?.info;
    let seats = room
        .players
        .iter()
        .take(room.num_players)
        .enumerate()
        .map(|(i, p)| {
            Some(Seat {
                seat: u16::try_from(i).ok()?,
                account_id: p.account_id?,
                bot: matches!(p.slot_type, PlayerSlotType::Bot { .. }),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(OpenMatch {
        local_ref,
        pool: info.pool.clone(),
        rules_version: skyjo_core::RULES_REV.to_string(),
        source: MatchSource::Queue,
        request_id: Some(info.request_id),
        room_code: room.code.clone(),
        seats,
        time_control: TimeControl::Realtime {
            turn_secs: info.turn_secs,
        },
        rated: info.rated,
        variant: info.variant.clone(),
        config: serde_json::json!({
            "rules": room.rules_name,
            "num_players": room.num_players,
        }),
    })
}

/// Whether every human seat of a reserved room has a live socket.
fn all_humans_connected(room: &Room) -> bool {
    room.players
        .iter()
        .take(room.num_players)
        .all(|p| !matches!(p.slot_type, PlayerSlotType::Human) || p.connected)
}

/// Listen for room requests from the accounts service (accounts mode only).
pub fn spawn_listener(state: Arc<AppStateInner>) {
    let Some(accounts) = state.persistence.accounts().cloned() else {
        return;
    };
    let mut events = accounts.client().events();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(envelope) => handle_event(&state, &accounts, envelope.event).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!("matchmaking listener lagged; {n} accounts events skipped");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

async fn handle_event(state: &Arc<AppStateInner>, accounts: &Arc<Accounts>, event: AccountsEvent) {
    match event {
        AccountsEvent::CreateRoom {
            request_id,
            seats,
            pool,
            rules_version,
            variant,
            rated,
            time_control,
            start: _,
            join_deadline,
        } => {
            let req = CreateRoomRequest {
                request_id,
                seats: &seats,
                pool: &pool,
                rules_version,
                variant: &variant,
                rated,
                time_control: &time_control,
                join_deadline,
            };
            let ack = create_room(state, accounts, &req).await;
            if let Err(e) = accounts.client().room_request_ack(request_id, ack).await {
                tracing::warn!(%request_id, "room request ack failed: {e}");
            }
        }
        AccountsEvent::CancelRoom { request_id } => {
            if let Some(code) = state
                .lobby
                .queue_requests
                .get(&request_id)
                .map(|c| c.clone())
            {
                expire_room(state, &code, request_id, "The match was canceled").await;
            }
        }
        _ => {}
    }
}

async fn create_room(
    state: &Arc<AppStateInner>,
    accounts: &Arc<Accounts>,
    req: &CreateRoomRequest<'_>,
) -> RoomRequestState {
    if let Some(code) = state.lobby.queue_requests.get(&req.request_id) {
        // Redelivered request: answer with the same room.
        return RoomRequestState::Created {
            room_code: code.clone(),
        };
    }
    if *state.lobby.shutdown.borrow() {
        return RoomRequestState::Failed {
            reason: "server is shutting down".into(),
        };
    }
    if state.persistence.is_draining() {
        return RoomRequestState::Failed {
            reason: "game is draining for an update".into(),
        };
    }
    let now = game_accounts::client::unix_now();
    let mut bots = accounts.client().bots().await.unwrap_or_default();
    let mut plan = plan_room(req, &bots, now);
    if plan.is_err()
        && let Ok(fresh) = accounts.client().refresh_bots().await
    {
        bots = fresh;
        plan = plan_room(req, &bots, now);
    }
    let plan = match plan {
        Ok(plan) => plan,
        Err(reason) => {
            tracing::warn!(request_id = %req.request_id, "room request refused: {reason}");
            return RoomRequestState::Failed { reason };
        }
    };
    match state.lobby.create_matchmade_room(&plan) {
        Ok(code) => {
            tracing::info!(request_id = %req.request_id, room = %code, "matchmade room created");
            let state = state.clone();
            let request_id = req.request_id;
            let wait = Duration::from_secs(plan.join_secs);
            let room_code = code.clone();
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                expire_room(
                    &state,
                    &room_code,
                    request_id,
                    "Not every player joined in time",
                )
                .await;
            });
            RoomRequestState::Created { room_code: code }
        }
        Err(e) => RoomRequestState::Failed {
            reason: e.message(),
        },
    }
}

/// Remove a matchmade room that has not started (deadline or cancel).
async fn expire_room(state: &Arc<AppStateInner>, code: &str, request_id: Uuid, reason: &str) {
    let Some(room) = state.lobby.get_room(code) else {
        state.lobby.queue_requests.remove(&request_id);
        return;
    };
    let guard = room.lock().await;
    let pending = guard.phase == RoomPhase::Lobby
        && guard
            .matchmaking
            .as_ref()
            .is_some_and(|m| m.info.request_id == request_id && !m.starting);
    if !pending {
        return;
    }
    close_room(state, code, &guard, reason);
}

fn close_room(state: &Arc<AppStateInner>, code: &str, room: &Room, reason: &str) {
    for (i, p) in room.players.iter().enumerate() {
        if p.connected {
            let _ = room.broadcast_tx.send((
                i,
                ServerMessage::Kicked {
                    reason: reason.to_string(),
                },
            ));
        }
    }
    state.lobby.rooms.remove(code);
    if let Some(m) = &room.matchmaking {
        state.lobby.queue_requests.remove(&m.info.request_id);
    }
    tracing::info!(room = %code, "matchmade room closed: {reason}");
}

/// Start a matchmade room once every human seat is connected: open the queued
/// ledger match (outside the room lock), then start the game.
pub async fn maybe_start(state: &Arc<AppStateInner>, room: &SharedRoom) {
    let Some(accounts) = state.persistence.accounts().cloned() else {
        return;
    };
    let local_ref = Uuid::new_v4();
    let (open, deadline, code) = {
        let mut guard = room.lock().await;
        let Some(m) = guard.matchmaking.as_ref() else {
            return;
        };
        if m.starting || guard.phase != RoomPhase::Lobby || !all_humans_connected(&guard) {
            return;
        }
        let deadline = m.deadline;
        let code = guard.code.clone();
        let Some(open) = queue_open(local_ref, &guard) else {
            close_room(state, &code, &guard, "The match couldn't start");
            return;
        };
        if let Some(m) = guard.matchmaking.as_mut() {
            m.starting = true;
        }
        guard.broadcast_lobby_state();
        (open, deadline, code)
    };

    let deadline = deadline.min(Instant::now() + MAX_OPEN_WAIT);
    let gate = state.persistence.gate();
    let result = match tokio::time::timeout_at(deadline.into(), gate.wait_unpaused()).await {
        Err(_) => Err("server is updating".to_string()),
        Ok(()) => match gate.enter() {
            Ok(_permit) => accounts
                .client()
                .open_queued_match(open, deadline)
                .await
                .map_err(|e| e.to_string()),
            Err(_) => Err("server is updating".to_string()),
        },
    };

    let mut guard = room.lock().await;
    if let Err(reason) = result {
        tracing::warn!(room = %code, "queued match open failed: {reason}");
        close_room(state, &code, &guard, "The match couldn't start");
        return;
    }
    for p in guard.players.iter_mut() {
        p.ready = true;
    }
    crate::ws::snapshot_genetic(&mut guard, state).await;
    if let Err(e) = guard.start_game_with_id(local_ref) {
        tracing::error!(room = %code, "matchmade game failed to start: {e}");
        accounts.abandon(local_ref).await;
        close_room(state, &code, &guard, "The match couldn't start");
        return;
    }
    let registered = match guard.game_record.as_ref() {
        Some((seats, config)) => {
            state
                .persistence
                .create_game_room(local_ref, &code, seats, config)
                .await
        }
        None => Ok(()),
    };
    if let Err(e) = registered {
        tracing::error!(room = %code, "matchmade game not registered: {e}");
        guard.abort_start();
        accounts.abandon(local_ref).await;
        close_room(state, &code, &guard, "The match couldn't start");
        return;
    }
    guard.ledger_open = true;
    crate::ws::after_game_start(guard, state, room, &code).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bot(strategy: &str) -> BotProfile {
        BotProfile {
            strategy: strategy.into(),
            strategy_version: "1".into(),
            account_id: Uuid::new_v4(),
            name: format!("{strategy} Bot"),
        }
    }

    fn seat(i: u16, account_id: Uuid) -> Seat {
        Seat {
            seat: i,
            account_id,
            bot: false,
        }
    }

    fn request<'a>(seats: &'a [Seat], pool: &'a str, rated: bool) -> CreateRoomRequest<'a> {
        CreateRoomRequest {
            request_id: Uuid::new_v4(),
            seats,
            pool,
            rules_version: skyjo_core::RULES_REV.to_string(),
            variant: "",
            rated,
            time_control: &TimeControl::Realtime { turn_secs: 60 },
            join_deadline: Some(1_000 + 90),
        }
    }

    #[test]
    fn plans_casual_room_with_bot_seat_and_refuses_rated() {
        let greedy = bot("Greedy");
        let human = Uuid::new_v4();
        let seats = [seat(1, greedy.account_id), seat(0, human)];
        let err = plan_room(&request(&seats, RATED_POOL, true), &[greedy.clone()], 1_000)
            .expect_err("bots are never rated");
        assert!(err.starts_with("bot_present"), "{err}");
        let plan = plan_room(&request(&seats, ROOM_POOL, false), &[greedy.clone()], 1_000)
            .expect("valid request");
        assert!(!plan.info.rated);
        assert_eq!(plan.rules_name, "Standard");
        assert_eq!(plan.join_secs, 90);
        assert_eq!(plan.info.turn_secs, 60);
        assert_eq!(plan.seats[0], SeatPlan::Human { account_id: human });
        assert_eq!(
            plan.seats[1],
            SeatPlan::Bot {
                account_id: greedy.account_id,
                strategy: "Greedy".into()
            }
        );
    }

    #[test]
    fn refuses_invalid_requests() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let ok = [seat(0, a), seat(1, b)];
        assert!(plan_room(&request(&ok, RATED_POOL, false), &[], 1_000).is_err());
        assert!(plan_room(&request(&ok, ROOM_POOL, true), &[], 1_000).is_err());
        assert!(plan_room(&request(&ok, "chess:blitz", false), &[], 1_000).is_err());
        assert!(plan_room(&request(&ok[..1], ROOM_POOL, false), &[], 1_000).is_err());
        let gap = [seat(0, a), seat(2, b)];
        assert!(plan_room(&request(&gap, ROOM_POOL, false), &[], 1_000).is_err());
        let dup = [seat(0, a), seat(1, a)];
        assert!(plan_room(&request(&dup, ROOM_POOL, false), &[], 1_000).is_err());
        let mut old = request(&ok, ROOM_POOL, false);
        old.rules_version = "0".into();
        assert!(plan_room(&old, &[], 1_000).is_err());
        let mut corr = request(&ok, ROOM_POOL, false);
        corr.time_control = &TimeControl::Correspondence { days: 3 };
        assert!(plan_room(&corr, &[], 1_000).is_err());
        let mut variant = request(&ok, ROOM_POOL, false);
        variant.variant = "Aunt Janet";
        assert!(plan_room(&variant, &[], 1_000).is_err());
        let unknown_bot = [
            seat(0, a),
            Seat {
                seat: 1,
                account_id: b,
                bot: true,
            },
        ];
        assert!(plan_room(&request(&unknown_bot, ROOM_POOL, false), &[], 1_000).is_err());
        let g1 = bot("Greedy");
        let g2 = bot("Random");
        let bots_only = [seat(0, g1.account_id), seat(1, g2.account_id)];
        assert!(plan_room(&request(&bots_only, ROOM_POOL, false), &[g1, g2], 1_000).is_err());
    }

    /// `Partition` in the accounts service's `server/src/queue.rs`: the body of
    /// `POST /v1/matchmaking/queue`, which refuses any other type with a 422.
    #[derive(Debug, PartialEq, Deserialize)]
    struct Partition {
        game: String,
        variant: String,
        pool: String,
        rated: bool,
        rules_version: String,
    }

    /// Accounts copies the queued partition into `CreateRoom`, and opens the
    /// match only if the server names exactly the same one again.
    #[test]
    fn accounts_takes_the_queue_request_and_the_match_it_leads_to() {
        let config = config(true);
        for pool in config["pools"].as_array().unwrap() {
            let mut body = pool.clone();
            for field in ["game", "variant", "rules_version"] {
                body[field] = config[field].clone();
            }
            let queued: Partition = serde_json::from_value(body).expect("accounts' types");
            assert_eq!(queued.game, "skyjo");
            assert_eq!(queued.rated, queued.pool == "skyjo:ffa");

            let event = serde_json::from_value(serde_json::json!({
                "type": "CreateRoom",
                "request_id": Uuid::new_v4(),
                "pool": queued.pool,
                "variant": queued.variant,
                "rated": queued.rated,
                "rules_version": queued.rules_version,
                "seats": [
                    { "seat": 0, "account_id": Uuid::new_v4() },
                    { "seat": 1, "account_id": Uuid::new_v4() },
                ],
                "join_deadline": "2026-12-31T00:02:00Z",
                "start": "on_join",
                "time_control": { "realtime": { "turn_secs": 60 } },
            }));
            let Ok(AccountsEvent::CreateRoom {
                request_id,
                seats,
                pool,
                rules_version,
                variant,
                rated,
                time_control,
                join_deadline,
                ..
            }) = event
            else {
                panic!("{event:?}");
            };
            let request = CreateRoomRequest {
                request_id,
                seats: &seats,
                pool: &pool,
                rules_version,
                variant: &variant,
                rated,
                time_control: &time_control,
                join_deadline,
            };
            let plan = plan_room(&request, &[], 1_000).unwrap();
            let open = queue_open(Uuid::new_v4(), &build_room("ABCDEF".into(), &plan)).unwrap();
            let opened = Partition {
                game: "skyjo".into(),
                variant: open.variant,
                pool: open.pool,
                rated: open.rated,
                rules_version: open.rules_version,
            };
            assert_eq!(opened, queued);
            assert_eq!(open.request_id, Some(request_id));
        }
    }

    #[test]
    fn join_window_is_clamped() {
        let seats = [seat(0, Uuid::new_v4()), seat(1, Uuid::new_v4())];
        let mut req = request(&seats, ROOM_POOL, false);
        req.join_deadline = Some(900);
        assert_eq!(
            plan_room(&req, &[], 1_000).unwrap().join_secs,
            MIN_JOIN_SECS
        );
        req.join_deadline = None;
        assert_eq!(
            plan_room(&req, &[], 1_000).unwrap().join_secs,
            DEFAULT_JOIN_SECS
        );
    }

    #[test]
    fn built_room_is_reserved_and_opens_a_queue_match() {
        let greedy = bot("Greedy");
        let human = Uuid::new_v4();
        let seats = [seat(0, greedy.account_id), seat(1, human)];
        let plan = plan_room(&request(&seats, ROOM_POOL, false), &[greedy.clone()], 1_000).unwrap();
        let room = build_room("ABCDEF".into(), &plan);
        assert_eq!(room.creator, 1);
        assert_eq!(room.turn_timer_secs, Some(60));
        assert!(room.all_slots_filled());
        assert!(!all_humans_connected(&room));
        let local_ref = Uuid::new_v4();
        let open = queue_open(local_ref, &room).unwrap();
        assert_eq!(open.source, MatchSource::Queue);
        assert_eq!(open.request_id, Some(plan.info.request_id));
        assert!(!open.rated);
        assert_eq!(open.pool, ROOM_POOL);
        assert!(open.seats[0].bot);
        assert_eq!(open.seats[1].account_id, human);
    }
}
