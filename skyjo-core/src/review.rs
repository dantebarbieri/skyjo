//! One-turn comparisons. The evaluator receives a public strategy view. The
//! actual deck card is used only after valuing the draw decision.
use crate::history::TurnAction;
use crate::strategies::Grandmaster;
use crate::{
    DeckDrawAction, DrawChoice, InteractiveGame, PlayerAction, Rules, StandardRules,
    StatisticianStrategy, Strategy, StrategyView, VisibleSlot, standard_deck,
};
use chacha20::ChaCha12Rng;
use rand::SeedableRng;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Review {
    pub choices: Vec<Choice>,
    pub draws: usize,
    pub luck: f64,
    pub estimate: Option<[i32; 3]>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choice {
    pub round: usize,
    pub turn: usize,
    pub played: String,
    pub alternative: String,
    pub advantage: f64,
    pub agrees: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grandmaster: Option<Comparison>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub play: String,
    pub matched: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Move {
    Deck,
    Pile(i8),
    Keep(usize),
    Flip(usize),
}

impl Move {
    fn draw(strategy: &dyn Strategy, view: &StrategyView, rng: &mut ChaCha12Rng) -> Option<Self> {
        match strategy.choose_draw(view, rng) {
            DrawChoice::DrawFromDeck => Some(Self::Deck),
            DrawChoice::DrawFromDiscard(p) => view.discard_top(p).map(Self::Pile),
        }
    }

    fn place(
        strategy: &dyn Strategy,
        after: &StrategyView,
        card: i8,
        deck: bool,
        rng: &mut ChaCha12Rng,
    ) -> Self {
        if !deck {
            return Self::Keep(strategy.choose_discard_draw_placement(after, card, rng));
        }
        match strategy.choose_deck_draw_action(after, card, rng) {
            DeckDrawAction::Keep(p) => Self::Keep(p),
            DeckDrawAction::DiscardAndFlip(p) => Self::Flip(p),
        }
    }

    fn label(self, view: &StrategyView, card: i8) -> String {
        let pos = match self {
            Self::Deck => return "Draw blind".into(),
            Self::Pile(v) => return format!("Take the {v}"),
            Self::Keep(p) | Self::Flip(p) => p,
        };
        let where_at = format!(
            "column {}, row {}",
            pos / view.num_rows + 1,
            pos % view.num_rows + 1
        );
        if self == Self::Flip(pos) {
            return format!("Discard {card} and flip {where_at}");
        }
        let old = match view.my_board[pos] {
            VisibleSlot::Revealed(v) => v.to_string(),
            _ => "hidden card".into(),
        };
        let clear = if clears(view, pos, card) {
            " (clear column)"
        } else {
            ""
        };
        format!("Replace {old} with {card} in {where_at}{clear}")
    }
}

fn clears(view: &StrategyView, pos: usize, card: i8) -> bool {
    let start = pos / view.num_rows * view.num_rows;
    (start..start + view.num_rows)
        .all(|i| i == pos || view.my_board[i] == VisibleSlot::Revealed(card))
}

// Frequencies of unseen cards, including opponents' hidden cards. Never
// sample the real deck or use its order to price a blind draw.
fn unseen(view: &StrategyView) -> [usize; 15] {
    let mut counts = [0usize; 15];
    for v in standard_deck() {
        counts[(v + 2) as usize] += 1;
    }
    for v in view
        .my_board
        .iter()
        .chain(view.opponent_boards.iter().flatten())
        .filter_map(|s| match s {
            VisibleSlot::Revealed(v) => Some(v),
            _ => None,
        })
        .chain(view.discard_piles.iter().flatten())
    {
        counts[(*v + 2) as usize] -= 1;
    }
    counts
}

fn weighted(counts: &[usize; 15], f: impl Fn(i8) -> f64) -> f64 {
    let n = counts.iter().sum::<usize>().max(1) as f64;
    counts
        .iter()
        .enumerate()
        .filter(|(_, c)| **c > 0)
        .map(|(i, c)| *c as f64 * f(i as i8 - 2))
        .sum::<f64>()
        / n
}

// Expected immediate reduction in board points. A blind flip's face value
// cancels its prior expectation, except when it completes a column.
fn placements(view: &StrategyView, card: i8, deck: bool, counts: &[usize; 15]) -> Vec<(Move, f64)> {
    let mut remaining = *counts;
    if deck {
        remaining[(card + 2) as usize] -= 1;
    }
    let avg = weighted(&remaining, f64::from);
    let mut options = Vec::new();
    for (p, slot) in view.my_board.iter().enumerate() {
        let old = match slot {
            VisibleSlot::Cleared => continue,
            VisibleSlot::Revealed(v) => f64::from(*v),
            VisibleSlot::Hidden => {
                if deck {
                    let bonus = weighted(&remaining, |v| {
                        if clears(view, p, v) {
                            f64::from(v) * view.num_rows as f64
                        } else {
                            0.0
                        }
                    });
                    options.push((Move::Flip(p), bonus));
                }
                avg
            }
        };
        let bonus = if clears(view, p, card) {
            f64::from(card) * view.num_rows as f64
        } else {
            0.0
        };
        options.push((Move::Keep(p), old - f64::from(card) + bonus));
    }
    options
}

fn best(options: &[(Move, f64)]) -> f64 {
    options
        .iter()
        .map(|(_, s)| *s)
        .fold(f64::NEG_INFINITY, f64::max)
}

impl Review {
    /// One committed turn, starting just before the draw. An undo never
    /// reaches this function. Ignore interchangeable choices and forced moves.
    pub fn record(
        &mut self,
        view: &StrategyView,
        round: usize,
        turn: usize,
        card: i8,
        placement: &PlayerAction,
    ) {
        let counts = unseen(view);
        let mut rng = ChaCha12Rng::seed_from_u64(0);
        let mut draw_options = Vec::new();
        if view.deck_remaining > 0 {
            draw_options.push((
                Move::Deck,
                weighted(&counts, |v| best(&placements(view, v, true, &counts))),
            ));
        }
        if let Some(v) = view.discard_top(0) {
            draw_options.push((Move::Pile(v), best(&placements(view, v, false, &counts))));
        }
        let bot_draw = Move::draw(&StatisticianStrategy, view, &mut rng);
        // Standard only (checked by both review entry points). The frozen policy
        // ignores RNG; never thread the actual game's seed into either decision.
        let qualified = Grandmaster
            .validate_players(view.opponent_boards.len() + 1)
            .is_ok();
        let mut policy_rng = ChaCha12Rng::seed_from_u64(0);
        let gm_draw = qualified
            .then(|| Move::draw(&Grandmaster, view, &mut policy_rng))
            .flatten();
        let (source, played) = match *placement {
            PlayerAction::KeepDeckDraw { position } => (Move::Deck, Move::Keep(position)),
            PlayerAction::DiscardAndFlip { position } => (Move::Deck, Move::Flip(position)),
            PlayerAction::PlaceDiscardDraw { position } => (Move::Pile(card), Move::Keep(position)),
            _ => return,
        };
        let deck = source == Move::Deck;
        if deck && view.deck_remaining == 0 {
            return;
        } // reshuffle changes the pool
        let options = placements(view, card, deck, &counts);
        if deck {
            self.draws += 1;
            self.luck += best(&options) - draw_options[0].1;
        }
        let mut after = view.clone();
        if deck {
            after.deck_remaining -= 1;
        } else {
            after.discard_piles[0].pop();
        }
        // Condition on the player's draw even if Grandmaster would draw elsewhere.
        let bot_place = Move::place(&StatisticianStrategy, &after, card, deck, &mut rng);
        let gm_place =
            qualified.then(|| Move::place(&Grandmaster, &after, card, deck, &mut policy_rng));
        for (moves, actual, bot, recommendation) in [
            (draw_options, source, bot_draw, gm_draw),
            (options, played, Some(bot_place), gm_place),
        ] {
            let Some((_, value)) = moves.iter().find(|(m, _)| *m == actual) else {
                continue;
            };
            let Some((other, score)) = moves
                .iter()
                .filter(|(m, _)| *m != actual)
                .max_by(|a, b| a.1.total_cmp(&b.1))
            else {
                continue;
            };
            if moves.iter().all(|(_, s)| (s - value).abs() < 0.01) {
                continue;
            }
            self.choices.push(Choice {
                round,
                turn,
                played: actual.label(view, card),
                alternative: other.label(view, card),
                advantage: value - score,
                agrees: moves
                    .iter()
                    .any(|(m, s)| Some(*m) == bot && (s - value).abs() < 0.01),
                grandmaster: recommendation
                    .filter(|play| moves.iter().any(|(m, _)| m == play))
                    .map(|play| Comparison {
                        play: play.label(view, card),
                        matched: play == actual,
                    }),
            });
        }
    }

    pub fn features(&self) -> (f64, f64) {
        let n = self.choices.len().max(1) as f64;
        (
            self.choices
                .iter()
                .map(|c| (-c.advantage).clamp(0., 10.))
                .sum::<f64>()
                / n,
            self.choices.iter().filter(|c| c.agrees).count() as f64 / n,
        )
    }

    /// Means and uncertainty bands measured in calibration/review.md.
    pub fn calibrate(&mut self) {
        const BINS: [(i32, i32); 10] = [
            (1626, 100),
            (1506, 100),
            (1500, 100),
            (1479, 127),
            (1397, 261),
            (1252, 281),
            (1155, 166),
            (1137, 112),
            (1118, 100),
            (1106, 100),
        ];
        let (loss, agreement) = self.features();
        let bin = ((1. - agreement + 0.15 * loss) * 10.) as usize;
        self.estimate = BINS
            .get(bin)
            .filter(|_| self.choices.len() >= 24)
            .map(|&(rating, width)| [rating, rating - width, rating + width]);
    }
}

impl InteractiveGame {
    pub fn review(&self) -> Option<Vec<Review>> {
        if !self.is_game_over() || self.rng_mode().is_legacy() {
            return None;
        }
        let h = self.build_history();
        if h.rules_name != StandardRules.name() {
            return None;
        }
        let mut game = Self::new(
            Box::new(StandardRules),
            h.num_players,
            h.strategy_names,
            h.seed,
        )
        .ok()?;
        let mut reports = vec![Review::default(); h.num_players];
        for (i, round) in h.rounds.iter().enumerate() {
            if i > 0 {
                game.apply_action(PlayerAction::ContinueToNextRound).ok()?;
            }
            for &position in round.setup_flips.iter().flatten() {
                game.apply_action(PlayerAction::InitialFlip { position })
                    .ok()?;
            }
            for (j, t) in round.turns.iter().enumerate() {
                let view = game.build_strategy_view(t.player_index);
                let (card, draw, place) = match t.action {
                    TurnAction::DrewFromDeck {
                        drawn_card, action, ..
                    } => (
                        drawn_card,
                        PlayerAction::DrawFromDeck,
                        match action {
                            DeckDrawAction::Keep(position) => {
                                PlayerAction::KeepDeckDraw { position }
                            }
                            DeckDrawAction::DiscardAndFlip(position) => {
                                PlayerAction::DiscardAndFlip { position }
                            }
                        },
                    ),
                    TurnAction::DrewFromDiscard {
                        pile_index,
                        placement,
                        drawn_card,
                        ..
                    } => (
                        drawn_card,
                        PlayerAction::DrawFromDiscard { pile_index },
                        PlayerAction::PlaceDiscardDraw {
                            position: placement,
                        },
                    ),
                };
                reports[t.player_index].record(&view, i + 1, j + 1, card, &place);
                game.apply_action(draw).ok()?;
                game.apply_action(place).ok()?;
            }
        }
        for report in &mut reports {
            report.calibrate();
        }
        Some(reports)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VisibleSlot::{Cleared, Hidden, Revealed};

    fn position() -> StrategyView {
        let mut view = InteractiveGame::new(Box::new(StandardRules), 2, vec![String::new(); 2], 10)
            .unwrap()
            .build_strategy_view(0);
        view.my_board = vec![
            Revealed(9),
            Revealed(9),
            Hidden,
            Revealed(12),
            Hidden,
            Hidden,
            Cleared,
            Cleared,
            Cleared,
            Hidden,
            Hidden,
            Hidden,
        ];
        view.discard_piles = vec![vec![9]];
        view
    }

    #[test]
    fn placement_options_respect_source_and_clears() {
        let view = position();
        let options = placements(&view, 9, false, &unseen(&view));
        assert_eq!(options.len(), 9);
        assert!(
            options
                .iter()
                .all(|(m, _)| matches!(m, Move::Keep(0..=5 | 9..=11)))
        );
        let mut r = Review::default();
        r.record(
            &view,
            1,
            1,
            9,
            &PlayerAction::PlaceDiscardDraw { position: 3 },
        );
        assert_eq!(r.draws, 0);
        assert!(r.choices[0].advantage > 0.);
        assert!(r.choices[1].alternative.contains("clear column"));
        assert!(r.choices[1].advantage < -15.);
        let gm = r.choices[1].grandmaster.as_ref().unwrap();
        assert!(!gm.matched);
        assert!(gm.play.contains("column 1, row 3 (clear column)"));
        r.calibrate();
        assert_eq!(r.estimate, None);
    }

    #[test]
    fn draw_grade_cannot_see_drawn_card_and_luck_ignores_placement() {
        let view = position();
        let review = |card, position| {
            let mut r = Review::default();
            r.record(&view, 1, 1, card, &PlayerAction::KeepDeckDraw { position });
            r
        };
        let good = review(-2, 3);
        let bad = review(12, 3);
        assert_eq!(good.choices[0].advantage, bad.choices[0].advantage);
        assert_eq!(good.choices[0].grandmaster, bad.choices[0].grandmaster);
        assert_eq!(
            good.choices[1].grandmaster.as_ref().unwrap().play,
            review(-2, 0).choices[1].grandmaster.as_ref().unwrap().play
        );
        assert!(good.luck > 0. && bad.luck < 0.);
        assert_eq!(good.luck, review(-2, 0).luck);
        assert!(good.choices[1].advantage > 0.);
    }

    #[test]
    fn unqualified_tables_keep_grades_without_comparisons() {
        let view = InteractiveGame::new(Box::new(StandardRules), 4, vec![String::new(); 4], 27)
            .unwrap()
            .build_strategy_view(0);
        let mut report = Review::default();
        report.record(&view, 1, 1, -2, &PlayerAction::KeepDeckDraw { position: 3 });
        assert!(!report.choices.is_empty());
        assert!(report.choices.iter().all(|c| c.grandmaster.is_none()));
    }

    #[test]
    fn game_over_only_and_identical_for_local_and_online() {
        let mut game =
            InteractiveGame::new(Box::new(StandardRules), 2, vec![String::new(); 2], 95000)
                .unwrap();
        while !game.is_game_over() {
            assert!(game.get_player_state(0).review.is_none());
            let action = if game.current_player_index().is_some() {
                game.get_bot_move(&StatisticianStrategy).unwrap().action
            } else {
                PlayerAction::ContinueToNextRound
            };
            game.apply_action(action).unwrap();
        }
        let local = game.get_full_state().review.unwrap();
        assert_eq!(local.len(), 2);
        assert!(local.iter().all(|r| r.estimate.is_some()));
        assert_eq!(
            serde_json::to_string(&local).unwrap(),
            serde_json::to_string(&game.get_player_state(1).review).unwrap()
        );
    }
}
