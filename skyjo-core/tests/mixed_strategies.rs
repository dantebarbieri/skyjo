use skyjo_core::*;

#[test]
fn mixed_strategies_game_runs() {
    let rules: Box<dyn Rules> = Box::new(StandardRules);
    let strategies: Vec<Box<dyn Strategy>> = vec![
        Box::new(RandomStrategy),
        Box::new(GreedyStrategy),
        Box::new(RandomStrategy),
        Box::new(GreedyStrategy),
    ];
    let game = Game::new(rules, strategies, 42).unwrap();
    let history = game.play().unwrap();

    assert_eq!(history.num_players, 4);
    assert_eq!(
        history.strategy_names,
        vec!["Random", "Greedy", "Random", "Greedy"]
    );
    assert!(!history.rounds.is_empty());
    assert!(!history.winners.is_empty());
}

#[test]
fn greedy_beats_random_over_many_games() {
    let mut wins = [0; 4];
    for seed in 1000..1100 {
        let strategies: Vec<Box<dyn Strategy>> = vec![
            Box::new(GreedyStrategy),
            Box::new(GreedyStrategy),
            Box::new(RandomStrategy),
            Box::new(RandomStrategy),
        ];
        let game = Game::new(Box::new(StandardRules), strategies, seed).unwrap();
        for winner in game.play().unwrap().winners {
            wins[winner] += 1;
        }
    }
    let greedy_wins = wins[0] + wins[1];
    let random_wins = wins[2] + wins[3];

    // This should be very likely over 100 games — greedy is much better than random
    assert!(
        greedy_wins > random_wins,
        "Expected greedy ({greedy_wins}) to win more than random ({random_wins})"
    );
}
