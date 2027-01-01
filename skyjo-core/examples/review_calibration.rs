use skyjo_core::*;

fn main() {
    let bots: Vec<(Box<dyn Strategy>, i32)> = vec![
        (Box::new(StatisticianStrategy), 1627),
        (Box::new(SaboteurStrategy), 1528),
        (Box::new(MimicStrategy), 1515),
        (Box::new(SurvivorStrategy), 1503),
        (Box::new(DefensiveStrategy), 1502),
        (Box::new(GreedyStrategy), 1500),
        (Box::new(ClearerStrategy), 1402),
        (
            Box::new(GeneticStrategy::new(genetic_nn::network(), 0)),
            1181,
        ),
        (Box::new(RusherStrategy), 1103),
        (Box::new(GamblerStrategy), 1071),
    ];
    for i in 0..1400 {
        let n = 2 + i % 7;
        let mut game = InteractiveGame::new(
            Box::new(StandardRules),
            n,
            vec![String::new(); n],
            95000 + i as u64,
        )
        .unwrap();
        let seat = |p: usize| &bots[(i + 3 * p) % bots.len()];
        while !game.is_game_over() {
            let action = match game.current_player_index() {
                Some(p) => game.get_bot_move(&*seat(p).0).unwrap().action,
                None => PlayerAction::ContinueToNextRound,
            };
            game.apply_action(action).unwrap();
        }
        for (p, r) in game.review().unwrap().iter().enumerate() {
            let (loss, agree) = r.features();
            println!("{i},{n},{},{},{loss},{agree}", seat(p).1, r.choices.len());
        }
    }
}
