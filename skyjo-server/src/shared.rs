//! Public links to finished replays. The contract is `docs/replay-links.md` in
//! game-accounts, which also keeps the links.
//!
//! [`build`] makes the public copy. It takes every stored struct apart field by
//! field, so a field added to a replay later does not compile here until
//! someone decides whether to publish it.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::{Next, from_fn, map_response};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use game_accounts::share::{
    SHARE_TOKEN_LEN, SHARED_HEADERS, ShareList, ShareState, SharedSeat, shared_names,
};
use serde::Serialize;
use skyjo_core::{CardValue, GameSnapshot, PlayerAction, RULES_REV, Slot};
use uuid::Uuid;

use crate::AppState;
use crate::accounts::{Accounts, human_accounts, is_human};
use crate::bot_names::{is_bot_name, public_strategy, same_name};
use crate::error::ServerError;
use crate::messages::PlayerSlotType;
use crate::persistence::{FinishedGame, GamePlayerSummary};
use crate::rate_limit::limits;
use crate::resume::{
    REPLAY_FORMAT, ReplayBundle, ReplayConfig, ReplayHeader, ReplayOutcome, ReplaySeat, ReplayStep,
    SeatRecord, action_label, decode_bundle_json,
};
use crate::visitor::Visitor;

// ---------------------------------------------------------------------------
// The public copy
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct PublicReplay {
    pub replay_format: u32,
    pub game: &'static str,
    pub rules_rev: u32,
    pub engine_build: String,
    /// The seat of whoever made the link.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_by: Option<usize>,
    pub header: PublicHeader,
    pub steps: Vec<PublicStep>,
}

#[derive(Debug, Serialize)]
pub struct PublicHeader {
    pub seats: Vec<PublicSeat>,
    pub config: PublicConfig,
    pub outcome: Option<PublicOutcome>,
}

#[derive(Debug, Serialize)]
pub struct PublicSeat {
    pub seat: usize,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_strategy: Option<String>,
    /// A bot that began the game in the seat of a person who had left.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stand_in: bool,
}

#[derive(Debug, Serialize)]
pub struct PublicConfig {
    pub rules_name: String,
    pub num_players: usize,
}

#[derive(Debug, Serialize)]
pub struct PublicOutcome {
    pub final_scores: Vec<i32>,
    pub winners: Vec<usize>,
    pub rounds: usize,
}

#[derive(Debug, Serialize)]
pub struct PublicStep {
    pub idx: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_seat: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<PlayerAction>,
    pub label: String,
    pub view_after: PublicView,
}

#[derive(Debug, Serialize)]
pub struct PublicView {
    pub num_players: usize,
    pub player_names: Arc<[String]>,
    pub num_rows: usize,
    pub num_cols: usize,
    pub round_number: usize,
    pub phase: String,
    pub current_player: usize,
    pub starter: usize,
    pub boards: Vec<Vec<Slot>>,
    pub deck: Vec<CardValue>,
    pub discard_piles: Vec<Vec<CardValue>>,
    pub cumulative_scores: Vec<i32>,
    pub going_out_player: Option<usize>,
}

/// Whether a computer played the seat from the start as nobody's substitute.
/// A seat it held for someone who left an earlier game in the room still has
/// that person's name, marked with " (Bot)".
fn is_own_bot(seat: &SeatRecord, name: &str) -> bool {
    !is_human(seat) && !seat.was_human && !name.ends_with(" (Bot)")
}

/// What each bot is called in public, and `None` for people and their stand-ins.
/// In a game from someone's device they may have named the bots after anyone,
/// so only names that come with the game are kept.
fn bot_names(own: &[bool], names: &[String], shared_by: Option<usize>) -> Vec<Option<String>> {
    let mut public: Vec<Option<String>> = names
        .iter()
        .zip(own)
        .map(|(name, &own)| (own && is_bot_name(name)).then(|| name.clone()))
        .collect();
    let mut taken: Vec<String> = public.iter().flatten().cloned().collect();
    taken.extend(shared_by.map(|i| names[i].clone()));
    for i in (0..names.len()).filter(|&i| own[i]) {
        if public[i].is_some() {
            continue;
        }
        let number = i + 1;
        let free = std::iter::once(format!("Computer {number}"))
            .chain((1..).map(|n| format!("Computer {number} ({n})")))
            .find(|name| !taken.iter().any(|t| same_name(t, name)));
        taken.extend(free.clone());
        public[i] = free;
    }
    public
}

