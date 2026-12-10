use sha2::{Digest, Sha256};
use skyjo_core::*;

#[test]
fn seeded_histories_match_rand_09_baseline() {
    let mut digest = Sha256::new();
    let mut interactive_digest = Sha256::new();
    // Recorded before the rand 0.10 migration; includes full decks and actions,
    // not just final scores, to detect RNG or sampling changes.
    for case in [0, 1, 2, 3, 4, 5, 21, 42, 70, 99, 500, 1499] {
        let seed = match case {
            0 => 0,
            1 => 1,
            2 => 42,
            3 => u32::MAX as u64,
            4 => u32::MAX as u64 + 1,
            5 => u64::MAX,
            _ => (case as u64).wrapping_mul(0x9e3779b97f4a7c15),
        };
        let strategies = (0..2 + case % 7)
            .map(|player| -> Box<dyn Strategy> {
                let kind = if case % 3 == 0 {
                    0
                } else {
                    (case / 7 + player) % 11
                };
                match kind {
                    0 => Box::new(RandomStrategy),
                    1 => Box::new(GreedyStrategy),
                    2 => Box::new(DefensiveStrategy),
                    3 => Box::new(ClearerStrategy),
                    4 => Box::new(StatisticianStrategy),
                    5 => Box::new(RusherStrategy),
                    6 => Box::new(GamblerStrategy),
                    7 => Box::new(SurvivorStrategy),
                    8 => Box::new(MimicStrategy),
                    9 => Box::new(SaboteurStrategy),
                    _ => Box::new(GeneticStrategy::new(
                        (0..GENOME_SIZE)
                            .map(|i| ((i % 97) as f32 - 48.0) / 97.0)
                            .collect(),
                        100,
                    )),
                }
            })
            .collect();
        let history = Game::new(Box::new(StandardRules), strategies, seed)
            .unwrap()
            .play()
            .unwrap();
        digest.update(serde_json::to_vec(&history).unwrap());
        digest.update(b"\n");

        let players = 2 + case % 7;
        let mut game = InteractiveGame::new_with_rng_mode(
            Box::new(StandardRules),
            players,
            (0..players).map(|p| format!("Player {p}")).collect(),
            seed,
            RngMode::Legacy,
        )
        .unwrap();
        let mut steps = 0;
        while !matches!(game.get_action_needed(), ActionNeeded::GameOver { .. }) {
            assert!(steps < 100_000, "interactive game {case} did not terminate");
            let action = game.get_bot_action(&RandomStrategy).unwrap();
            game.apply_action(action).unwrap();
            steps += 1;
        }
        interactive_digest.update(serde_json::to_vec(&game.build_history()).unwrap());
        interactive_digest.update(b"\n");
    }
    let hash: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        hash,
        "829a6aab980d099962edef6a9bc499146931be015888dccc9c41f60c633d5ecf"
    );
    let hash: String = interactive_digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        hash,
        "3d428ac6165a5c9b090a9738b381136a4bbf76b3b4d57e1497e9ce119367f9d4"
    );
}

#[test]
fn same_seed_produces_identical_history() {
    let seed = 42u64;

    let make_game = || {
        let rules: Box<dyn Rules> = Box::new(StandardRules);
        let strategies: Vec<Box<dyn Strategy>> = vec![
            Box::new(RandomStrategy),
            Box::new(RandomStrategy),
            Box::new(RandomStrategy),
            Box::new(RandomStrategy),
        ];
        Game::new(rules, strategies, seed).unwrap()
    };

    let history1 = make_game().play().unwrap();
    let history2 = make_game().play().unwrap();

    // Verify identical results
    assert_eq!(history1.rounds.len(), history2.rounds.len());
    assert_eq!(history1.final_scores, history2.final_scores);
    assert_eq!(history1.winners, history2.winners);

    for (r1, r2) in history1.rounds.iter().zip(history2.rounds.iter()) {
        assert_eq!(r1.initial_deck_order, r2.initial_deck_order);
        assert_eq!(r1.dealt_hands, r2.dealt_hands);
        assert_eq!(r1.setup_flips, r2.setup_flips);
        assert_eq!(r1.starting_player, r2.starting_player);
        assert_eq!(r1.turns.len(), r2.turns.len());
        assert_eq!(r1.going_out_player, r2.going_out_player);
        assert_eq!(r1.round_scores, r2.round_scores);
        assert_eq!(r1.cumulative_scores, r2.cumulative_scores);
    }
}

#[test]
fn different_seeds_produce_different_histories() {
    let history1 = {
        let rules: Box<dyn Rules> = Box::new(StandardRules);
        let strategies: Vec<Box<dyn Strategy>> =
            vec![Box::new(RandomStrategy), Box::new(RandomStrategy)];
        Game::new(rules, strategies, 1).unwrap().play().unwrap()
    };
    let history2 = {
        let rules: Box<dyn Rules> = Box::new(StandardRules);
        let strategies: Vec<Box<dyn Strategy>> =
            vec![Box::new(RandomStrategy), Box::new(RandomStrategy)];
        Game::new(rules, strategies, 2).unwrap().play().unwrap()
    };

    // Very unlikely to be identical with different seeds
    assert_ne!(history1.final_scores, history2.final_scores);
}
