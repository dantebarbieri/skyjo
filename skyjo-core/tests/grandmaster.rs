use skyjo_core::{InteractiveGame, PlayerAction, StandardRules, strategies::Grandmaster};

// Same ordered action checksum as the native and WASM qualification games.
#[test]
fn frozen_policy_reproduces_qualification_games() {
    let mut digest = 2166136261u32;
    let mut decisions = 0;
    for seed in 0..512 {
        let mut game = InteractiveGame::new(
            Box::new(StandardRules),
            2,
            vec!["A".into(), "B".into()],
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
    assert_eq!((digest, decisions), (947949047, 183344));
}
