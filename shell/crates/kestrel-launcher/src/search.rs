//! How well an app matches what was typed.

/// The rank of an app for `query`, lower first; None when it does not match. The app's
/// name counts most: its start, then the start of one of its words, then anywhere in it.
/// Other words for the app, such as "Web Browser", count last.
pub fn rank(query: &str, name: &str, other_words: &[String]) -> Option<u8> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return None;
    }
    let name = name.to_lowercase();
    if name.starts_with(&query) {
        Some(0)
    } else if name.split_whitespace().any(|word| word.starts_with(&query)) {
        Some(1)
    } else if name.contains(&query) {
        Some(2)
    } else if other_words
        .iter()
        .any(|word| word.to_lowercase().contains(&query))
    {
        Some(3)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_start_ranks_first() {
        assert_eq!(rank("fire", "Firefox", &[]), Some(0));
        assert_eq!(rank("ED", "Text Editor", &[]), Some(1));
        assert_eq!(rank("fox", "Firefox", &[]), Some(2));
    }

    #[test]
    fn other_words_rank_last() {
        let words = ["Web Browser".to_owned()];
        assert_eq!(rank("browser", "Firefox", &words), Some(3));
        assert_eq!(rank("mail", "Firefox", &words), None);
    }

    #[test]
    fn empty_query_matches_nothing() {
        assert_eq!(rank("  ", "Firefox", &[]), None);
    }
}