/// Take people's names, and any a host gave the bots, out of a game's players.
/// `records` says who began the game in each seat; older games have none.
pub fn hide_names(players: &mut [GamePlayerSummary], records: &[SeatRecord]) {
    let own: Vec<bool> = players
        .iter()
        .enumerate()
        .map(|(i, p)| {
            p.is_bot
                && !p.name.ends_with(" (Bot)")
                && records
                    .iter()
                    .filter(|r| r.seat == i)
                    .all(|r| is_own_bot(r, &r.name))
        })
        .collect();
    let names: Vec<String> = players.iter().map(|p| p.name.clone()).collect();
    let bots = bot_names(&own, &names, None);
    let visible: Vec<SharedSeat> = names
        .iter()
        .zip(&bots)
        .map(|(name, bot)| SharedSeat {
            name: bot.as_deref().unwrap_or(name),
            public: bot.is_some(),
        })
        .collect();
    for (player, name) in players.iter_mut().zip(shared_names(&visible)) {
        player.name = name;
        player.bot_strategy = player.bot_strategy.as_deref().and_then(public_strategy);
    }
}

/// The public copy of a stored bundle. `None` if `sharer` was not a person in
/// this game, or if this version cannot read the stored replay.
pub fn build(game: &FinishedGame, sharer: Uuid) -> Option<PublicReplay> {
    let shared_by = game
        .seats
        .iter()
        .position(|r| is_human(r) && r.account_id == Some(sharer))?;
    copy(game, Some(shared_by))
}

/// A copy without anyone's name, for a game that nobody can prove to have
/// played in.
pub fn build_nameless(game: &FinishedGame) -> Option<PublicReplay> {
    copy(game, None)
}

fn copy(game: &FinishedGame, shared_by: Option<usize>) -> Option<PublicReplay> {
    let FinishedGame {
        bundle,
        seats: records,
        player_names,
        typed_name,
    } = game;
    let ReplayBundle {
        replay_format,
        game: _,
        rules_rev,
        engine_build,
        seed: _,
        header,
        steps,
    } = serde_json::from_slice(&decode_bundle_json(bundle).ok()?).ok()?;
    let ReplayHeader {
        seats,
        config,
        outcome,
    } = header;
    let ReplayConfig {
        rules_name,
        num_players,
    } = config;
    if replay_format != REPLAY_FORMAT
        || rules_rev != RULES_REV
        || crate::strategies::make_rules(&rules_name).is_err()
        || [records.len(), player_names.len(), seats.len()] != [num_players; 3]
        || records.iter().enumerate().any(|(i, r)| r.seat != i)
        || steps.is_empty()
    {
        return None;
    }

    let own: Vec<bool> = records
        .iter()
        .zip(player_names)
        .map(|(seat, name)| is_own_bot(seat, name))
        .collect();
    let bots = bot_names(&own, player_names, shared_by);
    let visible: Vec<SharedSeat> = player_names
        .iter()
        .enumerate()
        .map(|(i, name)| SharedSeat {
            name: bots[i].as_deref().unwrap_or(name),
            public: (Some(i) == shared_by && !typed_name) || bots[i].is_some(),
        })
        .collect();
    let names: Arc<[String]> = shared_names(&visible).into();

    let seats = seats
        .into_iter()
        .enumerate()
        .map(|(i, seat)| {
            // The game's own record says who played, not the bundle.
            let ReplaySeat {
                seat: _,
                account_id: _,
                display_name: _,
                symbol: _,
                bot_strategy: _,
            } = seat;
            PublicSeat {
                seat: i,
                display_name: names[i].clone(),
                bot_strategy: match &records[i].slot_type {
                    PlayerSlotType::Bot { strategy } => public_strategy(strategy),
                    PlayerSlotType::Human | PlayerSlotType::Empty => None,
                },
                stand_in: !is_human(&records[i]) && !is_own_bot(&records[i], &player_names[i]),
            }
        })
        .collect();
    let outcome = outcome.map(|outcome| {
        let ReplayOutcome {
            final_scores,
            winners,
            rounds,
        } = outcome;
        PublicOutcome {
            final_scores,
            winners,
            rounds,
        }
    });
    let steps = steps
        .into_iter()
        .map(|step| public_step(step, &names))
        .collect::<Option<_>>()?;

    Some(PublicReplay {
        replay_format,
        game: "skyjo",
        rules_rev,
        engine_build,
        shared_by,
        header: PublicHeader {
            seats,
            config: PublicConfig {
                rules_name,
                num_players,
            },
            outcome,
        },
        steps,
    })
}

