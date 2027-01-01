use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use wasm_bindgen::prelude::*;

use skyjo_core::genetic_nn;
mod review;
use skyjo_core::{
    BotMove, ClearerStrategy, DefensiveStrategy, GamblerStrategy, Game, GeneticStrategy,
    GreedyStrategy, InteractiveGame, MimicStrategy, PlayerAction, RandomStrategy, Rules,
    RusherStrategy, SaboteurStrategy, StandardRules, StatisticianStrategy, Strategy,
    SurvivorStrategy, common_concepts,
};

/// A final grid in column order. -3 stands for a column already removed.
#[wasm_bindgen]
pub fn score_grid(cards: &[i8]) -> Option<i32> {
    use skyjo_core::{PlayerBoard, Slot};
    if cards.len() != 12 || cards.iter().any(|v| !(-3..=12).contains(v)) {
        return None;
    }
    let mut board = PlayerBoard::new(cards, 3, 4);
    for (col, column) in cards.as_chunks::<3>().0.iter().enumerate() {
        if column.contains(&-3) && *column != [-3; 3] {
            return None;
        }
        for index in board.column_indices(col) {
            board.slots[index] = Slot::Revealed(cards[index]);
        }
        if board.check_column_match(col).is_some() {
            board.clear_column(col);
        }
    }
    Some(board.score())
}

#[test]
fn manual_columns() {
    assert_eq!(
        score_grid(&[3, 3, 3, -2, 0, 1, -3, -3, -3, 12, 10, 1]),
        Some(22)
    );
    assert_eq!(score_grid(&[3, 3, 3, -2, 0, 1, -3, 0, -3, 12, 10, 1]), None);
}

#[derive(Deserialize)]
struct SingleGameConfig {
    seed: u64,
    strategies: Vec<String>,
    rules: Option<String>,
    max_turns_per_round: Option<usize>,
}

#[derive(Serialize)]
struct GameStats {
    winners: Vec<usize>,
    final_scores: Vec<i32>,
    num_rounds: usize,
    total_turns: usize,
}

fn make_strategies(names: &[String]) -> Result<Vec<Box<dyn Strategy>>, String> {
    if names.len() != 2 && names.iter().any(|n| n == "Grandmaster") {
        return Err("Grandmaster requires two players".into());
    }
    names.iter().map(|name| make_strategy(name)).collect()
}

fn make_strategy(name: &str) -> Result<Box<dyn Strategy>, String> {
    match name {
        "Random" => Ok(Box::new(RandomStrategy)),
        "Greedy" => Ok(Box::new(GreedyStrategy)),
        "Defensive" => Ok(Box::new(DefensiveStrategy)),
        "Clearer" => Ok(Box::new(ClearerStrategy)),
        "Statistician" => Ok(Box::new(StatisticianStrategy)),
        "Grandmaster" => Ok(Box::new(skyjo_core::strategies::Grandmaster)),
        "Rusher" => Ok(Box::new(RusherStrategy)),
        "Gambler" => Ok(Box::new(GamblerStrategy)),
        "Survivor" => Ok(Box::new(SurvivorStrategy)),
        "Mimic" => Ok(Box::new(MimicStrategy)),
        "Saboteur" => Ok(Box::new(SaboteurStrategy)),
        s if s == "Genetic" || s.starts_with("Genetic:") => Ok(Box::new(GeneticStrategy::new(
            GENETIC_NETWORK.with(Clone::clone),
            genetic_nn::NETWORK_GAMES_TRAINED,
        ))),
        _ => Err(format!("Unknown strategy: {name}")),
    }
}

fn make_rules(name: &str) -> Result<Box<dyn Rules>, String> {
    match name {
        "Standard" | "" => Ok(Box::new(StandardRules)),
        _ => Err(format!("Unknown rules: {name}")),
    }
}

