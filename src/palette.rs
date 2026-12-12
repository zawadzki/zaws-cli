//! The `:` command palette. Each command replays the keys it stands for, so the two never disagree.

/// (name, keys sent in order).
pub const COMMANDS: &[(&str, &str)] = &[
    ("Overview", "1"),
    ("Logs", "2"),
    ("Performance", "3"),
    ("D1 queries", "4"),
    ("History", "5"),
    ("Deployments", "1D"),
    ("Compare pages", "1v"),
    ("Usage forecast", "1u"),
    ("Zoom panel", "1z"),
    ("Search logs", "2/"),
    ("Switch environment", "e"),
    ("Refresh", "r"),
    ("Open in Cloudflare dashboard", "o"),
    ("Help", "?"),
    ("Quit", "q"),
];

/// Commands whose name contains the query's letters in order, ignoring case and spaces.
pub fn find(query: &str) -> Vec<usize> {
    let query: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    (0..COMMANDS.len())
        .filter(|&i| {
            let mut name = COMMANDS[i].0.chars().flat_map(char::to_lowercase);
            query.iter().all(|q| name.any(|c| c == *q))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_letters_in_order() {
        let names = |q| {
            find(q)
                .into_iter()
                .map(|i| COMMANDS[i].0)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("dpl"), ["Deployments"]);
        assert_eq!(names("D1"), ["D1 queries"]);
        assert_eq!(names("sw env"), ["Switch environment"]);
        assert_eq!(find("").len(), COMMANDS.len());
        assert!(find("xyz").is_empty());
    }
}
