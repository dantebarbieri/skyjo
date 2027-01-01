//! Every bot always makes a legal move, and a bot that would not still cannot stop a game.

use rand::{Rng, RngExt};
use skyjo_core::{
    CardValue, ClearerStrategy, DeckDrawAction, DefensiveStrategy, DrawChoice, GamblerStrategy,
    Game, GeneticStrategy, GreedyStrategy, InteractiveGame, MimicStrategy, PlayerAction,
    RandomStrategy, RusherStrategy, SaboteurStrategy, StandardRules, StatisticianStrategy,
    Strategy, StrategyDescription, StrategyView, SurvivorStrategy, VisibleSlot,
};

fn bots() -> Vec<Box<dyn Strategy>> {
    vec![
        Box::new(RandomStrategy),
        Box::new(GreedyStrategy),
        Box::new(GamblerStrategy),
        Box::new(RusherStrategy),
        Box::new(DefensiveStrategy),
        Box::new(ClearerStrategy),
        Box::new(MimicStrategy),
        Box::new(SaboteurStrategy),
        Box::new(SurvivorStrategy),
        Box::new(StatisticianStrategy),
        Box::new(GeneticStrategy::fixed()),
    ]
}

fn new_game(seed: u64, players: usize) -> InteractiveGame {
    let names = (0..players).map(|i| format!("P{i}")).collect();
    InteractiveGame::new(Box::new(StandardRules), players, names, seed).unwrap()
}

/// Play a game to its end. Returns the moves, and how many of them replaced an illegal one.
fn play(game: &mut InteractiveGame, seats: &[&dyn Strategy]) -> (Vec<PlayerAction>, usize) {
    let (mut moves, mut replaced) = (Vec::new(), 0);
    while !game.is_game_over() {
        let seat = game.current_player_index().unwrap_or(0);
        let chosen = game.get_bot_move(seats[seat]).unwrap();
        replaced += usize::from(chosen.replaced.is_some());
        game.apply_action(chosen.action.clone()).unwrap();
        moves.push(chosen.action);
        assert!(moves.len() < 50_000, "the game does not end");
    }
    (moves, replaced)
}

/// Seat 0 has 70 points or more, its only face-up cards were just cleared, and it draws a -2.
/// Survivor then asked for place 0, which is cleared.
#[test]
fn survivor_keeps_a_low_card_when_all_its_face_up_cards_are_cleared() {
    let mut game = new_game(10893, 3);
    for _ in 0..325 {
        let action = game.get_bot_action(&SurvivorStrategy).unwrap();
        game.apply_action(action).unwrap();
    }
    let board = &game.get_full_state().boards[0];
    assert!(board[..3].iter().all(|s| matches!(s, VisibleSlot::Cleared)));
    assert!(board[3..].iter().all(|s| matches!(s, VisibleSlot::Hidden)));

    let action = game.get_bot_action(&SurvivorStrategy).unwrap();
    assert_eq!(action, PlayerAction::KeepDeckDraw { position: 3 });
    let seats: [&dyn Strategy; 3] = [&SurvivorStrategy; 3];
    assert_eq!(play(&mut game, &seats).1, 0);
}

/// The same in the simulator, which has no replacement for an illegal move.
#[test]
fn a_simulated_game_with_survivor_ends() {
    let bots: Vec<Box<dyn Strategy>> = vec![Box::new(SurvivorStrategy), Box::new(SurvivorStrategy)];
    let game = Game::new(Box::new(StandardRules), bots, 11368).unwrap();
    assert!(game.play().is_ok());
}

#[test]
fn no_bot_makes_an_illegal_move() {
    let bots = bots();
    for players in 2..=8 {
        for first in 0..bots.len() {
            for stride in 1..=3 {
                let seats: Vec<&dyn Strategy> = (0..players)
                    .map(|seat| bots[(first + seat * stride) % bots.len()].as_ref())
                    .collect();
                let seed = (players * 1000 + first * 10 + stride) as u64;
                let (_, replaced) = play(&mut new_game(seed, players), &seats);
                assert_eq!(replaced, 0, "{players} players, seed {seed}");
            }
        }
    }
}

/// Asks for anything at all, or always for the same impossible places.
struct Broken {
    wild: bool,
}

impl Broken {
    fn place(&self, rng: &mut dyn Rng) -> usize {
        if self.wild {
            rng.random_range(0..14)
        } else {
            usize::MAX
        }
    }
}

impl Strategy for Broken {
    fn name(&self) -> &str {
        "Broken"
    }

    fn describe(&self) -> StrategyDescription {
        RandomStrategy.describe()
    }

    fn choose_initial_flips(
        &self,
        _view: &StrategyView,
        _count: usize,
        rng: &mut dyn Rng,
    ) -> Vec<usize> {
        if self.wild {
            vec![self.place(rng)]
        } else {
            Vec::new()
        }
    }

    fn choose_draw(&self, _view: &StrategyView, rng: &mut dyn Rng) -> DrawChoice {
        if self.wild && rng.random_range(0..2) == 0 {
            DrawChoice::DrawFromDeck
        } else {
            DrawChoice::DrawFromDiscard(self.place(rng) % 3 + usize::from(!self.wild))
        }
    }

    fn choose_deck_draw_action(
        &self,
        _view: &StrategyView,
        _drawn_card: CardValue,
        rng: &mut dyn Rng,
    ) -> DeckDrawAction {
        if rng.random_range(0..2) == 0 {
            DeckDrawAction::Keep(self.place(rng))
        } else {
            DeckDrawAction::DiscardAndFlip(self.place(rng))
        }
    }

    fn choose_discard_draw_placement(
        &self,
        _view: &StrategyView,
        _drawn_card: CardValue,
        rng: &mut dyn Rng,
    ) -> usize {
        self.place(rng)
    }
}

#[test]
fn a_broken_bot_gets_legal_moves_and_the_game_ends() {
    for players in 2..=8 {
        for wild in [false, true] {
            let broken = Broken { wild };
            let mut seats: Vec<&dyn Strategy> = vec![&broken; players];
            seats[0] = &GreedyStrategy;
            let mut game = new_game(players as u64, players);
            let (moves, replaced) = play(&mut game, &seats);
            assert!(replaced > 0);

            // The same again, and the same from the record of its moves.
            let (again, _) = play(&mut new_game(players as u64, players), &seats);
            assert_eq!(moves, again);
            let names = (0..players).map(|i| format!("P{i}")).collect();
            let replay = InteractiveGame::replay(
                Box::new(StandardRules),
                players,
                names,
                players as u64,
                moves,
            )
            .unwrap();
            assert_eq!(replay.snapshot(), game.snapshot());
        }
    }
}

#[test]
fn a_finished_game_has_no_move() {
    let mut game = new_game(1, 2);
    play(&mut game, &[&GreedyStrategy, &GreedyStrategy]);
    assert!(game.get_bot_move(&GreedyStrategy).is_err());
}
