//! Offline deploy-gate checks (design §8.5): `game-admin check-compat` and
//! `game-admin export-replays`. A candidate image runs them against the live
//! store, opened read-only, before it may replace the running server.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use uuid::Uuid;

use crate::persistence::{Persistence, PersistenceError};
use crate::resume::{self, ActiveGameRoom};

#[derive(Debug, Serialize, PartialEq)]
pub struct Incompatible {
    pub local_ref: Uuid,
    pub room_code: Option<String>,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct CompatReport {
    pub rules_rev: u32,
    pub engine_build: &'static str,
    /// False when the store predates migration 006 (no durable game log):
    /// it then has no resumable games, and the new build migrates it on boot.
    pub durable_log: bool,
    pub active: usize,
    pub incompatible: Vec<Incompatible>,
}

impl CompatReport {
    pub fn is_compatible(&self) -> bool {
        self.incompatible.is_empty()
    }
}

/// Why `room` can't be resumed by this build, if it can't: its `rules_rev`
/// differs, or replaying its log doesn't reproduce every stored `state_hash`.
pub fn check_room(room: &ActiveGameRoom) -> Option<String> {
    resume::rebuild_game(&room.config, room.rules_rev, &room.actions)
        .err()
        .map(|e| e.to_string())
}

/// Check every `active` room against this build.
pub async fn check_compat(store: &Persistence) -> Result<CompatReport, PersistenceError> {
    let durable_log = store.has_durable_log().await?;
    let rooms = if durable_log {
        store.load_active_game_rooms().await?
    } else {
        Vec::new()
    };
    let active = rooms.len();
    let incompatible = rooms
        .into_iter()
        .filter_map(|entry| match entry {
            Ok(room) => check_room(&room).map(|reason| Incompatible {
                local_ref: room.local_ref,
                room_code: Some(room.room_code),
                reason,
            }),
            Err((local_ref, reason)) => Some(Incompatible {
                local_ref,
                room_code: None,
                reason: format!("unreadable record: {reason}"),
            }),
        })
        .collect();
    Ok(CompatReport {
        rules_rev: skyjo_core::RULES_REV,
        engine_build: resume::ENGINE_BUILD,
        durable_log,
        active,
        incompatible,
    })
}

/// What [`check_stored`] opened and what went wrong. Only counts and fixed
/// texts: no name, room code, account or message from the data itself.
#[derive(Debug, Default, Serialize)]
pub struct StoredReport {
    pub finished_games: usize,
    pub stored_replays: usize,
    /// Finished rooms that have a log but no stored replay.
    pub replays_built_now: usize,
    pub replay_links: usize,
    pub running_games: usize,
    pub saved_lobbies: usize,
    pub problems: BTreeMap<&'static str, usize>,
    /// The internal IDs behind `problems`, for whoever looks into one.
    #[serde(skip)]
    pub affected: Vec<(&'static str, Uuid)>,
}

impl StoredReport {
    fn problem(&mut self, what: &'static str, local_ref: Uuid) {
        *self.problems.entry(what).or_default() += 1;
        self.affected.push((what, local_ref));
    }
}

/// Open everything the store keeps, as this build would: the score sheet and
/// the moves of every finished game, every stored replay (also played again
/// from its log), every shared replay, every running game and saved lobby.
/// Only reads. The store must have had all of this build's migrations.
pub async fn check_stored(store: &Persistence) -> Result<StoredReport, PersistenceError> {
    let mut report = StoredReport::default();

    let finished: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT g.id, (SELECT count(*) FROM game_players p WHERE p.game_id = g.id)::INT
         FROM games g JOIN game_states s ON s.id = g.game_state_id
         WHERE s.name = 'completed' ORDER BY g.created_at, g.id",
    )
    .fetch_all(store.pool())
    .await?;
    report.finished_games = finished.len();
    let mut scores = BTreeMap::new();
    for (id, seats) in finished {
        let Ok(sheet) = store.get_game_detail(id, Default::default()).await else {
            report.problem("a score sheet does not open", id);
            continue;
        };
        let last = sheet.rounds.last().map(|round| {
            let totals = round.scores.iter().map(|s| s.cumulative_score);
            totals.collect::<Vec<_>>()
        });
        let totals: Vec<i64> = sheet.players.iter().map(|p| p.final_score).collect();
        if totals.len() != seats as usize || last.as_ref() != Some(&totals) {
            report.problem("a score sheet does not add up", id);
        }
        match store.reconstruct_game_history(id).await {
            Ok(game) if game.rounds.len() == sheet.rounds.len() => {}
            _ => report.problem("the moves of a game do not open", id),
        }
        scores.insert(id, totals);
    }

