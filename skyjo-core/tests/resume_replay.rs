//! Crash/resume guarantees for per-decision RNG games: rebuilding a game from
//! its seed and action log must land on the exact state of a game that never
//! stopped, and continuing from there must stay identical to the end.

use chacha20::ChaCha12Rng;
use rand::SeedableRng;
use sha2::{Digest, Sha256};
use skyjo_core::*;

const BOT_A: usize = 1;
const BOT_B: usize = 2;

/// Seat driver that only depends on the game state and action index, the way
/// the server's seats behave (humans are modelled as a seeded random player).
fn next_action(game: &mut InteractiveGame, takeover_at: Option<u64>) -> PlayerAction {
    let seat = game.current_player_index();
    let is_bot = match seat {
        Some(s) if s == BOT_A || s == BOT_B => true,
        Some(_) => takeover_at.is_some_and(|at| game.action_count() >= at),
        None => true,
    };
    if is_bot {
        let strategy: Box<dyn Strategy> = match seat {
            Some(BOT_A) => Box::new(GreedyStrategy),
            Some(BOT_B) => Box::new(StatisticianStrategy),
            // Disconnected humans are taken over by the Random bot.
            _ => Box::new(RandomStrategy),
        };
        return game.get_bot_action(&*strategy).unwrap();
    }
    // "Human": a random player whose choices are independent of the engine RNG.
    let mut human_rng = ChaCha12Rng::seed_from_u64(0xC0FFEE ^ game.action_count());
    pick_human_action(&game.get_full_state(), &mut human_rng)
}

fn pick_human_action(state: &InteractiveGameState, rng: &mut ChaCha12Rng) -> PlayerAction {
    use rand::RngExt;
    let board = &state.boards[state.current_player];
    let hidden: Vec<usize> = board
        .iter()
        .enumerate()
        .filter(|(_, s)| matches!(s, VisibleSlot::Hidden))
        .map(|(i, _)| i)
        .collect();
    let placeable: Vec<usize> = board
        .iter()
        .enumerate()
        .filter(|(_, s)| !matches!(s, VisibleSlot::Cleared))
        .map(|(i, _)| i)
        .collect();
    match &state.action_needed {
        ActionNeeded::ChooseInitialFlips { player, .. } => {
            let hidden: Vec<usize> = state.boards[*player]
                .iter()
                .enumerate()
                .filter(|(_, s)| matches!(s, VisibleSlot::Hidden))
                .map(|(i, _)| i)
                .collect();
            PlayerAction::InitialFlip {
                position: hidden[rng.random_range(0..hidden.len())],
            }
        }
        ActionNeeded::ChooseDraw { drawable_piles, .. } => {
            let usable: Vec<usize> = drawable_piles
                .iter()
                .copied()
                .filter(|&p| state.discard_tops[p].is_some())
                .collect();
            if usable.is_empty() || rng.random_bool(0.5) {
                PlayerAction::DrawFromDeck
            } else {
                PlayerAction::DrawFromDiscard {
                    pile_index: usable[rng.random_range(0..usable.len())],
                }
            }
        }
        ActionNeeded::ChooseDeckDrawAction { .. } => {
            if hidden.is_empty() || rng.random_bool(0.5) {
                PlayerAction::KeepDeckDraw {
                    position: placeable[rng.random_range(0..placeable.len())],
                }
            } else {
                PlayerAction::DiscardAndFlip {
                    position: hidden[rng.random_range(0..hidden.len())],
                }
            }
        }
        ActionNeeded::ChooseDiscardDrawPlacement { .. } => PlayerAction::PlaceDiscardDraw {
            position: placeable[rng.random_range(0..placeable.len())],
        },
        ActionNeeded::RoundOver { .. } => PlayerAction::ContinueToNextRound,
        ActionNeeded::GameOver { .. } => unreachable!("no action at game over"),
    }
}

fn new_game(seed: u64, players: usize) -> InteractiveGame {
    InteractiveGame::new(
        Box::new(StandardRules),
        players,
        (0..players).map(|p| format!("P{p}")).collect(),
        seed,
    )
    .unwrap()
}

/// Play a game to the end, returning the action log and the snapshot after
/// every action (index `i` = state after `i` actions).
fn play(
    seed: u64,
    players: usize,
    takeover_at: Option<u64>,
) -> (Vec<PlayerAction>, Vec<GameSnapshot>) {
    let mut game = new_game(seed, players);
    let mut actions = Vec::new();
    let mut snapshots = vec![game.snapshot()];
    while !game.is_game_over() {
        assert!(actions.len() < 50_000, "game did not terminate");
        let action = next_action(&mut game, takeover_at);
        game.apply_action(action.clone()).unwrap();
        actions.push(action);
        snapshots.push(game.snapshot());
    }
    (actions, snapshots)
}

/// Resume from a crash after `k` committed actions and verify the rest of the
/// game matches the uninterrupted run exactly.
fn assert_resume_matches(
    seed: u64,
    players: usize,
    takeover_at: Option<u64>,
    actions: &[PlayerAction],
    snapshots: &[GameSnapshot],
    k: usize,
) {
    let mut game = InteractiveGame::replay(
        Box::new(StandardRules),
        players,
        (0..players).map(|p| format!("P{p}")).collect(),
        seed,
        actions[..k].iter().cloned(),
    )
    .unwrap();
    assert_eq!(
        game.snapshot(),
        snapshots[k],
        "replayed state differs at {k}"
    );
    for (i, expected) in snapshots.iter().enumerate().skip(k + 1) {
        let action = next_action(&mut game, takeover_at);
        game.apply_action(action).unwrap();
        assert_eq!(
            &game.snapshot(),
            expected,
            "resumed from {k}, diverged at {i}"
        );
    }
    assert!(game.is_game_over());
}