fn create_game(config: &SingleGameConfig) -> Result<Game, String> {
    let rules_name = config.rules.as_deref().unwrap_or("Standard");
    let rules = make_rules(rules_name)?;
    let strategies = make_strategies(&config.strategies)?;

    let mut game = Game::new(rules, strategies, config.seed)
        .map_err(|e| format!("Game creation failed: {e:?}"))?;
    if let Some(limit) = config.max_turns_per_round {
        game.set_max_turns_per_round(limit);
    }
    Ok(game)
}

fn run_single_game(config_json: &str) -> Result<GameStats, String> {
    let config: SingleGameConfig =
        serde_json::from_str(config_json).map_err(|e| format!("Invalid config JSON: {e}"))?;

    let game = create_game(&config)?;
    let history = game
        .play()
        .map_err(|e| format!("Game play failed: {e:?}"))?;

    Ok(GameStats {
        winners: history.winners,
        final_scores: history.final_scores,
        num_rounds: history.rounds.len(),
        total_turns: history.rounds.iter().map(|r| r.turns.len()).sum(),
    })
}

fn to_json_or_error<F: FnOnce() -> Result<T, String>, T: serde::Serialize>(f: F) -> String {
    match f() {
        Ok(val) => serde_json::to_string(&val).unwrap(),
        Err(e) => serde_json::json!({ "error": e }).to_string(),
    }
}

/// Run a single game, returning how it ended.
/// Config: { seed, strategies: string[], rules?: string, max_turns_per_round?: number }
#[wasm_bindgen]
pub fn simulate_one(config_json: &str) -> String {
    to_json_or_error(|| run_single_game(config_json))
}

#[wasm_bindgen]
pub fn get_available_strategies() -> String {
    // Ordered by complexity: Trivial → Low → Medium → High
    serde_json::to_string(&[
        "Random",
        "Greedy",
        "Gambler",
        "Rusher",
        "Defensive",
        "Clearer",
        "Mimic",
        "Saboteur",
        "Survivor",
        "Statistician",
        "Genetic",
        "Grandmaster",
    ])
    .unwrap()
}

#[wasm_bindgen]
pub fn get_available_rules() -> String {
    serde_json::to_string(&["Standard"]).unwrap()
}

/// Returns all strategy descriptions and common concepts as JSON.
/// Shape: { strategies: StrategyDescription[], common_concepts: CommonConcept[] }
#[wasm_bindgen]
pub fn get_strategy_descriptions() -> String {
    to_json_or_error(|| {
        // Ordered by complexity: Trivial → Low → Medium → High
        let names = [
            "Random",
            "Greedy",
            "Gambler",
            "Rusher",
            "Defensive",
            "Clearer",
            "Mimic",
            "Saboteur",
            "Survivor",
            "Statistician",
            "Genetic",
            "Grandmaster",
        ];
        let descriptions: Vec<_> = names
            .iter()
            .map(|n| make_strategy(n).map(|s| s.describe()))
            .collect::<Result<_, _>>()?;
        let concepts = common_concepts();
        Ok(serde_json::json!({
            "strategies": descriptions,
            "common_concepts": concepts,
        }))
    })
}

// --- Interactive Game API ---

thread_local! {
    static INTERACTIVE_GAMES: RefCell<HashMap<u32, InteractiveGame>> = RefCell::new(HashMap::new());
    static NEXT_GAME_ID: RefCell<u32> = const { RefCell::new(1) };
    static GENETIC_NETWORK: Vec<f32> = genetic_nn::network();
}

#[derive(Deserialize)]
struct InteractiveGameConfig {
    num_players: usize,
    player_names: Vec<String>,
    rules: Option<String>,
    seed: u64,
}

#[derive(Serialize)]
struct InteractiveGameCreated {
    game_id: u32,
    state: skyjo_core::InteractiveGameState,
}

