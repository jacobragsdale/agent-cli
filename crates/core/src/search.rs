//! `agent-cli search`: the front door.
//!
//! A port of the api-cli ranker (`cli.py.tmpl` `rank`): BM25F over the path
//! (x3), summary (x2), keywords, arg names and return field names, times the
//! squared share of query words matched, with prefix matching, a light
//! stemmer and verb synonyms. On top of that, each domain's own synonyms
//! ("ticket" -> workitem), which count for that domain's commands only: ado's
//! "build" means `ado run`, not every `run`. A question ("which pods…",
//! "why did…") ranks changes below reads. At 1,000 in-memory commands it
//! needs no index.

use std::collections::{HashMap, HashSet};

use crate::discover::{required_args, return_fields};
use crate::registry::{Command, Domain, Effect};
use crate::verdict::{ESCAPES, Verdict, verdict};
use crate::words::{Kind, split_words, stem, terms, tokens};

pub(crate) const STOP: &[&str] = &[
    "a", "an", "the", "to", "for", "of", "in", "on", "with", "from", "by", "and", "or", "is",
    "are", "be", "this", "that", "it", "i", "what", "which", "how", "do", "does", "can", "some",
    "any", "into", "at", "as", "am", "was", "were", "there", "did", "has", "have", "had", "been",
    "being", "not",
];

/// Words that ask to see something without saying what: they add their verb
/// synonyms' score but do not count toward the share of words matched, so
/// "show" matching `list` cannot outweigh the words that name the thing.
pub(crate) const FILLER: &[&str] = &["show", "view", "display", "see"];

/// A query starting with one of these asks to read something, so writes and
/// destructive commands rank at half their score. Not "how" ("how do I
/// restart…") and not "get" ("get kubeconfig credentials").
const QUESTIONS: &[&str] = &[
    "what", "which", "why", "who", "whose", "when", "where", "is", "are", "was", "were", "did",
    "does", "has", "have", "show", "list",
];

/// Verb synonyms, weighted half a direct hit.
pub(crate) const SYNONYMS: &[(&str, &[&str])] = &[
    ("remove", &["delete"]),
    ("delete", &["remove"]),
    ("add", &["create"]),
    ("new", &["create"]),
    ("create", &["add", "new"]),
    ("show", &["get", "list"]),
    ("view", &["get"]),
    ("fetch", &["get"]),
    ("read", &["get"]),
    ("find", &["search", "list", "get"]),
    ("search", &["find", "list"]),
    ("edit", &["update"]),
    ("update", &["edit", "set"]),
    ("change", &["update", "edit", "set"]),
    ("modify", &["update", "edit"]),
    ("close", &["update", "edit", "state"]),
    ("reopen", &["update", "edit", "state"]),
    ("rename", &["update", "edit"]),
    ("compare", &["diff"]),
    ("difference", &["diff"]),
    ("differences", &["diff"]),
    ("differ", &["diff"]),
    ("drift", &["diff"]),
    ("all", &["list"]),
    // "How many" is counted off a list.
    ("many", &["list"]),
    ("list", &["all", "get"]),
    ("my", &["authenticated", "current", "user"]),
    ("me", &["authenticated", "current", "user"]),
    ("mine", &["authenticated", "current", "user"]),
    ("who", &["authenticated", "user"]),
    ("watch", &["stream", "ws"]),
    ("stream", &["ws"]),
    ("live", &["stream", "ws"]),
    ("listen", &["stream", "ws"]),
    ("tail", &["stream", "ws", "logs"]),
    ("follow", &["stream", "ws", "logs"]),
    ("realtime", &["stream", "ws"]),
    // A time asks for a window, which every command filtering by time takes
    // as --since.
    ("today", &["since"]),
    ("yesterday", &["since"]),
    ("night", &["since"]),
    ("hour", &["since"]),
    ("hours", &["since"]),
    ("day", &["since"]),
    ("days", &["since"]),
    ("week", &["since"]),
    ("weeks", &["since"]),
    ("month", &["since"]),
    ("months", &["since"]),
    ("ago", &["since"]),
];

/// What a prefix match is worth against a whole word: less, so a word
/// spelled out always outranks one it starts.
const PREFIX: f64 = 0.6;
/// The endings a query word may run past an indexed word it starts with and
/// still match it (`connect` for `connection`), so a second word never does
/// (`service` for `servicebus`, `sent` for `sentry`).
const ENDINGS: &[&str] = &[
    "s", "es", "ed", "er", "ers", "or", "ors", "ing", "ings", "ion", "ions", "al", "ly", "ment",
    "ments", "y",
];

