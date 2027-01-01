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