    for id in store.list_replay_bundles().await? {
        report.stored_replays += 1;
        let json = store.load_stored_bundle(id).await.ok().flatten();
        let bundle = json.and_then(|j| serde_json::from_slice::<resume::ReplayBundle>(&j).ok());
        let Some(bundle) = bundle else {
            report.problem("a stored replay does not open", id);
            continue;
        };
        if bundle.replay_format != resume::REPLAY_FORMAT
            || bundle.rules_rev != skyjo_core::RULES_REV
        {
            report.problem("a stored replay has an unknown format", id);
            continue;
        }
        let outcome = bundle.header.outcome.as_ref();
        let result = outcome.map(|o| o.final_scores.iter().map(|&s| i64::from(s)).collect());
        if scores.get(&id).is_some_and(|s| result.as_ref() != Some(s)) {
            report.problem("a stored replay and its score sheet differ", id);
        }
        match store.load_game_room(id).await? {
            Some(Ok(room)) if plays_again(&room, &bundle) => {}
            _ => report.problem("a stored replay does not match its log", id),
        }
    }

    for entry in store.load_finished_rooms_without_bundle().await? {
        report.replays_built_now += 1;
        let (id, built) = match entry {
            Ok(room) => {
                let built = resume::build_replay_bundle(
                    &room.config,
                    &room.seats,
                    room.rules_rev,
                    &room.actions,
                );
                (room.local_ref, built.is_ok())
            }
            Err((id, _)) => (id, false),
        };
        if !built {
            report.problem("the replay of a finished game cannot be built", id);
        }
    }

    for (local_ref, account) in replay_links(store).await? {
        report.replay_links += 1;
        let game = store.finished_game(local_ref).await.ok().flatten();
        if game.is_none_or(|game| crate::shared::build(&game, account).is_none()) {
            report.problem("a shared replay does not open", local_ref);
        }
    }

    let running = check_compat(store).await?;
    report.running_games = running.active;
    for room in running.incompatible {
        report.problem("a running game cannot be resumed", room.local_ref);
    }
    let lobbies = store.load_all_room_snapshots().await?;
    report.saved_lobbies = lobbies.len();
    for lobby in lobbies {
        crate::room::Room::from_snapshot(lobby);
    }
    Ok(report)
}

/// Whether the log of a finished game still leads to its stored replay.
fn plays_again(room: &ActiveGameRoom, stored: &resume::ReplayBundle) -> bool {
    resume::build_replay_bundle(&room.config, &room.seats, room.rules_rev, &room.actions).is_ok_and(
        |now| {
            let same = |(a, b): (&resume::ReplayStep, &resume::ReplayStep)| {
                a.action == b.action && a.view_after == b.view_after
            };
            now.steps.len() == stored.steps.len() && now.steps.iter().zip(&stored.steps).all(same)
        },
    )
}

/// The games behind the replay links that are on, and who turned each on.
/// The accounts library keeps them in its own schema.
async fn replay_links(store: &Persistence) -> Result<Vec<(Uuid, Uuid)>, PersistenceError> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('game_accounts.replay_shares') IS NOT NULL")
            .fetch_one(store.pool())
            .await?;
    if !exists {
        return Ok(Vec::new());
    }
    Ok(
        sqlx::query_as("SELECT local_ref::uuid, account_id::uuid FROM game_accounts.replay_shares")
            .fetch_all(store.pool())
            .await?,
    )
}