/// Path, summary, keywords, arg names, return field names.
const WEIGHTS: [f64; 5] = [3.0, 2.0, 1.0, 0.4, 0.4];

pub(crate) struct Hit<'a> {
    pub score: f64,
    /// The share of query words that matched something.
    pub coverage: f64,
    /// The share of the words naming a thing (not verbs, filler or ids)
    /// that matched: how sure search is that this command is what was asked.
    pub content: f64,
    pub command: &'a Command,
}

struct Doc<'a> {
    command: &'a Command,
    fields: [HashMap<String, usize>; 5],
    lengths: [usize; 5],
}

/// Every command that matches any query word, best first.
pub(crate) fn rank<'a>(domains: &'a [Domain], query: &str) -> Vec<Hit<'a>> {
    rank_words(domains, query).0
}

/// [`rank`], and the words naming a thing that no command knows at all
/// (`helm`, `servicebus`): the sign of a question agent-cli cannot answer.
pub(crate) fn rank_words<'a>(domains: &'a [Domain], query: &str) -> (Vec<Hit<'a>>, Vec<String>) {
    let docs: Vec<Doc<'a>> = domains
        .iter()
        .flat_map(|domain| domain.commands)
        .map(doc)
        .collect();
    if docs.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let n = docs.len() as f64;
    let mut average = [0.0; 5];
    for (field, slot) in average.iter_mut().enumerate() {
        let total: usize = docs.iter().map(|doc| doc.lengths[field]).sum();
        *slot = if total == 0 { 1.0 } else { total as f64 / n };
    }
    let mut df: HashMap<&str, usize> = HashMap::new();
    for doc in &docs {
        let terms: HashSet<&str> = doc
            .fields
            .iter()
            .flat_map(|field| field.keys().map(String::as_str))
            .collect();
        for term in terms {
            *df.entry(term).or_default() += 1;
        }
    }
    let by_domain: HashMap<&str, Vec<HashMap<&str, f64>>> = domains
        .iter()
        .map(|domain| (domain.name, expand(domain.synonyms, query, &df)))
        .collect();
    if by_domain.values().next().is_none_or(Vec::is_empty) {
        return (Vec::new(), Vec::new());
    }
    let words = tokens(query);
    let content = |slot: usize| words.get(slot).is_some_and(|word| word.1 == Kind::Content);
    let named = (0..words.len()).filter(|slot| content(*slot)).count();
    let unknown: Vec<String> = (0..words.len())
        .filter(|slot| content(*slot))
        .filter(|slot| by_domain.values().all(|slots| slots[*slot].is_empty()))
        .map(|slot| words[slot].0.clone())
        .collect();
    let question = split_words(query)
        .first()
        .is_some_and(|word| QUESTIONS.contains(&word.as_str()));
    let mut filler: Vec<bool> = terms(query)
        .iter()
        .map(|term| FILLER.contains(&term.as_str()))
        .collect();
    let mut counted = filler.iter().filter(|filler| !**filler).count();
    if counted == 0 {
        // Nothing but filler ("show"): every word counts after all.
        filler.iter_mut().for_each(|filler| *filler = false);
        counted = filler.len();
    }
    let mut hits: Vec<Hit<'a>> = Vec::new();
    for doc in &docs {
        let Some(expansions) = by_domain.get(doc.command.path[0]) else {
            continue;
        };
        let (mut total, mut matched, mut things) = (0.0, 0, 0);
        for (slot, expansion) in expansions.iter().enumerate() {
            let mut best: f64 = 0.0;
            for (term, weight) in expansion {
                let tf: f64 = (0..5)
                    .filter_map(|field| {
                        let count = *doc.fields[field].get(*term)? as f64;
                        let norm = 0.5 + 0.5 * doc.lengths[field] as f64 / average[field];
                        Some(WEIGHTS[field] * count / norm)
                    })
                    .sum();
                if tf > 0.0 {
                    let seen = df[term] as f64;
                    let idf = (1.0 + (n - seen + 0.5) / (seen + 0.5)).ln();
                    best = best.max(weight * idf * tf / (tf + 1.2));
                }
            }
            if best > 0.0 {
                matched += usize::from(!filler[slot]);
                things += usize::from(content(slot));
                total += best;
            }
        }
        // Filler alone ("show foobar") scores nothing: zero coverage.
        if total > 0.0 && matched > 0 {
            let coverage = matched as f64 / counted as f64;
            let asks =
                question && matches!(doc.command.effect, Effect::Write | Effect::Destructive);
            hits.push(Hit {
                score: total * coverage * coverage * if asks { 0.5 } else { 1.0 },
                coverage,
                content: if named == 0 {
                    1.0
                } else {
                    things as f64 / named as f64
                },
                command: doc.command,
            });
        }
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    (hits, unknown)
}

/// Each query word as the indexed terms it can match, with a weight: itself
/// (1.0), one of `synonyms` (a domain's; 1.0), a verb synonym (0.5), and
/// prefixes of either (x0.7).
fn expand<'d>(
    synonyms: &[(&str, &[&str])],
    query: &str,
    df: &HashMap<&'d str, usize>,
) -> Vec<HashMap<&'d str, f64>> {
    let terms = terms(query);
    let mut candidates: Vec<Vec<(String, f64)>> = terms
        .iter()
        .map(|word| {
            let mut own = vec![(stem(word), 1.0)];
            if let Some((_, synonyms)) = SYNONYMS.iter().find(|(key, _)| key == word) {
                own.extend(synonyms.iter().map(|synonym| (stem(synonym), 0.5)));
            }
            own
        })
        .collect();
    for (key, targets) in synonyms {
        let key = split_words(key);
        if key.is_empty() || key.len() > terms.len() {
            continue;
        }
        for start in 0..=terms.len() - key.len() {
            if terms[start..start + key.len()] == key[..] {
                for slot in &mut candidates[start..start + key.len()] {
                    slot.extend(targets.iter().flat_map(|target| {
                        split_words(target)
                            .into_iter()
                            .map(|word| (stem(&word), 1.0))
                    }));
                }
            }
        }
    }
    candidates
        .into_iter()
        .map(|options| {
            let mut expansion: HashMap<&'d str, f64> = HashMap::new();
            for (wanted, weight) in options {
                for &term in df.keys() {
                    let score = if term == wanted {
                        weight
                    } else if (wanted.len() >= 4 && term.starts_with(&wanted))
                        || (term.len() >= 4
                            && wanted
                                .strip_prefix(term)
                                .is_some_and(|ending| ENDINGS.contains(&ending)))
                    {
                        weight * PREFIX
                    } else {
                        continue;
                    };
                    let slot = expansion.entry(term).or_default();
                    *slot = slot.max(score);
                }
            }
            expansion
        })
        .collect()
}