fn public_step(step: ReplayStep, names: &Arc<[String]>) -> Option<PublicStep> {
    let ReplayStep {
        idx,
        actor_seat,
        action,
        // It holds the actor's name.
        label: _,
        view_after,
    } = step;
    let GameSnapshot {
        rules_rev: _,
        rng_mode: _,
        seed: _,
        action_count: _,
        num_players,
        player_names: _,
        num_rows,
        num_cols,
        round_number,
        phase,
        current_player,
        starter,
        boards,
        deck,
        discard_piles,
        cumulative_scores,
        going_out_player,
        turns_after_goer: _,
        last_round_goer: _,
        completed_rounds: _,
        current_round_turns: _,
    } = view_after;
    if [num_players, boards.len(), cumulative_scores.len()] != [names.len(); 3] {
        return None;
    }
    let actor = match actor_seat {
        Some(seat) => Some(names.get(seat)?.as_str()),
        None => None,
    };
    Some(PublicStep {
        idx,
        actor_seat,
        label: match &action {
            Some(action) => action_label(actor, action),
            None => "Deal".to_string(),
        },
        action,
        view_after: PublicView {
            num_players,
            player_names: names.clone(),
            num_rows,
            num_cols,
            round_number,
            phase,
            current_player,
            starter,
            boards,
            deck,
            discard_piles,
            cumulative_scores,
            going_out_player,
        },
    })
}

// ---------------------------------------------------------------------------
// Endpoints
// ---------------------------------------------------------------------------

/// Everything about shared replays under `/api`.
pub fn routes() -> Router<AppState> {
    let mine = Router::new()
        .route(
            "/replays/{local_ref}/share",
            get(share_state).post(start_sharing).delete(stop_sharing),
        )
        .route("/shares", get(my_shares))
        .layer(map_response(|mut response: Response| async {
            let private = HeaderValue::from_static("private, no-store");
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, private);
            response
        }));
    Router::new()
        .route(
            "/shared/{token}",
            get(shared_replay).layer(map_response(with_shared_headers)),
        )
        .merge(mine)
}

/// For the page at `/shared/{token}`, when this server also serves the site:
/// the headers of a shared replay, and where a program finds its data.
pub async fn page_headers(Path(token): Path<String>, request: Request, next: Next) -> Response {
    let mut response = with_shared_headers(next.run(request).await).await;
    let valid = token.len() == SHARE_TOKEN_LEN
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let link = format!("</skyjo/api/shared/{token}>; rel=\"alternate\"; type=\"application/json\"");
    if valid && let Ok(link) = link.parse() {
        response.headers_mut().insert(header::LINK, link);
    }
    response
}

/// The page itself, given the service that serves the app's `index.html`.
pub fn page<S: Clone + Send + Sync + 'static>(
    index: tower_http::services::ServeFile,
) -> axum::routing::MethodRouter<S> {
    axum::routing::get_service(index).layer(from_fn(page_headers))
}

