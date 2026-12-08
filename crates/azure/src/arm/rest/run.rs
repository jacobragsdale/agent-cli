//! `arm rest run`: `az rest` without az, held to the plane it calls. Any
//! method on an ARM id, a resource's name or portal link, a path or a URL,
//! with the plane's token, the api-version found for it, a 202 polled to
//! its end, `nextLink` followed under `--paginate`, and secrets masked.
//! GET and HEAD read; an ARM `list*` POST reads (a key's needs `--reveal`);
//! any other POST, PUT, PATCH and DELETE go through `ctx.write`.

use std::path::PathBuf;

use agent_cli_core::{Ctx, Failure, Method, Policy, Request, command, redact_value};
use anyhow::Result;
use serde_json::Value;

use crate::arm::rest::{Class, Plane, classify, locate, next_link, settle, with_version};
use crate::arm::scrub;
use crate::client::bearer;
use crate::config::Azure;

/// Storage's data plane takes a token only from requests that name a
/// version at least this new.
const STORAGE_VERSION: &str = "2023-11-03";

#[derive(clap::Args)]
pub struct RestRunArgs {
    /// GET, HEAD, POST, PUT, PATCH or DELETE
    method: String,
    /// An ARM id, a resource's name or portal link, a path (/subscriptions/{sub}/… fills in the subscription), or an https:// URL on the plane
    target: String,
    /// Whose API: arm (ids, names, paths), graph, loganalytics, kv, storage, servicebus; a URL's host says it
    #[arg(long, value_enum)]
    plane: Option<Plane>,
    /// The api-version (default the newest stable one the provider lists; 7.4 on kv)
    #[arg(long)]
    api_version: Option<String>,
    /// The JSON body, or - to read it from stdin
    #[arg(long, allow_hyphen_values = true)]
    body: Option<String>,
    /// The JSON body from a file
    #[arg(long)]
    body_file: Option<PathBuf>,
    /// Follow nextLink until --limit items are in hand
    #[arg(long)]
    paginate: bool,
    /// The POST only reads (getEffectiveRouteTable, a query): no --dry-run stop
    #[arg(long)]
    reads: bool,
    /// The subscription {sub} stands for (default the only one in scope)
    #[arg(long)]
    subscription: Option<String>,
    /// Items kept of a list's value array
    #[arg(long, default_value_t = 50)]
    limit: usize,
}

fn method(raw: &str) -> Result<Method> {
    Ok(match raw.to_ascii_uppercase().as_str() {
        "GET" => Method::Get,
        "HEAD" => Method::Head,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "PATCH" => Method::Patch,
        "DELETE" => Method::Delete,
        _ => {
            return Err(Failure::usage(format!(
                "{raw} is not GET, HEAD, POST, PUT, PATCH or DELETE"
            ))
            .into());
        }
    })
}