fn doc(command: &Command) -> Doc<'_> {
    let args = (command.args)();
    let arg_names: Vec<&str> = args
        .get_arguments()
        .map(|arg| arg.get_id().as_str())
        .collect();
    let texts = [
        command.path.join(" "),
        command.summary.to_owned(),
        command.keywords.join(" "),
        arg_names.join(" "),
        return_fields(&(command.returns)()).join(" "),
    ];
    let mut fields: [HashMap<String, usize>; 5] = Default::default();
    let mut lengths = [0; 5];
    for (index, text) in texts.iter().enumerate() {
        for word in split_words(text) {
            if STOP.contains(&word.as_str()) {
                continue;
            }
            *fields[index].entry(stem(&word)).or_default() += 1;
            lengths[index] += 1;
        }
    }
    Doc {
        command,
        fields,
        lengths,
    }
}

/// The lines `agent-cli search` prints, leaving out the domains in
/// `left_out`, and the commands from those that would have been among the
/// first `limit`. Ranked over every domain either way, so leaving some out
/// never reorders the rest.
pub(crate) fn search_lines<'a>(
    domains: &'a [Domain],
    query: &str,
    limit: usize,
    left_out: &[&str],
) -> (Vec<String>, Vec<&'a Command>) {
    let Verdict {
        mut hits,
        sure,
        outside,
    } = verdict(domains, query);
    let missed: Vec<&Command> = hits
        .iter()
        .take(limit)
        .map(|hit| hit.command)
        .filter(|command| left_out.contains(&command.path[0]))
        .collect();
    hits.retain(|hit| !left_out.contains(&hit.command.path[0]));
    let mut lines: Vec<String> = setup_line(domains, query, &hits).into_iter().collect();
    lines.extend(health_line(domains, query));
    let mut shown: Vec<&Command> = hits.iter().take(limit).map(|hit| hit.command).collect();
    let answered_builtin = !lines.is_empty();
    if !sure && !answered_builtin {
        let why = outside.map_or_else(String::new, |what| {
            format!(" ({what} is outside what agent-cli covers)")
        });
        let escapes: Vec<&str> = ESCAPES
            .iter()
            .filter(|(domain, _)| {
                domains.iter().any(|known| known.name == *domain) && !left_out.contains(domain)
            })
            .map(|(_, line)| *line)
            .collect();
        lines.push(format!(
            "No curated command matches {query:?}{why}; try other words, or browse: agent-cli"
        ));
        if !escapes.is_empty() {
            lines.push(format!("Escape hatches: {}", escapes.join(" \u{b7} ")));
        }
        if !shown.is_empty() {
            lines.push("(low-confidence closest matches, not answers:)".to_owned());
        }
        // A guess never leads with a change.
        shown.sort_by_key(|command| match command.effect {
            Effect::Read => 0,
            Effect::Reveal | Effect::Varies | Effect::Write => 1,
            Effect::Destructive => 2,
        });
    } else if sure && shown.is_empty() && lines.is_empty() {
        lines.push(format!(
            "No enabled command matches {query:?} (matching domains are hidden; pass --all to include them)"
        ));
    } else if sure && hits.first().is_some_and(|hit| hit.coverage < 0.5) {
        lines.push("(no command matches most of these words; closest:)".to_owned());
    }
    lines.extend(shown.into_iter().map(hit_line));
    if hits.len() > limit {
        lines.push(format!(
            "({limit} of {}; --limit N for more. Details: agent-cli <domain> <resource> <verb> --help)",
            hits.len()
        ));
    }
    (lines, missed)
}