async fn with_shared_headers(mut response: Response) -> Response {
    for (name, value) in SHARED_HEADERS {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

/// Logged here, because the answer must not tell a stranger what went wrong.
fn failed(e: impl std::fmt::Display) -> ServerError {
    tracing::error!("replay link failed: {e}");
    ServerError::InternalError("the replay could not be looked up".into())
}

/// Someone who played in a finished game with an account, and may share it.
struct Participant<'a> {
    accounts: &'a Accounts,
    game: FinishedGame,
    local_ref: Uuid,
    account: Uuid,
}

/// Everyone else gets the 404 of a game that does not exist, or a 503 while
/// tokens cannot be checked.
async fn participant<'a>(
    state: &'a AppState,
    local_ref: &str,
    headers: &HeaderMap,
) -> Result<Participant<'a>, ServerError> {
    let missing = || ServerError::GameNotFound;
    let accounts = state.persistence.accounts().ok_or_else(missing)?;
    let player = accounts.known_caller(headers)?.ok_or_else(missing)?;
    let local_ref = local_ref.parse().map_err(|_| missing())?;
    let game = state.persistence.finished_game(local_ref).await;
    let game = game.map_err(failed)?.ok_or_else(missing)?;
    if !human_accounts(&game.seats).contains(&player.id) {
        return Err(missing());
    }
    Ok(Participant {
        accounts,
        game,
        local_ref,
        account: player.id,
    })
}

/// The public copy as JSON, or `None` if this version cannot make one.
async fn public_copy(game: FinishedGame, sharer: Uuid) -> Result<Option<Vec<u8>>, ServerError> {
    tokio::task::spawn_blocking(move || {
        build(&game, sharer)
            .map(|copy| serde_json::to_vec(&copy))
            .transpose()
    })
    .await
    .map_err(failed)?
    .map_err(failed)
}

fn check_limit(
    state: &AppState,
    ip: std::net::IpAddr,
    resource: &'static str,
    limit: &crate::rate_limit::RateLimitConfig,
) -> Result<(), ServerError> {
    match state.rate_limiter.check(ip, resource, limit) {
        true => Ok(()),
        false => Err(ServerError::RateLimited),
    }
}