fn rest_run(ctx: &Ctx, args: RestRunArgs) -> Result<Value> {
    let azure = Azure::load(ctx)?;
    let mut method = method(&args.method)?;
    ctx.usage_detail(format!("{method:?}").to_ascii_uppercase());
    let body = ctx
        .long_text(
            "body",
            args.body.as_deref(),
            args.body_file.as_deref(),
            None,
        )?
        .map(|body| {
            serde_json::from_str::<Value>(&body.text)
                .map_err(|error| Failure::usage(format!("the body is not JSON: {error}")))
        })
        .transpose()?;
    if body.is_some() && matches!(method, Method::Get | Method::Head) {
        return Err(Failure::usage(format!("a {} takes no body", method.wire())).into());
    }
    let (plane, url) = locate(
        ctx,
        &azure,
        &args.target,
        args.plane,
        args.subscription.as_deref(),
    )?;
    let url = with_version(ctx, &azure, plane, url, method, args.api_version.as_deref())?;
    let mut class = classify(method, plane, &url);
    if args.reads {
        if method != Method::Post {
            return Err(
                Failure::usage("--reads marks a POST; other methods say what they do").into(),
            );
        }
        // As http's --reads: only allow trusts a POST's word that it reads,
        // and --reads can never downgrade Reveal (listKeys) or Destructive
        // (regenerateKey, purge, restart).
        match ctx.policy()? {
            Policy::Allow => {
                if class == Class::Change(agent_cli_core::Effect::Write) {
                    class = if super::looks_revealing(&url) {
                        Class::Reveal
                    } else {
                        Class::Read
                    };
                }
            }
            Policy::Confirm => ctx.note(
                "[--reads is not trusted where policy is confirm; the POST waits for --confirm-prod]",
            ),
            Policy::ReadOnly => {
                return Err(Failure::usage(
                    "--reads sends a POST, and arm is read-only in the config; a POST is refused here whatever it does",
                )
                .hint("agent-cli config  (shows where read_only is set)")
                .into());
            }
        }
    }
    let globals = ctx.globals();
    if class == Class::Reveal && !globals.reveal && globals.output.is_none() {
        return Err(Failure::usage(format!(
            "{} {url} answers with a secret, key or credential, and whatever it prints lands in your transcript",
            method.wire()
        ))
        .hint(format!(
            "agent-cli arm rest run {} {} --reveal  (or --output FILE to save it to a 0600 file)",
            method.wire(),
            args.target.trim()
        ))
        .into());
    }
    if matches!(class, Class::Read | Class::Reveal) && method == Method::Post {
        method = Method::Query;
    }
    let mint = bearer(ctx, plane.audience());
    let mut request = Request::new(method, plane.pinned(&url)?).auth(&mint);
    if let Some(body) = body {
        request = request.json(body);
    }
    if plane == Plane::Storage {
        request = request.header("x-ms-version", STORAGE_VERSION);
    }
    let answer = match class {
        Class::Read | Class::Reveal => ctx.read(request)?,
        Class::Change(effect) => ctx.write(effect, request)?,
    };
    let answer = settle(ctx, plane, &mint, answer, method, &url)?;
    let mut value = if answer.body.trim().is_empty() {
        serde_json::json!({ "status": answer.status })
    } else {
        serde_json::from_str(&answer.body).unwrap_or_else(|_| Value::String(answer.body.clone()))
    };
    let mut next = next_link(&value);
    while args.paginate
        && value["value"]
            .as_array()
            .is_some_and(|held| held.len() <= args.limit)
        && let Some(link) = next.take()
    {
        let page = ctx
            .read(Request::get(plane.pinned(&link)?).auth(&mint))?
            .json()?;
        if let (Some(held), Some(more)) = (value["value"].as_array_mut(), page["value"].as_array())
        {
            held.extend(more.iter().cloned());
        }
        next = next_link(&page).filter(|another| another != &link);
    }
    if let Some(held) = value["value"].as_array_mut() {
        let total = held.len();
        if total > args.limit {
            held.truncate(args.limit);
            let of = if next.is_some() {
                format!("{total}+")
            } else {
                total.to_string()
            };
            ctx.note(format!("[{} of {of}; --limit N]", args.limit));
        }
    }
    if let Some(object) = value.as_object_mut() {
        object.remove("nextLink");
        object.remove("@odata.nextLink");
    }
    if next.is_some() && !args.paginate {
        ctx.note("[more on the next page; --paginate follows it]");
    }
    // A revealed answer is what was asked for; anything else is masked:
    // ARM's way, keeping secret-named references (they are the join), or
    // every secret-named field elsewhere.
    Ok(match (class == Class::Reveal || globals.reveal, plane) {
        (true, _) => value,
        (false, Plane::Arm) => scrub(value),
        (false, _) => redact_value(value),
    })
}

command! {
    pub REST_RUN = ["arm", "rest", "run"], Varies,
    "Send az rest calls to ARM, Graph, Key Vault or storage, held to their hosts",
    keywords: ["az", "rest", "raw", "listkeys", "action", "nextlink", "paginate", "escape", "scale", "azure"],
    example: "arm rest run GET /subscriptions/{sub}/providers/Microsoft.Web/sites --paginate",
    run: rest_run,
}

#[cfg(test)]
mod tests {
    use agent_cli_core::Setup;
    use agent_cli_core::testing::{Answer, FakeTransport, Outcome, assert_dry_run, run};
    use serde_json::json;

    use crate::testing::{SERIAL, azure};

    const SUB: &str = "00000000-0000-4000-8000-000000000001";
    const ONE: &str =
        "[azure]\nparallel = 1\nsubscriptions = \"00000000-0000-4000-8000-000000000001\"\n";

    fn site(tail: &str) -> String {
        format!(
            "/subscriptions/{SUB}/resourceGroups/rg-contoso/providers/Microsoft.Web/sites/app-contoso{tail}"
        )
    }

    fn provider() -> Answer {
        Answer::json(&json!({"namespace": "Microsoft.Web", "resourceTypes": [
            {"resourceType": "sites", "apiVersions": ["2024-04-01", "2023-12-01", "2024-11-01-preview"]},
            {"resourceType": "sites/config", "apiVersions": ["2024-04-01"]},
        ]}))
    }

