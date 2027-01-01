//! Which bots and rules there are, by the names that rooms and stored games use.

use skyjo_core::{
    ClearerStrategy, DefensiveStrategy, GamblerStrategy, GeneticStrategy, GreedyStrategy,
    MimicStrategy, RandomStrategy, Rules, RusherStrategy, SaboteurStrategy, StandardRules,
    StatisticianStrategy, Strategy, SurvivorStrategy,
};

use crate::error::ServerError;

pub(crate) fn make_strategy(
    name: &str,
    genetic_genome: Option<&Vec<f32>>,
    genetic_games_trained: usize,
) -> Result<Box<dyn Strategy>, ServerError> {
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
        // A game keeps the network it began with. Any other uses the fixed one.
        s if s == "Genetic" || s.starts_with("Genetic:") => Ok(Box::new(match genetic_genome {
            Some(genome) => GeneticStrategy::new(genome.clone(), genetic_games_trained),
            None => GeneticStrategy::fixed(),
        })),
        _ => Err(ServerError::InvalidStrategy(name.to_string())),
    }
}

pub(crate) fn make_rules(name: &str) -> Result<Box<dyn Rules>, ServerError> {
    match name {
        "Standard" | "" => Ok(Box::new(StandardRules)),
        _ => Err(ServerError::InvalidRules(name.to_string())),
    }
}

pub fn available_strategies() -> Vec<String> {
    // Ordered by complexity: Trivial → Low → Medium → High
    vec![
        "Random".to_string(),
        "Greedy".to_string(),
        "Gambler".to_string(),
        "Rusher".to_string(),
        "Defensive".to_string(),
        "Clearer".to_string(),
        "Mimic".to_string(),
        "Saboteur".to_string(),
        "Survivor".to_string(),
        "Statistician".to_string(),
        "Genetic".to_string(),
        "Grandmaster".to_string(),
    ]
}

pub fn for_players(n: usize) -> Vec<String> {
    available_strategies()
        .into_iter()
        .filter(|s| s != "Grandmaster" || skyjo_core::strategies::Grandmaster::TABLES.contains(&n))
        .collect()
}

pub fn available_rules() -> Vec<String> {
    vec!["Standard".to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // Factories
    // ========================================================================

    /// `bots.json` (bot-account sync and calibration) must list exactly the
    /// room strategies, with one default and names `accounts-admin` accepts.
    #[test]
    fn bots_manifest_matches_available_strategies() {
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../../bots.json")).unwrap();
        assert_eq!(manifest["game"], "skyjo");
        let bots = manifest["bots"].as_array().unwrap();
        let strategies: Vec<String> = bots
            .iter()
            .map(|b| b["strategy"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(strategies, available_strategies());
        assert_eq!(
            bots.iter().filter(|b| b["default"] == true).count(),
            1,
            "exactly one default bot"
        );
        let genome = vec![0.0; skyjo_core::GENOME_SIZE];
        for bot in bots {
            let name = bot["name"].as_str().unwrap();
            assert!(
                (3..=20).contains(&name.len())
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'),
                "invalid bot name {name}"
            );
            // Bot account names are global across games on the accounts service.
            assert!(
                name.ends_with("-SJ"),
                "bot name {name} lacks the -SJ suffix"
            );
            assert!(!bot["version"].as_str().unwrap().is_empty());
            assert!(!bot["description"].as_str().unwrap().is_empty());
            assert!(make_strategy(bot["strategy"].as_str().unwrap(), Some(&genome), 0).is_ok());
        }
    }

    #[test]
    fn make_strategy_creates_all_base_strategies() {
        let strategies = [
            "Random",
            "Greedy",
            "Defensive",
            "Clearer",
            "Statistician",
            "Rusher",
            "Gambler",
            "Survivor",
            "Mimic",
            "Saboteur",
        ];
        for name in &strategies {
            assert!(
                make_strategy(name, None, 0).is_ok(),
                "Failed to create strategy: {name}"
            );
        }
    }

    #[test]
    fn make_strategy_genetic_always_has_a_network() {
        for name in ["Genetic", "Genetic:Gen 5", "Genetic:a version nobody kept"] {
            assert!(make_strategy(name, None, 0).is_ok(), "{name}");
        }
    }

    #[test]
    fn make_strategy_genetic_with_genome() {
        let genome = vec![0.0f32; skyjo_core::GENOME_SIZE];
        assert!(make_strategy("Genetic", Some(&genome), 100).is_ok());
    }

    #[test]
    fn make_strategy_unknown_fails() {
        let result = make_strategy("FooBar", None, 0);
        assert!(result.is_err());
        assert!(matches!(
            result.err().unwrap(),
            ServerError::InvalidStrategy(_)
        ));
    }

    #[test]
    fn make_rules_standard() {
        assert!(make_rules("Standard").is_ok());
    }

    #[test]
    fn make_rules_empty_string() {
        assert!(make_rules("").is_ok());
    }

    #[test]
    fn make_rules_unknown_fails() {
        let result = make_rules("Chaos");
        assert!(result.is_err());
        assert!(matches!(
            result.err().unwrap(),
            ServerError::InvalidRules(_)
        ));
    }

    #[test]
    fn available_strategies_returns_all_twelve() {
        let strats = available_strategies();
        assert_eq!(strats.len(), 12);
        assert!(for_players(2).iter().any(|s| s == "Grandmaster"));
        for n in 2..=8 {
            assert_eq!(
                for_players(n).iter().any(|s| s == "Grandmaster"),
                matches!(n, 2 | 3 | 8)
            );
        }
        assert!(strats.contains(&"Random".to_string()));
        assert!(strats.contains(&"Genetic".to_string()));
        assert!(strats.contains(&"Statistician".to_string()));
    }

    #[test]
    fn available_rules_returns_standard() {
        let rules = available_rules();
        assert_eq!(rules, vec!["Standard".to_string()]);
    }
}
