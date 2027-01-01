//! Compares networks for the Genetic bot against the fixed bots, to choose the one in
//! `skyjo-core/src/strategies/genetic_network.f32`. See `calibration/genetic.md`.
//!
//! Every network plays exactly the same blocks: a random table of 2 to 8 players with opponents
//! from `spec` and one deal, played once with the network in each seat. So seats are balanced, and
//! networks are compared on the same cards against the same opponents.

use game_ratings::calibrate::SeededLineups;
use rayon::prelude::*;
use skyjo_core::{Game, GeneticStrategy, StandardRules, Strategy};

use crate::{Result, make_strategy, places};

#[derive(Debug, Clone)]
pub struct Network {
    /// Every name under which the model holds these weights.
    pub names: Vec<String>,
    pub genome: Vec<f32>,
}

/// The different networks of a model file: its saved generations and its current best.
pub fn networks(model: &serde_json::Value) -> std::result::Result<Vec<Network>, String> {
    let genome = |v: &serde_json::Value| {
        serde_json::from_value::<Vec<f32>>(v.clone()).map_err(|e| e.to_string())
    };
    let mut all: Vec<Network> = Vec::new();
    let mut add = |name: String, genome: Vec<f32>| match all.iter_mut().find(|n| n.genome == genome)
    {
        Some(same) => same.names.push(name),
        None => all.push(Network {
            names: vec![name],
            genome,
        }),
    };
    for saved in model["saved_generations"].as_array().into_iter().flatten() {
        let name = saved["name"].as_str().unwrap_or("?").to_string();
        add(name, genome(&saved["genome"])?);
    }
    add(
        format!("current ({})", model["generation"]),
        genome(&model["best_genome"])?,
    );
    Ok(all)
}

/// One network's result in one block, averaged over its seats.
#[derive(Debug, Clone, Copy, Default)]
pub struct Block {
    pub players: usize,
    /// Share of the opponents finished ahead of; ties count half.
    pub ahead: f64,
    /// Share of games won; a shared win counts as a part.
    pub won: f64,
    /// Final score; lower is better.
    pub score: f64,
}

fn play_block(
    opponents: &[&str],
    seed: u64,
    network: &dyn Fn() -> Box<dyn Strategy>,
) -> Result<Block> {
    let players = opponents.len() + 1;
    let mut block = Block {
        players,
        ..Block::default()
    };
    for seat in 0..players {
        let mut table = opponents
            .iter()
            .map(|name| make_strategy(name))
            .collect::<Result<Vec<_>>>()?;
        table.insert(seat, network());
        let scores = Game::new(Box::new(StandardRules), table, seed)?
            .play()?
            .final_scores;
        let own = scores[seat];
        let worse = scores.iter().filter(|s| **s > own).count() as f64;
        let tied = scores.iter().filter(|s| **s == own).count() as f64;
        block.ahead += (worse + (tied - 1.0) / 2.0) / opponents.len() as f64;
        if places(&scores)[seat] == 1 {
            block.won += 1.0 / tied;
        }
        block.score += f64::from(own);
    }
    let n = players as f64;
    Ok(Block {
        players,
        ahead: block.ahead / n,
        won: block.won / n,
        score: block.score / n,
    })
}

/// Results by network, then by block. `opponents` are drawn with replacement; `players` fixes the
/// size of the table, or leaves it to chance.
///
/// About once in 100,000 games Survivor chooses a place that is already cleared, and the game cannot
/// go on. Such a block is left out for every network, so that they still play the same ones.
pub fn compare(
    networks: &[Network],
    opponents: &[&str],
    players: Option<usize>,
    seed: u64,
    blocks: usize,
) -> Result<Vec<Vec<Block>>> {
    let mut rng = SeededLineups::new(seed);
    let tables = (0..blocks)
        .map(|_| {
            let seats = match players {
                Some(n) => rng.lineup(opponents.len(), n, 0)?,
                None => rng.skyjo_lineup(opponents.len(), 0)?,
            };
            let others: Vec<&str> = seats[1..].iter().map(|i| opponents[*i]).collect();
            Ok((others, rng.next_u64()))
        })
        .collect::<Result<Vec<_>>>()?;
    let played: Vec<Vec<Block>> = tables
        .par_iter()
        .filter_map(|(others, seed)| {
            networks
                .iter()
                .map(|n| {
                    play_block(others, *seed, &|| {
                        Box::new(GeneticStrategy::new(n.genome.clone(), 0))
                    })
                })
                .collect::<Result<_>>()
                .ok()
        })
        .collect();
    Ok((0..networks.len())
        .map(|i| played.iter().map(|blocks| blocks[i]).collect())
        .collect())
}

/// Mean and standard error over blocks, which are independent of each other.
pub fn mean(values: impl Iterator<Item = f64> + Clone) -> (f64, f64) {
    let n = values.clone().count() as f64;
    let mean = values.clone().sum::<f64>() / n;
    let variance = values.map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0);
    (mean, (variance / n).sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_each_network_once() {
        let a = vec![0.5; skyjo_core::GENOME_SIZE];
        let b = vec![0.25; skyjo_core::GENOME_SIZE];
        let model = json!({
            "generation": 9, "best_genome": b,
            "saved_generations": [{"name": "Gen 1", "genome": a}, {"name": "Gen 2", "genome": b}],
        });
        let names: Vec<_> = networks(&model)
            .unwrap()
            .into_iter()
            .map(|n| n.names)
            .collect();
        assert_eq!(names, [vec!["Gen 1"], vec!["Gen 2", "current (9)"]]);
    }

    #[test]
    fn equal_networks_play_equal_blocks() {
        let n = Network {
            names: vec![],
            genome: skyjo_core::genetic_nn::network(),
        };
        let results = compare(&[n.clone(), n], &["Greedy", "Random"], None, 1, 5).unwrap();
        assert_eq!(
            results[0].iter().map(|b| b.score).collect::<Vec<_>>(),
            results[1].iter().map(|b| b.score).collect::<Vec<_>>()
        );
    }
}