    fn one(argv: &[&str], answers: Vec<Answer>) -> (Outcome, FakeTransport) {
        let transport = FakeTransport::answering(answers);
        let outcome = run(
            &[crate::ARM],
            argv,
            Setup::fake(transport.clone()).with_config(ONE),
        );
        (outcome, transport)
    }

    #[test]
    fn a_path_fills_in_the_subscription_and_the_providers_newest_stable_version() {
        let (outcome, transport) = one(
            &[
                "arm",
                "rest",
                "run",
                "get",
                "/subscriptions/{sub}/resourceGroups/rg-contoso/providers/Microsoft.Web/sites/app-contoso",
            ],
            vec![
                provider(),
                Answer::json(&json!({"id": site(""), "properties": {"state": "Running",
                "siteConfig": {"connectionString": "Server=db;Password=hunter2-fixture;"}}})),
            ],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(outcome.json()["properties"]["state"], "Running");
        assert!(
            !outcome.stdout.contains("hunter2-fixture"),
            "{}",
            outcome.stdout
        );
        let sent = transport.sent();
        assert_eq!(
            sent[1].url,
            format!(
                "https://management.azure.com{}?api-version=2024-04-01",
                site("")
            )
        );
        assert_eq!(
            sent[1].authorization.as_deref(),
            Some("Bearer token@https://management.azure.com/")
        );
    }

    #[test]
    fn a_post_that_answers_with_secrets_needs_reveal_then_reads_without_a_dry_run_stop() {
        let argv = [
            "arm",
            "rest",
            "run",
            "POST",
            &site("/config/appsettings/list"),
        ];
        let (outcome, transport) = one(&argv, vec![provider()]);
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(outcome.stderr.contains("--reveal"), "{}", outcome.stderr);
        assert_eq!(transport.sent().len(), 1, "only the api-version lookup");

        let settings = json!({"properties": {"DB_PASSWORD": "s3cret-fixture"}});
        let (outcome, transport) = one(
            &[&argv[..], &["--reveal", "--dry-run"]].concat(),
            vec![provider(), Answer::json(&settings)],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(outcome.json(), settings);
        let sent = transport.sent();
        assert_eq!(sent[1].method.wire(), "POST");
        assert!(sent[1].method.is_read(), "a list action is a read");
        assert!(
            sent[1]
                .url
                .ends_with("/config/appsettings/list?api-version=2024-04-01")
        );
    }

    #[test]
    fn a_put_plans_its_change_and_a_delete_needs_yes() {
        let plans = assert_dry_run(
            &[crate::ARM],
            &[
                "arm",
                "rest",
                "run",
                "PUT",
                &site(""),
                "--api-version",
                "2024-04-01",
                "--body",
                r#"{"tags": {"env": "prod"}}"#,
            ],
            vec![],
        );
        assert_eq!(plans[0]["method"], "PUT");
        assert_eq!(plans[0]["body"], json!({"tags": {"env": "prod"}}));

        let (outcome, transport) = azure(
            &[crate::ARM],
            &[
                "arm",
                "rest",
                "run",
                "DELETE",
                &site(""),
                "--api-version",
                "2024-04-01",
            ],
            vec![],
        );
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(outcome.stderr.contains("--yes"), "{}", outcome.stderr);
        assert!(transport.sent().is_empty());
    }

    #[test]
    fn a_202_is_polled_at_its_async_operation_then_the_resource_is_read() {
        let operation = format!(
            "https://management.azure.com/subscriptions/{SUB}/providers/Microsoft.Web/locations/westeurope/operations/op-1?api-version=2024-04-01"
        );
        let url = format!(
            "https://management.azure.com{}?api-version=2024-04-01",
            site("")
        );
        let (outcome, transport) = azure(
            &[crate::ARM],
            &["arm", "rest", "run", "PATCH", &url, "--body", "{}"],
            vec![
                Answer::status(202, "")
                    .with_header("Azure-AsyncOperation", &operation)
                    .with_header("Retry-After", "1"),
                Answer::json(&json!({"status": "InProgress"})).with_header("Retry-After", "1"),
                Answer::json(&json!({"status": "Succeeded"})),
                Answer::json(&json!({"id": site(""), "properties": {"state": "Running"}})),
            ],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(outcome.json()["properties"]["state"], "Running");
        let sent = transport.sent();
        assert_eq!(sent[1].url, operation);
        assert_eq!(sent[3].url, url);
    }

    #[test]
    fn next_links_are_followed_to_the_limit_and_one_off_the_plane_gets_no_token() {
        let url = "https://graph.microsoft.com/v1.0/applications?$select=id";
        let page = |ids: &[&str], next: Option<&str>| {
            Answer::json(
                &json!({"value": ids.iter().map(|id| json!({"id": id})).collect::<Vec<_>>(),
                "@odata.nextLink": next}),
            )
        };
        let (outcome, transport) = azure(
            &[crate::ARM],
            &[
                "arm",
                "rest",
                "run",
                "GET",
                url,
                "--paginate",
                "--limit",
                "3",
            ],
            vec![
                page(
                    &["a", "b"],
                    Some("https://graph.microsoft.com/v1.0/applications?$skiptoken=2"),
                ),
                page(
                    &["c", "d"],
                    Some("https://graph.microsoft.com/v1.0/applications?$skiptoken=3"),
                ),
            ],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(
            outcome.json()["value"],
            json!([{"id": "a"}, {"id": "b"}, {"id": "c"}])
        );
        assert!(
            outcome.stderr.contains("[3 of 4+; --limit N]"),
            "{}",
            outcome.stderr
        );
        assert_eq!(
            transport.sent()[0].authorization.as_deref(),
            Some("Bearer token@https://graph.microsoft.com/")
        );

        let (outcome, transport) = azure(
            &[crate::ARM],
            &["arm", "rest", "run", "GET", url, "--paginate"],
            vec![page(
                &["a"],
                Some("https://graph.contoso.example/v1.0/applications?$skiptoken=2"),
            )],
        );
        assert_eq!(outcome.code, 1, "{outcome:?}");
        assert_eq!(transport.sent().len(), 1);
    }

    #[test]
    fn a_url_off_the_chosen_plane_or_on_no_plane_is_refused_before_anything_goes() {
        for argv in [
            vec![
                "arm",
                "rest",
                "run",
                "GET",
                "https://kv-contoso.vault.azure.net/secrets",
                "--plane",
                "arm",
            ],
            vec![
                "arm",
                "rest",
                "run",
                "GET",
                "https://api.contoso.example/orders",
            ],
            vec![
                "arm",
                "rest",
                "run",
                "GET",
                "/secrets/db-password",
                "--plane",
                "kv",
            ],
            vec!["arm", "rest", "run", "TRACE", "/subscriptions"],
        ] {
            let (outcome, transport) = azure(&[crate::ARM], &argv, vec![]);
            assert_eq!(outcome.code, 2, "{argv:?}: {outcome:?}");
            assert!(transport.sent().is_empty(), "{argv:?}");
        }
        let transport = FakeTransport::answering([Answer::json(&json!({"value": []}))]);
        let outcome = run(
            &[crate::ARM],
            &[
                "arm",
                "rest",
                "run",
                "GET",
                "https://kv-contoso.vault.azure.net/secrets",
            ],
            Setup::fake(transport.clone()).with_config(SERIAL),
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        let sent = transport.sent();
        assert_eq!(
            sent[0].url,
            "https://kv-contoso.vault.azure.net/secrets?api-version=7.4"
        );
        assert_eq!(
            sent[0].authorization.as_deref(),
            Some("Bearer token@https://vault.azure.net")
        );

        // Reading a Key Vault secret's value requires --reveal.
        let (outcome, transport) = azure(
            &[crate::ARM],
            &[
                "arm",
                "rest",
                "run",
                "GET",
                "https://kv-contoso.vault.azure.net/secrets/db-password",
            ],
            vec![],
        );
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(outcome.stderr.contains("--reveal"), "{}", outcome.stderr);
        assert!(transport.sent().is_empty());

        // --reads can never downgrade Reveal (listKeys) or Destructive (regenerateKey).
        for argv in [
            vec![
                "arm",
                "rest",
                "run",
                "POST",
                &format!(
                    "/subscriptions/{SUB}/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/s/listKeys/"
                ),
                "--api-version",
                "2023-05-01",
                "--reads",
            ],
            vec![
                "arm",
                "rest",
                "run",
                "POST",
                &format!(
                    "/subscriptions/{SUB}/resourceGroups/rg/providers/Microsoft.Storage/storageAccounts/s/regenerateKey"
                ),
                "--api-version",
                "2023-05-01",
                "--reads",
            ],
        ] {
            let (outcome, transport) = azure(&[crate::ARM], &argv, vec![]);
            assert_eq!(outcome.code, 2, "{argv:?}: {outcome:?}");
            assert!(transport.sent().is_empty(), "{argv:?}");
        }
    }
}