async fn share_state(
    State(state): State<AppState>,
    Path(local_ref): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ShareState>, ServerError> {
    let p = participant(&state, &local_ref, &headers).await?;
    let store = p.accounts.client().store();
    let share = store.replay_share(p.local_ref, p.account).await;
    let share = share.map_err(failed)?;
    // A link that is on can always be turned off.
    if share.is_none() && public_copy(p.game, p.account).await?.is_none() {
        return Err(ServerError::GameNotFound);
    }
    Ok(Json(share.into()))
}

async fn start_sharing(
    State(state): State<AppState>,
    Visitor(ip): Visitor,
    Path(local_ref): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ShareState>, ServerError> {
    check_limit(&state, ip, "share", &limits::SHARE)?;
    let p = participant(&state, &local_ref, &headers).await?;
    if public_copy(p.game, p.account).await?.is_none() {
        return Err(ServerError::GameNotFound);
    }
    let _permit = enter_store(&state)?;
    let now = game_accounts::client::unix_now();
    let store = p.accounts.client().store();
    let share = store.share_replay(p.local_ref, p.account, now).await;
    Ok(Json(Some(share.map_err(failed)?).into()))
}

async fn stop_sharing(
    State(state): State<AppState>,
    Visitor(ip): Visitor,
    Path(local_ref): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ShareState>, ServerError> {
    check_limit(&state, ip, "share", &limits::SHARE)?;
    let p = participant(&state, &local_ref, &headers).await?;
    let _permit = enter_store(&state)?;
    let store = p.accounts.client().store();
    let stopped = store.stop_sharing_replay(p.local_ref, p.account).await;
    stopped.map_err(failed)?;
    Ok(Json(ShareState::default()))
}

/// Links are in the game's store, so they wait for a deploy like moves do.
fn enter_store(state: &AppState) -> Result<tokio::sync::OwnedRwLockReadGuard<()>, ServerError> {
    let permit = state.persistence.gate().enter();
    permit.map_err(|paused| ServerError::Paused(paused.retry_after_ms))
}

/// All of the caller's links, for the history page of the accounts site. A 404
/// tells it that this server cannot share.
async fn my_shares(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<ShareList>, ServerError> {
    let accounts = state.persistence.accounts();
    let accounts = accounts.ok_or(ServerError::GameNotFound)?;
    let player = accounts.verify_bearer(&headers)?;
    let player = player.ok_or(ServerError::Unauthorized)?;
    let shares = accounts.client().store().replay_shares(player.id).await;
    Ok(Json(shares.map_err(failed)?.into()))
}

/// A replay someone made public. Every token that does not work gets the same
/// 404, whatever the reason.
async fn shared_replay(
    State(state): State<AppState>,
    Visitor(ip): Visitor,
    Path(token): Path<String>,
) -> Result<Response, ServerError> {
    check_limit(&state, ip, "shared_view", &limits::SHARED_VIEW)?;
    let stopped = || ServerError::GameNotFound;
    let accounts = state.persistence.accounts().ok_or_else(stopped)?;
    let share = accounts.client().shared_replay(&token).await;
    let share = share.map_err(failed)?.ok_or_else(stopped)?;
    let game = state.persistence.finished_game(share.local_ref).await;
    let game = game.map_err(failed)?.ok_or_else(stopped)?;
    let copy = public_copy(game, share.account_id).await?;
    let copy = copy.ok_or(ServerError::ReplayUnreadable)?;
    Ok(([(header::CONTENT_TYPE, "application/json")], copy).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resume::{build_replay_bundle, encode_bundle};
    use crate::room::{Room, RoomPhase};
    use skyjo_core::RandomStrategy;

    fn play_to_end(room: &mut Room) {
        while room.phase == RoomPhase::InGame {
            if room.is_current_player_bot() {
                room.apply_bot_action().unwrap();
                continue;
            }
            let game = room.game.as_mut().unwrap();
            if let Some(seat) = game.current_player_index() {
                let action = game.get_bot_action(&RandomStrategy).unwrap();
                room.apply_action(seat, action).unwrap();
            } else {
                room.continue_round().unwrap();
            }
        }
    }

    fn finished(room: &Room) -> FinishedGame {
        let (seats, config) = room.game_record.clone().unwrap();
        let bundle = build_replay_bundle(&config, &seats, RULES_REV, &room.action_log).unwrap();
        FinishedGame {
            bundle: encode_bundle(&bundle).unwrap(),
            seats,
            player_names: config.player_names,
            typed_name: false,
        }
    }

    fn edited(game: &FinishedGame, edit: impl Fn(&mut ReplayBundle)) -> FinishedGame {
        let json = decode_bundle_json(&game.bundle).unwrap();
        let mut bundle = serde_json::from_slice(&json).unwrap();
        edit(&mut bundle);
        FinishedGame {
            bundle: encode_bundle(&bundle).unwrap(),
            seats: game.seats.clone(),
            player_names: game.player_names.clone(),
            typed_name: game.typed_name,
        }
    }

    /// Benedict left the room's previous game, so a bot began this one in his
    /// seat, under his name and with his account. The host named a strategy
    /// after someone, and called herself what a hidden person would be called.
    #[test]
    fn hidden_people_stay_hidden_wherever_their_names_are() {
        let (ann, ben) = (Uuid::new_v4(), Uuid::new_v4());
        let mut room = Room::new("SECRET".into(), "Player 2".into(), 4, None, 0, 0);
        room.players[0].account_id = Some(ann);
        for (seat, name) in [(1, "Benedict"), (3, "Zebulon")] {
            room.players[seat] = room.players[0].clone();
            room.players[seat].name = name.into();
            room.players[seat].account_id = None;
            room.players[seat].ready = true;
        }
        room.players[1].account_id = Some(ben);
        room.configure_slot(2, "Bot:Greedy").unwrap();
        room.convert_seat_to_bot(1, "Random");
        room.players[3].ready = true;
        room.start_game().unwrap();
        play_to_end(&mut room);
        let strategy = "Genetic:Cleopatra".to_string();
        let mut game = edited(&finished(&room), |bundle| {
            bundle.header.seats[2].bot_strategy = Some("Genetic:Cleopatra".into());
        });
        game.seats[2].slot_type = PlayerSlotType::Bot { strategy };
        let bot = game.player_names[2].clone();

        let copy = build(&game, ann).unwrap();
        let names = ["Player 2", "Player 2 (1)", &bot, "Player 4"];
        assert!(copy.header.seats.iter().map(|s| &s.display_name).eq(&names));
        let strategies = copy.header.seats.iter().map(|s| s.bot_strategy.as_deref());
        assert!(strategies.eq([None, Some("Random"), Some("Genetic"), None]));
        let stand_ins = copy.header.seats.iter().map(|s| s.stand_in);
        assert!(stand_ins.eq([false, true, false, false]));
        assert_eq!(copy.shared_by, Some(0));
        assert_eq!(copy.steps.len(), room.action_log.len() + 1);
        assert_eq!(copy.steps[0].label, "Deal");
        for step in &copy.steps {
            assert!(step.view_after.player_names.iter().eq(&names));
            if let Some(seat) = step.actor_seat {
                assert!(step.label.starts_with(names[seat]), "{}", step.label);
            }
        }
        let text = serde_json::to_string(&copy).unwrap();
        for secret in [
            "Benedict",
            "Zebulon",
            "Cleopatra",
            "SECRET",
            "account",
            "seed",
        ] {
            assert!(!text.contains(secret), "{secret}");
        }
        for id in [ann, ben, room.game_id.unwrap()] {
            assert!(!text.contains(&id.to_string()));
        }

        let text = serde_json::to_string(&build_nameless(&game).unwrap()).unwrap();
        assert!(text.contains("Player 1") && text.contains(&bot));
        for secret in ["Benedict", "Zebulon", "Cleopatra", "shared_by", "seed"] {
            assert!(!text.contains(secret), "{secret}");
        }

        assert!(build(&game, ben).is_none(), "a bot had his seat");
        assert!(build(&game, Uuid::new_v4()).is_none());
    }

    /// Games uploaded before the account's name was put on its seat.
    #[test]
    fn a_name_typed_on_a_device_is_not_published() {
        let ann = Uuid::new_v4();
        let mut room = Room::new("R".into(), "Grandma".into(), 2, None, 0, 0);
        room.players[0].account_id = Some(ann);
        room.configure_slot(1, "Bot:Greedy").unwrap();
        room.players[1].name = "Benedict".into();
        room.start_game().unwrap();
        play_to_end(&mut room);
        let mut game = finished(&room);
        game.typed_name = true;
        let text = serde_json::to_string(&build(&game, ann).unwrap()).unwrap();
        assert!(text.contains("Player 1") && text.contains("Computer 2"));
        assert!(!text.contains("Grandma") && !text.contains("Benedict"));
    }

    #[test]
    fn replays_of_other_versions_are_not_published() {
        let ann = Uuid::new_v4();
        let mut room = Room::new("R".into(), "Ann".into(), 2, None, 0, 0);
        room.players[0].account_id = Some(ann);
        room.configure_slot(1, "Bot:Greedy").unwrap();
        room.start_game().unwrap();
        play_to_end(&mut room);
        let game = finished(&room);
        assert!(build(&game, ann).is_some());

        let edits: [fn(&mut ReplayBundle); 6] = [
            |b| b.replay_format += 1,
            |b| b.rules_rev -= 1,
            |b| b.header.config.rules_name = "House rules by Benedict".into(),
            |b| b.steps.clear(),
            |b| b.steps[3].actor_seat = Some(2),
            |b| b.steps[3].view_after.boards.truncate(1),
        ];
        for (i, edit) in edits.into_iter().enumerate() {
            assert!(build(&edited(&game, edit), ann).is_none(), "edit {i}");
        }
        let mut fewer = edited(&game, |_| {});
        fewer.seats.pop();
        assert!(build(&fewer, ann).is_none());
        fewer.bundle = b"{}".to_vec();
        assert!(build(&fewer, ann).is_none());
    }
}
