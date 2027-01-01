//! Frozen two-player policy v1. Model SHA-256: 327d38acf665bb808f5a66049edc3008d30d19e6b7c56a162b08695d2a41ac95
use crate::{
    Complexity, DeckDrawAction as Move, DrawChoice, Strategy, StrategyDescription, StrategyView,
    VisibleSlot::{self, Cleared, Hidden, Revealed},
};
use rand::Rng;

pub struct Grandmaster;
// Hidden card, lead, tempo, opponent near finish, risky finish, draw cutoff,
// high card, phase, last turn, matching pair, discard, exposed column.
const WEIGHTS: [f64; 12] = [
    3.345644423557731,
    0.26256252460504004,
    -1.0713628711916492,
    -2.1322693666926957,
    -4.893464961454992,
    2.232167074186667,
    -0.1956026706141888,
    -0.6248634868394403,
    0.7284675741315252,
    1.203440051261647,
    0.888012017407985,
    0.32548863896631713,
];
fn board(slots: &[VisibleSlot]) -> (i32, i32, i8) {
    let (mut sum, mut hidden, mut highest) = (0, 0, -2);
    for s in slots {
        match *s {
            Hidden => hidden += 1,
            Revealed(c) => {
                sum += i32::from(c);
                highest = highest.max(c);
            }
            Cleared => (),
        }
    }
    (sum, hidden, highest)
}

impl Grandmaster {
    // Rank placements in points saved. A revealed replacement must improve
    // the board or clear a column, so two policies cannot swap forever.
    fn options(
        &self,
        v: &StrategyView,
        card: i8,
        can_flip: bool,
        mut visit: impl FnMut(f64, Move),
    ) {
        let w = &WEIGHTS;
        let (sum, h, _) = board(&v.my_board);
        let (other, k, _) = board(&v.opponent_boards[0]);
        let lead = f64::from(other - sum + 5 * (k - h));
        let pace = if v.is_final_turn {
            0.
        } else {
            w[1] * (lead / 20.).clamp(-1., 1.)
                + w[2] * f64::from(k - h) / 5.
                + w[3] / f64::from(k + 1)
        };
        let close = if h == 1 && !v.is_final_turn && lead < 5. {
            w[4]
        } else {
            0.
        };
        for (i, s) in v.my_board.iter().enumerate() {
            if *s == Cleared {
                continue;
            }
            let col = &v.my_board[i / 3 * 3..i / 3 * 3 + 3];
            let matches = col.iter().filter(|&&x| x == Revealed(card)).count();
            let clear = matches == 2 && *s != Revealed(card);
            let bonus = if clear {
                2. * f64::from(card)
            } else if matches == 1 && *s != Revealed(card) {
                w[9]
            } else {
                0.
            };
            let old = match *s {
                Revealed(old) if old > card || clear => f64::from(old),
                Hidden => {
                    let exposed = col.iter().filter(|&&s| s != Hidden).count() as f64;
                    if can_flip {
                        let flip = pace + close + w[10] + w[11] * exposed;
                        visit(flip, Move::DiscardAndFlip(i));
                    }
                    if v.is_final_turn {
                        5.
                    } else {
                        w[0] + pace + close + w[11] * exposed
                    }
                }
                _ => continue,
            };
            let gain = old - f64::from(card) + bonus;
            visit(gain, Move::Keep(i));
        }
    }

    fn best(&self, v: &StrategyView, card: i8, can_flip: bool) -> (f64, Move) {
        let mut best = (f64::NEG_INFINITY, Move::Keep(0));
        self.options(v, card, can_flip, |gain, m| {
            if gain > best.0 {
                best = (gain, m)
            }
        });
        best
    }

    fn draw_margin(&self, v: &StrategyView, c: i8) -> f64 {
        let (_, h, high) = board(&v.my_board);
        let w = &WEIGHTS;
        let cutoff = w[5]
            + w[6] * f64::from(high - 5) / 5.
            + w[7] * f64::from(h - 5) / 5.
            + if v.is_final_turn { w[8] } else { 0. };
        let (gain, _) = self.best(v, c, false);
        (cutoff - f64::from(c)).max(gain - (f64::from(high.max(5)) - cutoff))
    }
}

impl Strategy for Grandmaster {
    fn name(&self) -> &str {
        "Grandmaster"
    }
    fn describe(&self) -> StrategyDescription {
        StrategyDescription {
            name: self.name().into(),
            summary: "Learned when to take a discard and when to finish a round in two-player games.".into(),
            complexity: Complexity::High,
            strengths: vec!["Balances clearing columns with finishing ahead.".into()],
            weaknesses: vec!["Estimates hidden cards and ignores the cumulative score.".into()],
            phases: [
                (crate::Phase::InitialFlips,"Opening","Turns over the first two cards in a column."),
                (crate::Phase::ChooseDraw,"Draw","Compares the discard with a cutoff that changes as cards are revealed."),
                (crate::Phase::DeckDrawAction,"Deck draw","Scores each improving swap, hidden position and flip, accounting for the risk of going out behind."),
                (crate::Phase::DiscardDrawPlacement,"Discard pile","Takes the best placement, including the value of clearing a column."),
            ].into_iter().map(|(phase,label,text)|crate::PhaseDescription{phase,label:label.into(),logic:crate::DecisionLogic::Simple{text:text.into()}}).collect(),
            concepts: vec![],
        }
    }
    fn choose_initial_flips(&self, v: &StrategyView, count: usize, _: &mut dyn Rng) -> Vec<usize> {
        (0..v.my_board.len())
            .filter(|&i| v.my_board[i] == Hidden)
            .take(count)
            .collect()
    }
    fn choose_draw(&self, v: &StrategyView, _: &mut dyn Rng) -> DrawChoice {
        let Some(c) = v.discard_top(0) else {
            return DrawChoice::DrawFromDeck;
        };
        if self.draw_margin(v, c) > 0. || (v.deck_remaining == 0 && v.discard_piles[0].len() == 1) {
            DrawChoice::DrawFromDiscard(0)
        } else {
            DrawChoice::DrawFromDeck
        }
    }
    fn choose_deck_draw_action(&self, v: &StrategyView, card: i8, _: &mut dyn Rng) -> Move {
        self.best(v, card, true).1
    }
    fn choose_discard_draw_placement(&self, v: &StrategyView, card: i8, _: &mut dyn Rng) -> usize {
        let Move::Keep(i) = self.best(v, card, false).1 else {
            unreachable!()
        };
        i
    }
}
