//! Friendly names for bot seats. `frontend/src/lib/bot-names.ts` has the same list.

/// Names in the order bots receive them.
pub const BOT_NAMES: [&str; 16] = [
    "Mia", "Leo", "Zoe", "Max", "Eva", "Sam", "Ivy", "Kai", "Ben", "Ana", "Theo", "Nia", "Finn",
    "Lily", "Omar", "Ruby",
];

/// Whether two seats would show the same name. Ignores case and the marker on
/// a seat a bot is holding for someone who left.
pub fn same_name(a: &str, b: &str) -> bool {
    let key = |s: &str| {
        let s = s.trim();
        s.strip_suffix(" (Bot)").unwrap_or(s).to_lowercase()
    };
    key(a) == key(b)
}

/// The first bot name nobody in `taken` uses.
pub fn pick_bot_name(taken: &[&str]) -> String {
    let free = |name: &str| !taken.iter().any(|t| same_name(t, name));
    (1..)
        .flat_map(|round| {
            BOT_NAMES.iter().map(move |name| match round {
                1 => name.to_string(),
                _ => format!("{name} {round}"),
            })
        })
        .find(|name| free(name))
        .expect("the names never run out")
}

/// Whether the game itself gave a bot this name: one from the list, maybe with
/// a number, or its strategy, as in older games. Any other could be a person's.
pub fn is_bot_name(name: &str) -> bool {
    let base = match name.rsplit_once(' ') {
        Some((base, n)) if n.parse::<u32>().is_ok() => base,
        _ => name,
    };
    let strategy = name.strip_prefix("Bot (").and_then(|s| s.strip_suffix(')'));
    BOT_NAMES.contains(&base)
        || crate::strategies::available_strategies()
            .iter()
            .any(|known| known == strategy.unwrap_or(name))
}

/// The strategy without what follows it: a host can write anything after
/// "Genetic", and saved generations have names.
pub fn public_strategy(strategy: &str) -> Option<String> {
    let base = strategy.split(':').next().unwrap_or_default();
    crate::strategies::available_strategies()
        .into_iter()
        .find(|name| name == base || (name == "Genetic" && base.starts_with("Genetic")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_first_free_name_ignoring_case() {
        assert_eq!(pick_bot_name(&[]), "Mia");
        assert_eq!(pick_bot_name(&["mia ", "LEO", "Ada"]), "Zoe");
        assert_eq!(pick_bot_name(&["Mia (Bot)"]), "Leo");
    }

    #[test]
    fn knows_the_names_the_game_gives() {
        for name in ["Mia", "Ruby 3", "Greedy", "Bot (Greedy)"] {
            assert!(is_bot_name(name), "{name}");
        }
        for name in [
            "Ann",
            "Mia (Bot)",
            "mia",
            "Bot (Ann)",
            "Ann 2",
            "",
            "Bot (Genetic:Ann)",
        ] {
            assert!(!is_bot_name(name), "{name}");
        }
        assert_eq!(public_strategy("Genetic:Ann").as_deref(), Some("Genetic"));
        assert_eq!(public_strategy("Ann"), None);
    }

    #[test]
    fn numbers_names_once_the_list_is_used_up() {
        assert_eq!(pick_bot_name(&BOT_NAMES), "Mia 2");
    }
}
