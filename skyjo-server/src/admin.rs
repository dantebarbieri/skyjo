//! Offline deploy-gate checks (design §8.5): `game-admin check-compat` and
//! `game-admin export-replays`. A candidate image runs them against the live
//! store, opened read-only, before it may replace the running server.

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
            crate::room::make_rules(&config.rules_name).unwrap(),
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
