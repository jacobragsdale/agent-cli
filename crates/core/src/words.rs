//! A query as search reads it: its words split, stemmed, and each marked
//! with what it does (names a thing, asks for an action, fills, is an id).

use crate::search::{FILLER, STOP, SYNONYMS};

/// What a query word does: names a thing, asks for an action, fills, or
/// is an id (`42`, `etl_nightly`, `v1.4.2`, a path), which no summary holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Content,
    Verb,
    Filler,
    /// Plain English (`about`, `instead`, `dev`): it ranks, but names no
    /// thing whose absence would mean agent-cli cannot help.
    Plain,
    Id,
}

/// Words of [`Kind::Plain`].
const PLAIN: &[&str] = &[
    "about",
    "after",
    "again",
    "all",
    "another",
    "back",
    "before",
    "but",
    "cannot",
    "come",
    "dev",
    "different",
    "doesn",
    "doing",
    "each",
    "every",
    "her",
    "him",
    "his",
    "instead",
    "keep",
    "last",
    "make",
    "much",
    "next",
    "our",
    "prod",
    "qa",
    "she",
    "someone",
    "staging",
    "still",
    "t",
    "takes",
    "their",
    "them",
    "these",
    "they",
    "those",
    "we",
    "who",
    "whose",
    "why",
    "yet",
    "you",
    "your",
];

/// The query's words that count: all but stop words, or all of them when
/// nothing else is left. A version (`v1.4.2`, `2.0`) is one word, `tag`:
/// what a release is cut and an image is named by.
pub(crate) fn terms(query: &str) -> Vec<String> {
    tokens(query).into_iter().map(|(word, _)| word).collect()
}

/// [`terms`], each with its [`Kind`].
pub(crate) fn tokens(query: &str) -> Vec<(String, Kind)> {
    let words: Vec<(String, Kind)> = query
        .split_whitespace()
        .flat_map(|token| {
            let bare = token.trim_matches(|c: char| !c.is_alphanumeric());
            if is_version(bare) {
                return vec![("tag".to_owned(), Kind::Id)];
            }
            let id = is_id(bare);
            split_words(token)
                .into_iter()
                .map(|word| {
                    let kind = if id {
                        Kind::Id
                    } else if FILLER.contains(&word.as_str()) {
                        Kind::Filler
                    } else if PLAIN.contains(&word.as_str()) {
                        Kind::Plain
                    } else if crate::registry::VERBS.contains(&word.as_str())
                        || SYNONYMS.iter().any(|(key, _)| *key == word)
                    {
                        Kind::Verb
                    } else {
                        Kind::Content
                    };
                    (word, kind)
                })
                .collect()
        })
        .collect();
    let terms: Vec<(String, Kind)> = words
        .iter()
        .filter(|(word, _)| !STOP.contains(&word.as_str()))
        .cloned()
        .collect();
    if terms.is_empty() { words } else { terms }
}

/// A token that names one thing rather than a kind of thing: a number, a
/// name in pieces (`kv-contoso-prod`, `etl_nightly`, `OrderClient`), or one
/// holding `@ . / : = #`.
fn is_id(token: &str) -> bool {
    let digits = token.bytes().filter(u8::is_ascii_digit).count();
    let humped = token
        .as_bytes()
        .windows(2)
        .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase());
    digits >= 2
        || (!token.is_empty() && digits == token.len())
        || humped
        || token.contains(['@', '.', '_', '/', ':', '=', '#', '-'])
}

/// `v1.4.2`, `1.4`, `2.0.1`: digits in two or three dotted parts.
// ponytail: no pre-release suffixes (`1.4.2-rc1` reads as words); an IP
// address has four parts, so it never reads as a version.
fn is_version(token: &str) -> bool {
    let parts: Vec<&str> = token
        .strip_prefix(['v', 'V'])
        .unwrap_or(token)
        .split('.')
        .collect();
    (2..=3).contains(&parts.len())
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// A light stemmer: plurals and `-ing`/`-ed`, never below three letters.
pub(crate) fn stem(word: &str) -> String {
    for (suffix, replacement) in [
        ("ies", "y"),
        ("sses", "ss"),
        ("ing", ""),
        ("ed", ""),
        ("es", ""),
        ("s", ""),
    ] {
        if let Some(root) = word.strip_suffix(suffix)
            && root.len() >= 3
        {
            return format!("{root}{replacement}");
        }
    }
    word.to_owned()
}

/// Lowercase words, split on anything not alphanumeric and at camelCase humps.
pub(crate) fn split_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut previous: Option<char> = None;
    for c in text.chars() {
        if !c.is_alphanumeric() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            if c.is_uppercase()
                && previous.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit())
                && !word.is_empty()
            {
                words.push(std::mem::take(&mut word));
            }
            word.extend(c.to_lowercase());
        }
        previous = Some(c);
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_split_on_humps_and_punctuation_and_stem_lightly() {
        assert_eq!(
            split_words("listWorkItems, PR-42!"),
            ["list", "work", "items", "pr", "42"]
        );
        assert_eq!(split_words("HTTPServer v2Api"), ["httpserver", "v2", "api"]);
        assert_eq!(stem("queries"), "query");
        assert_eq!(stem("running"), "runn");
        assert_eq!(stem("pods"), "pod");
        assert_eq!(stem("prs"), "prs", "never below three letters");
        assert_eq!(stem("classes"), "class");
        assert_eq!(terms("the v1.4.2 build, of 2.0?"), ["tag", "build", "tag"]);
        assert_eq!(
            terms("10.0.0.1 v1 1.4.2-rc1"),
            ["10", "0", "0", "1", "v1", "1", "4", "2", "rc1"]
        );
    }
}
