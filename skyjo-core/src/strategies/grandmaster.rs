//! Frozen Standard policies. Base SHA-256: 327d38acf665bb808f5a66049edc3008d30d19e6b7c56a162b08695d2a41ac95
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

// Fold each trained offset into the base weights once for fast inference.
// 3 players, offset checkpoint SHA-256: c0d1789a7c0c8fb8f515a8fd8415bf77779732b513f8b1533b26da2e7ff6edf1
const WEIGHTS_3: [f64; 12] = [
    2.010524949988084,
    0.24199294015527964,
    -1.619787127620816,
    -1.4280413627838533,
    -6.857813721651922,
    2.3317560017843277,
    -0.4009459168647208,
    -0.6643766015112245,
    1.1859964964198895,
    0.5505815294604064,
    -0.16415960646171934,
    0.05394851647907639,
];
// 8 players, offset checkpoint SHA-256: 75ac7153c30c187ea79dbfb16ca2f7ab02197219ee8d59ed175e68a7f63b35b4
const WEIGHTS_8: [f64; 12] = [
    3.589731969476374,
    -0.6451702560109952,
    -3.071362871191649,
    -2.5839505933492135,
    -3.425192348565468,
    3.5471677960439694,
    -0.3719826239594318,
    -1.6248634868394403,
    -0.8781567999420161,
    -0.2879672312540773,
    0.36553541569804515,
    -0.1105005266904418,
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
    pub const TABLES: [usize; 3] = [2, 3, 8];
    pub const REQUIREMENT: &str = "Grandmaster requires 2, 3 or 8 players";

    fn weights(v: &StrategyView) -> &'static [f64; 12] {
        match v.opponent_boards.len() + 1 {
            2 => &WEIGHTS,
            3 => &WEIGHTS_3,
            8 => &WEIGHTS_8,
            _ => unreachable!("table size checked before play"),
        }
    }

    // Rank placements in points saved. A revealed replacement must improve
    // the board or clear a column, so two policies cannot swap forever.
    fn options(
        &self,
        v: &StrategyView,
        card: i8,
        can_flip: bool,
        mut visit: impl FnMut(f64, Move),
    ) {
        let w = Self::weights(v);
        let (sum, h, _) = board(&v.my_board);
        // The lowest estimated opposing board sets the risk of closing.
        let (other, k, _) = v
            .opponent_boards
            .iter()
            .map(|b| board(b))
            .min_by_key(|(sum, hidden, _)| sum + 5 * hidden)
            .unwrap();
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
        let w = Self::weights(v);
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
    fn validate_players(&self, n: usize) -> crate::error::Result<()> {
        if Self::TABLES.contains(&n) {
            Ok(())
        } else {
            Err(crate::error::SkyjoError::InvalidAction(
                Self::REQUIREMENT.into(),
            ))
        }
    }
    fn describe(&self) -> StrategyDescription {
        StrategyDescription {
            name: self.name().into(),
            summary: "Uses a separate strategy for 2, 3 or 8 players to decide when to take a discard and when to go out.".into(),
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
