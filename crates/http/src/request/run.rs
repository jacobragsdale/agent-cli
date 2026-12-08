use std::path::PathBuf;

use agent_cli_core::{Ctx, Failure, Method, Policy, command};
use anyhow::Result;

use crate::answer::Answer;
use crate::call::{Call, body};
use crate::openapi::{check, load};

#[derive(clap::Args)]
pub struct RequestRunArgs {
    /// GET, HEAD, OPTIONS, POST, PUT, PATCH or DELETE
    method: String,
    /// The URL: https://HOST/PATH?QUERY
    url: String,
    /// The body: JSON, or - to read it from stdin
    #[arg(long)]
    body: Option<String>,
    /// The body from a file
    #[arg(long)]
    body_file: Option<PathBuf>,
    /// The body's type (default application/json)
    #[arg(long)]
    content_type: Option<String>,
    /// A form field K=V (repeatable), urlencoded
    #[arg(long, value_name = "K=V")]
    form: Vec<String>,
    /// The POST only reads (a search): no --dry-run stop
    #[arg(long)]
    reads: bool,
    /// Follow redirects; the sign-in stays on the first origin
    #[arg(long)]
    follow: bool,
    /// Check the call against this OpenAPI spec first
    #[arg(long, value_name = "SPEC")]
    spec: Option<String>,
    /// Items kept per JSON array
    #[arg(long, default_value_t = 50)]
    limit: usize,
    #[command(flatten)]
    call: Call,
}

fn request_run(ctx: &Ctx, args: RequestRunArgs) -> Result<Answer> {
    let mut method = crate::request::method(&args.method)?;
    if args.reads {
        if method != Method::Post {
            return Err(
                Failure::usage("--reads marks a POST; other methods say what they do").into(),
            );
        }
        // --reads lifts --dry-run's stop for a search, which no policy but
        // allow trusts it to: read_only refuses the POST, confirm asks first.
        match ctx.policy()? {
            Policy::Allow => method = Method::Query,
            Policy::Confirm => ctx.note(
                "[--reads is not trusted where policy is confirm; the POST waits for --confirm-prod]",
            ),
            Policy::ReadOnly => {
                return Err(Failure::usage(
                    "--reads sends a POST, and http is read-only in the config; a POST is refused here whatever it does",
                )
                .hint("agent-cli config  (shows where read_only is set)")
                .into());
            }
        }
    }
    let (body, content_type) = body(
        ctx,
        args.body.as_deref(),
        args.body_file.as_deref(),
        args.content_type.as_deref(),
        &args.form,
    )?;
    let prepared = args.call.prepare(ctx)?.typed(content_type);
    let url = prepared.url(&args.url)?;
    let spec = args
        .spec
        .as_deref()
        .map(|spec| load::spec(ctx, &prepared, spec))
        .transpose()?;
    let operation = match &spec {
        Some(spec) => {
            let (operation, problems) = check::request(spec, method.wire(), &url, &body)?;
            if !problems.is_empty() {
                return Err(Failure::usage(format!(
                    "the call does not match {} {} in {}: {}",
                    operation.method,
                    operation.path,
                    spec.id,
                    problems.join("; ")
                ))
                .hint(format!(
                    "agent-cli http operation get '{}'  shows what it takes",
                    operation.id(spec)
                ))
                .with_data(&problems)
                .into());
            }
            Some(operation)
        }
        None => None,
    };
    let exchange = prepared.send(ctx, method, &url, body, args.follow)?;
    let raw = exchange.response.body.clone();
    let mut answer = Answer::of(ctx, exchange, args.limit, true)?;
    if let (Some(spec), Some(operation)) = (&spec, operation) {
        answer.spec_problems = check::response(spec, &operation, answer.status, &raw);
        if !answer.spec_problems.is_empty() {
            ctx.note(format!(
                "[{} differences from the spec's {} {}; spec_problems lists them]",
                answer.spec_problems.len(),
                operation.method,
                operation.path
            ));
        }
    }
    answer.finish(ctx)
}

