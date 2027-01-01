use crate::to_json_or_error;
use serde::Deserialize;
use skyjo_core::{PlayerAction, StrategyView, review::Review};
use wasm_bindgen::prelude::*;

#[derive(Deserialize)]
struct Turn {
    view: StrategyView,
    round: usize,
    turn: usize,
    drawn_card: i8,
    action: PlayerAction,
}

/// Public replays omit the seed. Consume only the view before each committed
/// turn, the card learned by drawing, and the player's placement.
#[wasm_bindgen]
pub fn review_turns(players: usize, input: &str) -> String {
    to_json_or_error(|| {
        let turns: Vec<Turn> = serde_json::from_str(input).map_err(|e| e.to_string())?;
        if !(2..=8).contains(&players) || turns.is_empty() {
            return Err("Incomplete game".into());
        }
        let mut reports = vec![Review::default(); players];
        for Turn {
            view,
            round,
            turn,
            drawn_card,
            action,
        } in turns
        {
            let invalid = || "Invalid turn".to_string();
            if view.my_board.len() != 12
                || view.opponent_boards.len() + 1 != players
                || view.opponent_boards.iter().any(|board| board.len() != 12)
                || view.num_rows != 3
                || view.num_cols != 4
                || view.discard_piles.len() != 1
                || !(-2..=12).contains(&drawn_card)
            {
                return Err(invalid());
            }
            reports
                .get_mut(view.my_index)
                .ok_or_else(invalid)?
                .record(&view, round, turn, drawn_card, &action);
        }
        for report in &mut reports {
            report.calibrate();
        }
        Ok(reports)
    })
}

#[test]
fn comparisons_follow_playable_tables_and_match_the_actual_bot() {
    use skyjo_core::{InteractiveGame, StandardRules, StatisticianStrategy, Strategy};

    for players in 2..=8 {
        let names = vec!["Grandmaster".to_string(); players];
        let strategies = crate::make_strategies(&names);
        assert_eq!(strategies.is_ok(), matches!(players, 2 | 3 | 8));
        let policy: &dyn Strategy = match &strategies {
            Ok(bots) => bots[0].as_ref(),
            Err(_) => &StatisticianStrategy,
        };
        let mut game = InteractiveGame::new(Box::new(StandardRules), players, names, 27).unwrap();
        while !game.is_game_over() {
            let action = if game.current_player_index().is_some() {
                game.get_bot_action(policy).unwrap()
            } else {
                PlayerAction::ContinueToNextRound
            };
            game.apply_action(action).unwrap();
        }
        for report in game.review().unwrap() {
            assert!(!report.choices.is_empty());
            for choice in report.choices {
                assert_eq!(
                    choice.grandmaster.is_some(),
                    strategies.is_ok(),
                    "{players} seats"
                );
                if let Some(gm) = choice.grandmaster {
                    assert!(gm.matched);
                    assert_eq!(gm.play, choice.played);
                }
            }
        }
    }
}
