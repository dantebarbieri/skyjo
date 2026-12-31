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
    fn numbers_names_once_the_list_is_used_up() {
        assert_eq!(pick_bot_name(&BOT_NAMES), "Mia 2");
    }
}