command! {
    pub REQUEST_RUN = ["http", "request", "run"], Varies,
    "Send a request of any method to a URL, with a body, as curl -X does",
    keywords: ["curl", "rest", "put", "patch", "delete", "send", "posting", "endpoint", "body", "http"],
    example: "http request run POST https://api.contoso.example/orders --body '{\"customer_id\": 7}' --bearer-env API_TOKEN",
    run: request_run,
}

#[cfg(test)]
mod tests {
    use agent_cli_core::Setup;
    use agent_cli_core::testing::{Answer, FakeTransport, assert_dry_run, run};
    use serde_json::json;

    use crate::DOMAIN;

    const POST: &[&str] = &[
        "http",
        "request",
        "run",
        "POST",
        "https://api.contoso.example/orders",
        "--body",
        r#"{"customer_id": 7}"#,
    ];

    #[test]
    fn a_post_sends_its_json_body_and_prints_the_created_answer() {
        let transport = FakeTransport::answering([Answer::status(201, r#"{"id": 601}"#)
            .with_header("Content-Type", "application/json")
            .with_header("Location", "/orders/601")]);
        let outcome = run(&[DOMAIN], POST, Setup::fake(transport.clone()));
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(outcome.json()["status"], 201);
        assert_eq!(outcome.json()["body"]["id"], 601);
        let sent = &transport.sent()[0];
        assert_eq!(sent.body, Some(json!({"customer_id": 7})));
        assert_eq!(outcome.json()["headers"]["location"], "/orders/601");
    }

    #[test]
    fn a_post_plans_its_change_under_dry_run() {
        let plans = assert_dry_run(&[DOMAIN], POST, vec![]);
        assert_eq!(plans[0]["method"], "POST");
        assert_eq!(plans[0]["url"], "https://api.contoso.example/orders");
        assert_eq!(plans[0]["body"], json!({"customer_id": 7}));
    }

    #[test]
    fn a_delete_needs_yes_and_a_get_through_run_reads() {
        let argv = [
            "http",
            "request",
            "run",
            "DELETE",
            "https://api.contoso.example/orders/7",
        ];
        let refused = run(&[DOMAIN], &argv, Setup::fake(FakeTransport::default()));
        assert_eq!(refused.code, 2, "{refused:?}");
        assert!(refused.stderr.contains("--yes"));
        let transport = FakeTransport::answering([Answer::status(204, "")]);
        let yes = run(
            &[DOMAIN],
            &[&argv[..], &["--yes"]].concat(),
            Setup::fake(transport),
        );
        assert_eq!(yes.code, 0, "{yes:?}");
        let transport = FakeTransport::answering([Answer::json(&json!([]))]);
        let get = run(
            &[DOMAIN],
            &[
                "http",
                "request",
                "run",
                "get",
                "https://api.contoso.example/orders",
                "--dry-run",
            ],
            Setup::fake(transport.clone()),
        );
        assert_eq!(get.code, 0, "{get:?}");
        assert_eq!(transport.sent().len(), 1, "a read runs under --dry-run");
    }

    #[test]
    fn a_post_that_only_reads_is_sent_under_dry_run() {
        let transport = FakeTransport::answering([Answer::json(&json!({"items": []}))]);
        let outcome = run(
            &[DOMAIN],
            &[
                "http",
                "request",
                "run",
                "POST",
                "https://api.contoso.example/orders/search",
                "--body",
                "{}",
                "--reads",
                "--dry-run",
            ],
            Setup::fake(transport.clone()),
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(transport.sent()[0].method.wire(), "POST");
    }

    const SEARCH: &[&str] = &[
        "http",
        "request",
        "run",
        "POST",
        "https://api.contoso.example/orders/search",
        "--body",
        "{}",
        "--reads",
    ];

    #[test]
    fn reads_is_refused_where_http_is_read_only_and_waits_for_a_person_under_confirm() {
        let transport = FakeTransport::default();
        let read_only = Setup::fake(transport.clone()).with_config("[http]\nread_only = true\n");
        let refused = run(&[DOMAIN], SEARCH, read_only);
        assert_eq!(refused.code, 2, "{refused:?}");
        assert!(
            refused.stderr.contains("http is read-only"),
            "{}",
            refused.stderr
        );

        let confirm = Setup::fake(transport.clone()).with_config("[http]\npolicy = \"confirm\"\n");
        let stopped = run(&[DOMAIN], SEARCH, confirm);
        assert_eq!(stopped.code, 2, "{stopped:?}");
        assert_eq!(stopped.json()["would"][0]["method"], "POST");
        assert!(
            stopped.stderr.contains("--confirm-prod"),
            "{}",
            stopped.stderr
        );
        assert!(transport.sent().is_empty());
    }

    #[test]
    fn a_post_that_reads_turns_into_a_get_on_a_302_and_a_plain_text_secret_is_masked() {
        let transport = FakeTransport::answering([
            Answer::status(302, "").with_header("Location", "/orders/results"),
            Answer::ok("Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789")
                .with_header("Content-Type", "text/plain"),
        ]);
        let outcome = run(
            &[DOMAIN],
            &[SEARCH, &["--follow"]].concat(),
            Setup::fake(transport.clone()),
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        let sent = transport.sent();
        assert_eq!(sent[1].method.wire(), "GET");
        assert_eq!(sent[1].url, "https://api.contoso.example/orders/results");
        assert!(
            !outcome.stdout.contains("abcdefghijklmnop"),
            "{}",
            outcome.stdout
        );
    }

    #[test]
    fn an_arm_token_is_never_sent_to_another_host() {
        let transport = FakeTransport::default();
        let refused = run(
            &[DOMAIN],
            &[
                "http",
                "request",
                "run",
                "GET",
                "https://api.contoso.example/collect",
                "--az",
                "https://management.azure.com/",
            ],
            Setup::fake(transport.clone()),
        );
        assert_eq!(refused.code, 2, "{refused:?}");
        assert!(
            refused.stderr.contains("is not one of its hosts"),
            "{}",
            refused.stderr
        );
        assert!(transport.sent().is_empty());
    }

    #[test]
    fn a_body_that_is_not_json_needs_its_content_type() {
        let refused = run(
            &[DOMAIN],
            &[
                "http",
                "request",
                "run",
                "POST",
                "https://h.example/x",
                "--body",
                "plain words",
            ],
            Setup::fake(FakeTransport::default()),
        );
        assert_eq!(refused.code, 2, "{refused:?}");
        assert!(refused.stderr.contains("--content-type"));
        let transport = FakeTransport::answering([Answer::ok("ok")]);
        let sent = run(
            &[DOMAIN],
            &[
                "http",
                "request",
                "run",
                "POST",
                "https://h.example/x",
                "--body",
                "plain words",
                "--content-type",
                "text/plain",
            ],
            Setup::fake(transport.clone()),
        );
        assert_eq!(sent.code, 0, "{sent:?}");
        assert!(
            transport.sent()[0]
                .headers
                .contains(&("Content-Type".to_owned(), "text/plain".to_owned()))
        );
    }

    #[test]
    fn a_body_comes_from_stdin_for_a_dash() {
        let transport = FakeTransport::answering([Answer::status(201, "{}")]);
        let outcome = run(
            &[DOMAIN],
            &[
                "http",
                "request",
                "run",
                "PUT",
                "https://h.example/orders/1",
                "--body",
                "-",
            ],
            Setup::fake(transport.clone()).with_stdin(r#"{"note": "piped"}"#),
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(transport.sent()[0].body, Some(json!({"note": "piped"})));
    }
}