#[derive(Debug, Serialize, PartialEq)]
pub struct ExportedReplay {
    pub local_ref: Uuid,
    pub file: String,
    /// `stored` (from `game_replays`) or `generated` (rebuilt from the log of
    /// a finished room that has no bundle).
    pub source: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ExportReport {
    pub exported: Vec<ExportedReplay>,
    pub failed: Vec<Incompatible>,
}

/// Write every stored bundle, plus the bundle this build would write now for
/// each finished room missing one, as `<dir>/<local_ref>.json`, and an
/// `index.json` listing them. Rooms whose bundle can't be built are reported
/// in `failed`.
pub async fn export_replays(
    store: &Persistence,
    dir: &Path,
) -> Result<ExportReport, PersistenceError> {
    std::fs::create_dir_all(dir)?;
    let mut exported = Vec::new();
    let mut failed = Vec::new();
    if !store.has_durable_log().await? {
        std::fs::write(dir.join("index.json"), b"[]")?;
        return Ok(ExportReport { exported, failed });
    }

    for local_ref in store.list_replay_bundles().await? {
        if let Some(json) = store.load_stored_bundle(local_ref).await? {
            exported.push(write_bundle(dir, local_ref, &json, "stored")?);
        }
    }

    for entry in store.load_finished_rooms_without_bundle().await? {
        let room = match entry {
            Ok(room) => room,
            Err((local_ref, reason)) => {
                failed.push(Incompatible {
                    local_ref,
                    room_code: None,
                    reason: format!("unreadable record: {reason}"),
                });
                continue;
            }
        };
        match resume::build_replay_bundle(&room.config, &room.seats, room.rules_rev, &room.actions)
        {
            Ok(bundle) => {
                let json = serde_json::to_vec(&bundle)?;
                exported.push(write_bundle(dir, room.local_ref, &json, "generated")?);
            }
            Err(e) => failed.push(Incompatible {
                local_ref: room.local_ref,
                room_code: Some(room.room_code),
                reason: e.to_string(),
            }),
        }
    }

    std::fs::write(
        dir.join("index.json"),
        serde_json::to_vec_pretty(&exported)?,
    )?;
    Ok(ExportReport { exported, failed })
}

fn write_bundle(
    dir: &Path,
    local_ref: Uuid,
    json: &[u8],
    source: &'static str,
) -> Result<ExportedReplay, PersistenceError> {
    let file = format!("{local_ref}.json");
    std::fs::write(dir.join(&file), json)?;
    Ok(ExportedReplay {
        local_ref,
        file,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::PlayerSlotType;
    use crate::resume::{GameRoomConfig, LoggedAction, SeatRecord};
    use skyjo_core::{InteractiveGame, PlayerAction};

    fn config() -> GameRoomConfig {
        GameRoomConfig {
            seed: 42,
            rules_name: "Standard".to_string(),
            num_players: 2,
            creator: 0,
            player_names: vec!["A".into(), "B".into()],
            turn_timer_secs: None,
            disconnect_bot_timeout_secs: None,
            banned_ips: vec![],
            genetic_genome: None,
            genetic_games_trained: 0,
            genetic_generation: 0,
            queue: None,
            local: None,
            party_id: None,
        }
    }

    fn room_with_log(n: usize) -> ActiveGameRoom {
        let config = config();
        let mut game = InteractiveGame::new(
            crate::strategies::make_rules(&config.rules_name).unwrap(),
            2,
            config.player_names.clone(),
            config.seed,
        )
        .unwrap();
        let mut actions = Vec::new();
        for (idx, (seat, pos)) in [(0, 0), (0, 1), (1, 0), (1, 1)]
            .into_iter()
            .take(n)
            .enumerate()
        {
            let action = PlayerAction::InitialFlip { position: pos };
            game.apply_action(action.clone()).unwrap();
            actions.push(LoggedAction {
                idx: idx as u64,
                actor_seat: Some(seat),
                action,
                state_hash: resume::state_hash(&game),
            });
        }
        ActiveGameRoom {
            local_ref: Uuid::new_v4(),
            room_code: "ABCDEF".into(),
            seats: (0..2)
                .map(|seat| SeatRecord {
                    seat,
                    name: format!("P{seat}"),
                    slot_type: PlayerSlotType::Human,
                    was_human: true,
                    user_id: None,
                    token_hash: None,
                    account_id: None,
                    account_kind: None,
                })
                .collect(),
            config,
            rules_rev: skyjo_core::RULES_REV,
            engine_build: resume::ENGINE_BUILD.into(),
            actions,
        }
    }

    #[test]
    fn a_room_this_build_replays_is_compatible() {
        assert_eq!(check_room(&room_with_log(4)), None);
    }

    #[test]
    fn a_rules_rev_bump_is_incompatible() {
        let mut room = room_with_log(2);
        room.rules_rev += 1;
        assert!(check_room(&room).unwrap().contains("rules_rev"));
    }

    #[test]
    fn a_replay_that_changes_state_hash_is_incompatible() {
        // Simulates an engine change that forgot to bump RULES_REV.
        let mut room = room_with_log(3);
        room.actions[1].state_hash[0] ^= 0xff;
        assert!(check_room(&room).unwrap().contains("hash mismatch"));
    }
}
