//! What a scope lets a change do: run (`allow`), wait for a person
//! (`confirm`), or never (`read_only`).
//!
//! An agent can pass `--yes`, so `--yes` cannot stand for a person's consent.
//! `confirm` asks for `--confirm-prod`, which an agent is told to pass only
//! after asking; `read_only` refuses even that. Both come from the config
//! file alone: no variable sets them, since a variable is what an agent can
//! set.

use serde::Deserialize;

use crate::error::Failure;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    /// Changes run; a destructive one still needs `--yes`.
    Allow,
    /// Every change prints its plan and stops until `--confirm-prod`.
    Confirm,
    /// Every change is refused; reads and reveals run.
    ReadOnly,
}

impl Policy {
    /// `policy = "…"` as written in the config.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Confirm => "confirm",
            Self::ReadOnly => "read_only",
        }
    }

    /// One entry's policy from its two keys: `policy`, and `read_only`, which
    /// stays as the older spelling (`true` is `read_only`, `false` lifts it
    /// to `allow`). Keys that disagree are exit 3 naming `whose` entry.
    pub fn entry(
        whose: &str,
        policy: Option<Policy>,
        read_only: Option<bool>,
    ) -> Result<Option<Policy>, Failure> {
        match (policy, read_only) {
            (None, None) => Ok(None),
            (None, Some(true)) => Ok(Some(Self::ReadOnly)),
            (None, Some(false)) => Ok(Some(Self::Allow)),
            (Some(policy), None) => Ok(Some(policy)),
            (Some(Self::ReadOnly), Some(true)) => Ok(Some(Self::ReadOnly)),
            (Some(policy @ (Self::Allow | Self::Confirm)), Some(false)) => Ok(Some(policy)),
            (Some(policy), Some(read_only)) => Err(Failure::setup(format!(
                "{whose} sets policy = \"{}\" and read_only = {read_only}, which disagree",
                policy.word()
            ))
            .hint("keep one: policy = \"allow\", \"confirm\" or \"read_only\"")),
        }
    }

    /// `policy` as a config value; anything else is `None`.
    pub(crate) fn parse(word: &str) -> Option<Self> {
        match word {
            "allow" => Some(Self::Allow),
            "confirm" => Some(Self::Confirm),
            "read_only" => Some(Self::ReadOnly),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Policy;

    #[test]
    fn read_only_is_the_older_spelling_of_a_policy_and_keys_that_disagree_are_refused() {
        let entry =
            |policy, read_only| Policy::entry("[[sql.connection]] \"prod\"", policy, read_only);
        assert_eq!(entry(None, None).unwrap(), None);
        assert_eq!(entry(None, Some(true)).unwrap(), Some(Policy::ReadOnly));
        assert_eq!(entry(None, Some(false)).unwrap(), Some(Policy::Allow));
        assert_eq!(
            entry(Some(Policy::Confirm), Some(false)).unwrap(),
            Some(Policy::Confirm)
        );
        assert_eq!(
            entry(Some(Policy::ReadOnly), Some(true)).unwrap(),
            Some(Policy::ReadOnly)
        );
        let refused = entry(Some(Policy::Confirm), Some(true)).unwrap_err();
        assert!(
            refused
                .message
                .contains("policy = \"confirm\" and read_only = true")
        );
        assert!(entry(Some(Policy::ReadOnly), Some(false)).is_err());
        assert_eq!(Policy::parse("confirm"), Some(Policy::Confirm));
        assert_eq!(Policy::parse("yes"), None);
    }

    fn policy_of(config: &str, domain: &'static str) -> Policy {
        let setup =
            crate::Setup::fake(crate::testing::FakeTransport::default()).with_config(config);
        let mut ctx = crate::Ctx::new(crate::Globals::default(), setup, "agent-cli");
        ctx.command = Some([domain, "secret", "set"]);
        ctx.policy().unwrap()
    }

    #[test]
    fn a_domain_section_overrides_the_azure_section_it_shares_and_an_entry_overrides_both() {
        let azure = "[azure]\npolicy = \"read_only\"\n";
        assert_eq!(policy_of(azure, "kv"), Policy::ReadOnly);
        assert_eq!(policy_of(azure, "acr"), Policy::ReadOnly);
        let kv = format!("{azure}\n[kv]\npolicy = \"confirm\"\n");
        assert_eq!(policy_of(&kv, "kv"), Policy::Confirm);
        assert_eq!(policy_of(&kv, "acr"), Policy::ReadOnly);
        assert_eq!(policy_of("", "kv"), Policy::Allow);

        let setup = crate::Setup::fake(crate::testing::FakeTransport::default()).with_config(&kv);
        let mut ctx = crate::Ctx::new(crate::Globals::default(), setup, "agent-cli");
        ctx.command = Some(["kv", "secret", "set"]);
        ctx.enter_scope("kv vault", "kv-contoso-dev", Some(Policy::Allow));
        assert_eq!(ctx.policy().unwrap(), Policy::Allow);
        assert!(!ctx.read_only().unwrap());
    }
}