fn create_interactive_game_inner(config_json: &str) -> Result<InteractiveGameCreated, String> {
    let config: InteractiveGameConfig =
        serde_json::from_str(config_json).map_err(|e| format!("Invalid config JSON: {e}"))?;

    let rules_name = config.rules.as_deref().unwrap_or("Standard");
    let rules = make_rules(rules_name)?;

    let game = InteractiveGame::new(rules, config.num_players, config.player_names, config.seed)
        .map_err(|e| format!("Game creation failed: {e}"))?;

    let state = game.get_full_state();

    let game_id = NEXT_GAME_ID.with(|id| {
        let current = *id.borrow();
        *id.borrow_mut() = current + 1;
        current
    });

    INTERACTIVE_GAMES.with(|games| {
        games.borrow_mut().insert(game_id, game);
    });

    Ok(InteractiveGameCreated { game_id, state })
}

#[wasm_bindgen]
pub fn create_interactive_game(config_json: &str) -> String {
    to_json_or_error(|| create_interactive_game_inner(config_json))
}

#[derive(Serialize)]
struct GameStateResponse {
    state: skyjo_core::InteractiveGameState,
}

#[wasm_bindgen]
pub fn get_game_state(game_id: u32, player_index: usize) -> String {
    to_json_or_error(|| {
        INTERACTIVE_GAMES.with(|games| {
            let games = games.borrow();
            let game = games.get(&game_id).ok_or("Game not found")?;
            let state = if player_index == usize::MAX {
                game.get_full_state()
            } else {
                game.get_player_state(player_index)
            };
            Ok(GameStateResponse { state })
        })
    })
}

#[derive(Serialize)]
struct ActionResponse {
    state: skyjo_core::InteractiveGameState,
}

#[wasm_bindgen]
pub fn apply_action(game_id: u32, action_json: &str) -> String {
    to_json_or_error(|| {
        let action: PlayerAction =
            serde_json::from_str(action_json).map_err(|e| format!("Invalid action JSON: {e}"))?;

        INTERACTIVE_GAMES.with(|games| {
            let mut games = games.borrow_mut();
            let game = games.get_mut(&game_id).ok_or("Game not found")?;
            game.apply_action(action)
                .map_err(|e| format!("Action failed: {e}"))?;
            let state = game.get_full_state();
            Ok(ActionResponse { state })
        })
    })
}

#[derive(Serialize)]
struct BotActionResponse {
    action: PlayerAction,
    state: skyjo_core::InteractiveGameState,
    /// What was wrong with the bot's own choice, when a legal move replaces it.
    #[serde(skip_serializing_if = "Option::is_none")]
    replaced: Option<String>,
}

/// Compute and apply the action a bot strategy would take, returning both the action and new state.
/// If the bot chooses an impossible move, a legal one is played instead.
#[wasm_bindgen]
pub fn apply_bot_action(game_id: u32, strategy_name: &str) -> String {
    to_json_or_error(|| {
        let strategy = make_strategy(strategy_name)?;

        INTERACTIVE_GAMES.with(|games| {
            let mut games = games.borrow_mut();
            let game = games.get_mut(&game_id).ok_or("Game not found")?;
            if strategy_name == "Grandmaster" && game.snapshot().num_players != 2 {
                return Err("Grandmaster requires two players".into());
            }
            let BotMove { action, replaced } = game
                .get_bot_move(&*strategy)
                .map_err(|e| format!("Bot action failed: {e}"))?;
            game.apply_action(action.clone())
                .map_err(|e| format!("Applying bot action failed: {e}"))?;
            let state = game.get_full_state();
            Ok(BotActionResponse {
                action,
                state,
                replaced,
            })
        })
    })
}

#[wasm_bindgen]
pub fn destroy_interactive_game(game_id: u32) -> String {
    INTERACTIVE_GAMES.with(|games| {
        let removed = games.borrow_mut().remove(&game_id).is_some();
        serde_json::json!({ "removed": removed }).to_string()
    })
}

/// Build string of this engine, sent with local game history submissions.
#[wasm_bindgen]
pub fn engine_build() -> String {
    concat!("skyjo-wasm/", env!("CARGO_PKG_VERSION")).to_string()
}

/// Rules revision of this engine (`skyjo_core::RULES_REV`).
#[wasm_bindgen]
pub fn rules_rev() -> u32 {
    skyjo_core::RULES_REV
}
