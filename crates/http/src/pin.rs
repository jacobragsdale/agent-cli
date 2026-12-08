//! Where an `--az` token may go. A token for Azure Resource Manager or Key
//! Vault opens every subscription or vault the az login reaches, so a call
//! that names one of Azure's own audiences is held to that service's hosts;
//! a token for an app's own `api://APP-ID` only that app accepts, and goes
//! where the call says.

use agent_cli_core::{Failure, host_under};

/// Azure's audiences, as `--az` takes them (no trailing slash or `/.default`),
/// and the hosts each one's token may be sent to: a leading dot needs a name
/// under it.
const AUDIENCES: &[(&str, &[&str])] = &[
    ("https://management.azure.com", &["management.azure.com"]),
    (
        "https://management.core.windows.net",
        &["management.azure.com"],
    ),
    (
        "797f4846-ba00-4fd7-ba43-dac1f8f63013",
        &["management.azure.com"],
    ),
    ("https://vault.azure.net", &[".vault.azure.net"]),
    (
        "cfa8b339-82a2-471a-a3c9-0fc0be7a4093",
        &[".vault.azure.net"],
    ),
    ("https://graph.microsoft.com", &["graph.microsoft.com"]),
    (
        "00000003-0000-0000-c000-000000000000",
        &["graph.microsoft.com"],
    ),
    (
        "https://storage.azure.com",
        &[
            ".blob.core.windows.net",
            ".dfs.core.windows.net",
            ".file.core.windows.net",
            ".queue.core.windows.net",
            ".table.core.windows.net",
        ],
    ),
    (
        "e406a681-f3d4-42a8-90b6-c2b029497af1",
        &[
            ".blob.core.windows.net",
            ".dfs.core.windows.net",
            ".file.core.windows.net",
            ".queue.core.windows.net",
            ".table.core.windows.net",
        ],
    ),
    ("https://containerregistry.azure.net", &[".azurecr.io"]),
    ("https://search.azure.com", &[".search.windows.net"]),
    ("https://api.loganalytics.io", &["api.loganalytics.io"]),
    (
        "ca7f3f0b-7d91-482c-8e09-c5d840d0eac5",
        &["api.loganalytics.io"],
    ),
    ("https://monitor.azure.com", &[".monitor.azure.com"]),
    ("https://servicebus.azure.net", &[".servicebus.windows.net"]),
    ("https://eventhubs.azure.net", &[".servicebus.windows.net"]),
    ("https://database.windows.net", &[".database.windows.net"]),
    (
        "022907d3-0f1b-48f7-badc-1ba6abab6d66",
        &[".database.windows.net"],
    ),
    (
        "https://ossrdbms-aad.database.windows.net",
        &[".postgres.database.azure.com"],
    ),
    (
        "https://redis.azure.com",
        &[".redis.cache.windows.net", ".redis.azure.net"],
    ),
    (
        "https://cognitiveservices.azure.com",
        &[".cognitiveservices.azure.com", ".openai.azure.com"],
    ),
    (
        "499b84ac-1321-427f-aa17-267ca6975798",
        &["dev.azure.com", ".visualstudio.com"],
    ),
];

/// Strips whitespace, trailing `/` and any trailing `/.default` scope so
/// pinning and token minting see the same audience.
pub(crate) fn normalize(resource: &str) -> String {
    let trimmed = resource.trim().trim_end_matches('/');
    let without_default = if trimmed.len() >= "/.default".len()
        && trimmed[trimmed.len() - "/.default".len()..].eq_ignore_ascii_case("/.default")
    {
        &trimmed[..trimmed.len() - "/.default".len()]
    } else {
        trimmed
    };
    without_default.trim_end_matches('/').to_owned()
}

/// Refuses a call that would carry a token for one of Azure's audiences to
/// a host outside that service, before the token is minted.
pub(crate) fn check(resource: &str, url: &str) -> Result<(), Failure> {
    let wanted = normalize(resource).to_ascii_lowercase();
    let Some((audience, hosts)) = AUDIENCES
        .iter()
        .find(|(audience, _)| audience.eq_ignore_ascii_case(&wanted))
    else {
        return Ok(());
    };
    if hosts.iter().any(|suffix| host_under(url, suffix)) {
        return Ok(());
    }
    Err(Failure::usage(format!(
        "--az {audience} mints a token for that Azure service, and {url} is not one of its hosts ({})",
        hosts.join(", ")
    ))
    .hint("send it to the service's own https URL, or use --bearer-env for another host"))
}

#[cfg(test)]
mod tests {
    use super::{check, normalize};

    #[test]
    fn a_token_for_an_azure_service_goes_only_to_its_hosts_and_an_app_token_anywhere() {
        let arm = "https://management.azure.com/";
        assert!(
            check(
                arm,
                "https://management.azure.com/subscriptions?api-version=2022-12-01"
            )
            .is_ok()
        );
        assert!(check(arm, "https://api.contoso.example/collect").is_err());
        assert!(
            check(
                "https://management.azure.com/.default",
                "https://api.contoso.example/collect"
            )
            .is_err()
        );
        assert!(
            check(
                "https://vault.azure.net/.DEFAULT/",
                "https://api.contoso.example/collect"
            )
            .is_err()
        );
        assert!(
            check(
                "00000003-0000-0000-c000-000000000000/.default",
                "https://api.contoso.example/collect"
            )
            .is_err()
        );
        assert!(
            check(
                "00000003-0000-0000-c000-000000000000",
                "https://graph.microsoft.com/v1.0/me"
            )
            .is_ok()
        );
        assert_eq!(
            normalize("https://management.azure.com/.default"),
            "https://management.azure.com"
        );
        assert!(check(arm, "http://management.azure.com/subscriptions").is_err());
        assert!(check(arm, "https://management.azure.com.contoso.example/").is_err());
        let vault = "https://vault.azure.net";
        assert!(check(vault, "https://kv-contoso-dev.vault.azure.net/secrets").is_ok());
        assert!(check(vault, "https://vault.azure.net.contoso.example/").is_err());
        assert!(
            check(
                "https://storage.azure.com/",
                "https://contosodata.dfs.core.windows.net/x"
            )
            .is_ok()
        );
        assert!(
            check(
                "api://11111111-2222-3333-4444-555555555555",
                "https://api.contoso.example/"
            )
            .is_ok()
        );
    }
}
