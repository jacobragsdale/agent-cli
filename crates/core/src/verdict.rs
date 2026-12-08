//! Whether search's answer is one: a query naming a task no command does
//! is told so, with the escape hatches, before any guess.

use crate::registry::Domain;
use crate::search::{Hit, rank, rank_words};
use crate::words::{split_words, terms};

/// Tasks no command does, by the product or the action that names them: a
/// query holding one is answered "no curated command" and the escape
/// hatches, never a confident guess. A one-word entry must be a word no
/// command knows, which [`outside_problems`] checks; a new domain that
/// covers one deletes it here.
pub(crate) const OUTSIDE: &[&str] = &[
    "ansible",
    "aws",
    "bigquery",
    "bitbucket",
    "cassandra",
    "cosmosdb",
    "dynamodb",
    "elasticsearch",
    "eventhub",
    "gcp",
    "github",
    "gitlab",
    "grafana",
    "jenkins",
    "kafka",
    "lambda",
    "mongodb",
    "pagerduty",
    "prometheus",
    "pulumi",
    "rabbitmq",
    "redshift",
    "s3",
    "sentry",
    "servicebus",
    "slack",
    "snowflake",
    "splunk",
    "systemd",
    "terraform",
    "docker compose",
    "git rebase",
    "helm release",
    "port forward",
    "send email",
    "service bus",
    "ssh into",
];

/// Where an agent goes when no command fits: the guarded commands that run
/// anything of their kind, under the scope's policy.
pub(crate) const ESCAPES: &[(&str, &str)] = &[
    (
        "k8s",
        "agent-cli k8s kubectl run -- ARGS (any kubectl command)",
    ),
    (
        "arm",
        "agent-cli arm rest run METHOD ID (any Azure REST call)",
    ),
    ("http", "agent-cli http request get URL (any URL)"),
];

/// What search makes of a query: the hits, and whether the first is an
/// answer (`sure`) or only the nearest thing to a task agent-cli does not
/// do (`outside` names the product when that is why).
pub(crate) struct Verdict<'a> {
    pub hits: Vec<Hit<'a>>,
    pub sure: bool,
    pub outside: Option<&'static str>,
}

/// Not sure when nothing matched, when the query names a task in
/// [`OUTSIDE`], or when the best hit matched under half the words naming a
/// thing and some such word is unknown to every command.
pub(crate) fn verdict<'a>(domains: &'a [Domain], query: &str) -> Verdict<'a> {
    let (hits, unknown) = rank_words(domains, query);
    // As typed and without stop words, so both "ssh into" and "send email"
    // find "send an email".
    let said = [split_words(query), terms(query)];
    let outside = OUTSIDE.iter().copied().find(|entry| {
        let entry = split_words(entry);
        said.iter().any(|words| {
            words
                .windows(entry.len())
                .any(|window| window == entry.as_slice())
        })
    });
    let weak = hits
        .first()
        .is_none_or(|hit| hit.content < 0.5 && !unknown.is_empty());
    Verdict {
        sure: outside.is_none() && !weak,
        hits,
        outside,
    }
}

/// One line per [`OUTSIDE`] word that some command knows after all.
pub(crate) fn outside_problems(domains: &[Domain]) -> Vec<String> {
    OUTSIDE
        .iter()
        .filter(|entry| !entry.contains(' '))
        .filter(|word| !rank(domains, word).is_empty())
        .map(|word| {
            format!("{word:?} is in search's OUTSIDE, but a command knows it; drop it there")
        })
        .collect()
}