fn round_transitions(snapshots: &[GameSnapshot]) -> Vec<usize> {
    snapshots
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[1].round_number != w[0].round_number)
        .map(|(i, _)| i)
        .collect()
}

fn reshuffles(snapshots: &[GameSnapshot]) -> Vec<usize> {
    snapshots
        .windows(2)
        .enumerate()
        .filter(|(_, w)| {
            w[1].round_number == w[0].round_number && w[1].deck.len() > w[0].deck.len()
        })
        .map(|(i, _)| i)
        .collect()
}

#[test]
fn two_bots_one_human_resume_at_every_point() {
    let (actions, snapshots) = play(7, 3, None);
    assert!(
        !round_transitions(&snapshots).is_empty(),
        "fixture must cross a round boundary"
    );
    // Covers points before and after every bot decision and the round transitions.
    for k in 0..=actions.len() {
        assert_resume_matches(7, 3, None, &actions, &snapshots, k);
    }
}

#[test]
fn resume_around_bot_takeover() {
    let takeover = Some(40);
    let (actions, snapshots) = play(11, 3, takeover);
    for k in 35..=45 {
        assert_resume_matches(11, 3, takeover, &actions, &snapshots, k);
    }
}

#[test]
fn resume_around_mid_round_reshuffle() {
    // Eight random-ish seats burn through the deck; find a seed with a reshuffle.
    let (seed, actions, snapshots) = (0..50u64)
        .map(|seed| {
            let (a, s) = play(seed, 8, Some(0));
            (seed, a, s)
        })
        .find(|(_, _, s)| !reshuffles(s).is_empty())
        .expect("some seed reshuffles mid-round");
    for &r in &reshuffles(&snapshots) {
        for k in r.saturating_sub(2)..=(r + 2).min(actions.len()) {
            assert_resume_matches(seed, 8, Some(0), &actions, &snapshots, k);
        }
    }
}

#[test]
fn bot_decisions_do_not_consume_gameplay_rng() {
    // Asking a bot for its move (and discarding it) must not change the deal.
    let mut a = new_game(3, 3);
    let mut b = new_game(3, 3);
    for _ in 0..5 {
        let _ = b.get_bot_action(&RandomStrategy).unwrap();
    }
    let action = a.get_bot_action(&RandomStrategy).unwrap();
    let again = b.get_bot_action(&RandomStrategy).unwrap();
    assert_eq!(format!("{action:?}"), format!("{again:?}"));
    a.apply_action(action).unwrap();
    b.apply_action(again).unwrap();
    assert_eq!(a.snapshot(), b.snapshot());
}

#[test]
fn per_decision_history_is_tagged() {
    let (_, snapshots) = play(5, 2, Some(0));
    assert_eq!(snapshots[0].rng_mode, RngMode::PerDecision);
    assert_eq!(snapshots[0].rules_rev, RULES_REV);
    let history = new_game(5, 2).build_history();
    let json = serde_json::to_value(&history).unwrap();
    assert_eq!(json["rng_mode"], "per_decision");
    let legacy: GameHistory = serde_json::from_value({
        let mut v = json.clone();
        v.as_object_mut().unwrap().remove("rng_mode");
        v
    })
    .unwrap();
    assert_eq!(legacy.rng_mode, RngMode::Legacy);
}

#[test]
fn rejected_action_leaves_state_untouched() {
    let mut game = new_game(9, 2);
    while !matches!(
        game.get_action_needed(),
        ActionNeeded::ChooseDeckDrawAction { .. }
    ) {
        let action = match game.get_action_needed() {
            ActionNeeded::ChooseDraw { .. } => PlayerAction::DrawFromDeck,
            _ => game.get_bot_action(&RandomStrategy).unwrap(),
        };
        game.apply_action(action).unwrap();
    }
    let player = game.current_player_index().unwrap();
    let revealed = game.get_full_state().boards[player]
        .iter()
        .position(|s| matches!(s, VisibleSlot::Revealed(_)))
        .unwrap();
    let before = game.snapshot();
    assert!(
        game.apply_action(PlayerAction::DiscardAndFlip { position: revealed })
            .is_err()
    );
    assert_eq!(game.snapshot(), before);
}

#[test]
fn per_decision_games_match_golden_baseline() {
    let mut digest = Sha256::new();
    for seed in [0u64, 1, 42, u64::MAX] {
        let mut game = new_game(seed, 4);
        while !game.is_game_over() {
            let action = game.get_bot_action(&RandomStrategy).unwrap();
            game.apply_action(action).unwrap();
        }
        digest.update(serde_json::to_vec(&game.build_history()).unwrap());
        digest.update(b"\n");
    }
    let hash: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        hash,
        "ecb8e50ea78767a8c3aa58fdd3fbd168608a155b444f59bb30c52600212bf7e8"
    );
}
