//! How well search does on each crate's labeled queries: the command each
//! `[[query]]` names found first, and each `[[outside]]` query (a task no
//! command does) answered as one.

use std::collections::HashSet;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::registry::Domain;
use crate::verdict::{outside_problems, verdict};

/// How well search finds the command each labeled query names.
#[derive(Debug)]
pub struct Quality {
    pub total: usize,
    pub top1: usize,
    pub top5: usize,
    /// One line per query whose command was not first.
    pub misses: Vec<String>,
    /// `[[outside]]` queries: tasks no command does.
    pub outside: usize,
    /// One line per `[[outside]]` query search answered as if it could.
    pub outside_misses: Vec<String>,
    /// `[[query]]` queries search said no command matches.
    pub unsure: Vec<String>,
}

impl Quality {
    #[must_use]
    pub fn top1_rate(&self) -> f64 {
        rate(self.top1, self.total)
    }

    #[must_use]
    pub fn top5_rate(&self) -> f64 {
        rate(self.top5, self.total)
    }

    /// The share of answerable queries search wrongly called unanswerable.
    #[must_use]
    pub fn unsure_rate(&self) -> f64 {
        1.0 - rate(self.total - self.unsure.len(), self.total)
    }
}

fn rate(part: usize, total: usize) -> f64 {
    if total == 0 {
        1.0
    } else {
        part as f64 / total as f64
    }
}

#[derive(Deserialize)]
struct Labeled {
    #[serde(default)]
    query: Vec<Query>,
    #[serde(default)]
    outside: Vec<Outside>,
}

#[derive(Deserialize)]
struct Outside {
    text: String,
}

#[derive(Deserialize)]
struct Query {
    text: String,
    expect: String,
}

/// Runs every `[[query]] text = "…" expect = "domain resource verb"` in
/// `labeled` against the registry, and every `[[outside]] text = "…"`, which
/// search must answer with "no curated command". An `expect` naming no
/// command, or an `OUTSIDE` word a command knows, is an error, not a miss.
pub fn quality(domains: &[Domain], labeled: &str) -> Result<Quality> {
    let file: Labeled =
        toml::from_str(labeled).context("the labeled queries are not valid TOML")?;
    let known: HashSet<String> = domains
        .iter()
        .flat_map(|domain| domain.commands)
        .map(|command| command.path.join(" "))
        .collect();
    let problems = outside_problems(domains);
    anyhow::ensure!(problems.is_empty(), "{}", problems.join("; "));
    let mut quality = Quality {
        total: 0,
        top1: 0,
        top5: 0,
        misses: Vec::new(),
        outside: 0,
        outside_misses: Vec::new(),
        unsure: Vec::new(),
    };
    for query in file.query {
        anyhow::ensure!(
            known.contains(&query.expect),
            "{:?} expects `{}`, which is not a command",
            query.text,
            query.expect
        );
        let verdict = verdict(domains, &query.text);
        if !verdict.sure {
            quality.unsure.push(query.text.clone());
        }
        let ranked: Vec<String> = verdict
            .hits
            .iter()
            .take(5)
            .map(|hit| hit.command.path.join(" "))
            .collect();
        let at = ranked.iter().position(|path| *path == query.expect);
        quality.total += 1;
        quality.top1 += usize::from(at == Some(0));
        quality.top5 += usize::from(at.is_some());
        if at != Some(0) {
            quality.misses.push(format!(
                "{:?}: want `{}`, got [{}]",
                query.text,
                query.expect,
                ranked
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    for query in file.outside {
        quality.outside += 1;
        let verdict = verdict(domains, &query.text);
        if verdict.sure {
            let first = verdict.hits.first().map(|hit| hit.command.path.join(" "));
            quality.outside_misses.push(format!(
                "{:?}: no command does this, yet search was sure of `{}`",
                query.text,
                first.unwrap_or_default()
            ));
        }
    }
    Ok(quality)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_label_file_is_perfect_and_a_bad_expect_is_an_error() {
        let quality = quality(&[], "").unwrap();
        assert_eq!(
            (quality.total, quality.top1_rate(), quality.top5_rate()),
            (0, 1.0, 1.0)
        );
        let error =
            super::quality(&[], "[[query]]\ntext = \"x\"\nexpect = \"a b c\"\n").unwrap_err();
        assert!(error.to_string().contains("which is not a command"));
    }
}
