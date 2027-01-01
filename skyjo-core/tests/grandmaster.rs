use skyjo_core::{InteractiveGame, PlayerAction, StandardRules, strategies::Grandmaster};

// Same ordered action checksum as the native and WASM qualification games.
#[test]
fn frozen_policy_reproduces_qualification_games() {
    for (n, seeds, expected) in [
        (2, 512, (947949047, 183344)),
        (3, 128, (90255781, 64498)),
        (8, 128, (3304575442, 69802)),
    ] {
        let mut digest = 2166136261u32;
        let mut decisions = 0;
        for seed in 0..seeds {
            let mut game = InteractiveGame::new(
                Box::new(StandardRules),
                n,
                (0..n).map(|i| format!("Seat {i}")).collect(),
                seed,
            )
            .unwrap();
            while !game.is_game_over() {
                assert!(game.action_count() < 10000);
                let action = if game.current_player_index().is_some() {
                    let choice = game.get_bot_move(&Grandmaster).unwrap();
                    assert!(choice.replaced.is_none());
                    decisions += 1;
                    choice.action
                } else {
                    PlayerAction::ContinueToNextRound
                };
                for byte in serde_json::to_vec(&action).unwrap() {
                    digest = (digest ^ u32::from(byte)).wrapping_mul(16777619);
                }
                game.apply_action(action).unwrap();
            }
        }
        assert_eq!((digest, decisions), expected);
    }
}

#[test]
fn unsupported_tables_never_substitute_a_move() {
    for n in 4..=7 {
        let mut g =
            InteractiveGame::new(Box::new(StandardRules), n, vec!["Seat".to_owned(); n], 33)
                .unwrap();
        assert!(g.get_bot_move(&Grandmaster).is_err());
        assert!(g.get_bot_action(&Grandmaster).is_err());
        assert_eq!(g.action_count(), 0);
        let bots = (0..n)
            .map(|_| Box::new(Grandmaster) as Box<dyn skyjo_core::Strategy>)
            .collect();
        assert!(skyjo_core::Game::new(Box::new(StandardRules), bots, 33).is_err());
    }
}