/// Words that ask how to set a domain up. No command answers that; the
/// `config` built-in does, for the domain the query names or the rest of
/// its words find.
const SETUP_WORDS: &[&str] = &[
    "config",
    "configure",
    "configuring",
    "configuration",
    "setup",
];

fn setup_line(domains: &[Domain], query: &str, hits: &[Hit<'_>]) -> Option<String> {
    let words: Vec<String> = query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let set_up = words
        .windows(2)
        .any(|pair| pair[0] == "set" && pair[1] == "up");
    if !set_up
        && !words
            .iter()
            .any(|word| SETUP_WORDS.contains(&word.as_str()))
    {
        return None;
    }
    let rest: Vec<&str> = words
        .iter()
        .map(String::as_str)
        .filter(|word| !SETUP_WORDS.contains(word) && !["set", "up"].contains(word))
        .collect();
    let domain = rest
        .iter()
        .find_map(|word| domains.iter().find(|domain| domain.name == *word))
        .map(|domain| domain.name)
        .or_else(|| {
            hits.first()
                .filter(|_| !rest.is_empty())
                .map(|hit| hit.command.path[0])
        })
        .unwrap_or("DOMAIN");
    Some(format!(
        "agent-cli config example {domain}  # Print the config section that sets up {domain}; then agent-cli doctor {domain}"
    ))
}

/// Words that ask whether things work: doctor's job, which no command
/// ranks for.
pub(crate) const HEALTH_WORDS: &[&str] = &["status", "health", "healthcheck", "check", "diagnose"];

/// `agent-cli doctor [DOMAIN]` when every word is a health word or a domain
/// (`status`, `sql health`), so `status of run 42` still finds its command.
pub(crate) fn doctor_for(domains: &[Domain], words: &[&str]) -> Option<String> {
    let lower: Vec<String> = words.iter().map(|word| word.to_ascii_lowercase()).collect();
    let domain = lower
        .iter()
        .find(|word| domains.iter().any(|domain| domain.name == word.as_str()));
    let healthy = |word: &String| HEALTH_WORDS.contains(&word.as_str());
    let only = lower
        .iter()
        .all(|word| healthy(word) || Some(word) == domain);
    (only && lower.iter().any(healthy)).then(|| {
        format!(
            "agent-cli doctor{}",
            domain.map(|d| format!(" {d}")).unwrap_or_default()
        )
    })
}

/// `agent-cli status [DOMAIN]` and its kin: exit 2 naming doctor.
pub(crate) fn health_question(domains: &[Domain], words: &[String]) -> Option<anyhow::Error> {
    let said: Vec<&str> = words.iter().take(2).map(String::as_str).collect();
    let doctor = doctor_for(domains, &said)?;
    let message = format!(
        "unknown domain {:?}; {doctor} checks that things work",
        said[0]
    );
    Some(crate::Failure::usage(message).hint(doctor).into())
}

fn health_line(domains: &[Domain], query: &str) -> Option<String> {
    let words: Vec<&str> = query.split_whitespace().collect();
    doctor_for(domains, &words).map(|doctor| {
        format!("{doctor}  # Live checks: config, sign-in and a connection per service")
    })
}

pub(crate) fn hit_line(command: &Command) -> String {
    let path = command.path.join(" ");
    let required = required_args(command);
    let head = format!("agent-cli {path} {required}");
    format!(
        "{}  # {}{}",
        head.trim_end(),
        command.summary,
        command.effect.tag()
    )
}
