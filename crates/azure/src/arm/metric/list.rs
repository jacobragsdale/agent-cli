//! `arm metric list`: Azure Monitor's platform metrics on any resource,
//! `metrics` for the ones named, else `metricDefinitions`, so an agent can
//! pick a name before it asks. A `--filter` on a dimension splits a metric
//! into a series per value (`LUN eq '*'`), and each series is a row.

use std::collections::BTreeMap;

use agent_cli_core::{Ctx, Failure, Request, Span, When, command, percent_encode};
use anyhow::Result;
use clap::builder::PossibleValuesParser;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::arm::resource::any;
use crate::client::{ARM, arm_only, bearer, limited, refused_with, stamp, text};
use crate::config::Azure;
use crate::net::{list, strings};

const API: &str = "2018-01-01";
const AGGREGATIONS: [&str; 5] = ["average", "minimum", "maximum", "total", "count"];

#[derive(clap::Args)]
pub struct MetricListArgs {
    /// The resource: its ARM id (k8s pvc get's disk, k8s node get's vm), portal link or name
    resource: String,
    /// A metric to read, as the list without it names it: "Composite Disk Read Operations/sec" (repeatable)
    #[arg(long)]
    metric: Vec<String>,
    /// Its resource group, for a name two groups hold
    #[arg(long)]
    group: Option<String>,
    /// From when (default 1h before --until)
    #[arg(long)]
    since: Option<When>,
    /// Until when (default now)
    #[arg(long)]
    until: Option<When>,
    /// One point per this much: 1m, 5m, 15m, 1h, 1d (default Azure's for the window)
    #[arg(long)]
    interval: Option<Span>,
    /// How a point combines the samples in it (default the metric's own)
    #[arg(long, value_parser = PossibleValuesParser::new(AGGREGATIONS))]
    aggregation: Option<String>,
    /// Split or narrow by dimension, as Azure's $filter: "LUN eq '*'", "Lun eq '0' and Tier eq 'P6'"
    #[arg(long)]
    filter: Option<String>,
    /// A custom metric namespace (the resource's own when left out); not --namespace, which names a k8s namespace
    #[arg(long)]
    metric_namespace: Option<String>,
    /// The newest points per series, or the definitions, to return
    #[arg(long, default_value_t = 50)]
    limit: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MetricRow {
    /// What --metric takes.
    metric: String,
    unit: Option<String>,
    /// Without --metric, what it can be read as, its default first.
    aggregations: Vec<String>,
    /// The series' dimension values, under --filter; without --metric, the
    /// dimensions --filter can name (each as "").
    dimensions: BTreeMap<String, String>,
    /// Oldest first, the newest --limit of them.
    points: Vec<Point>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Point {
    at: Option<String>,
    value: f64,
}

/// A span in ISO 8601, as Azure Monitor takes an interval: `PT5M`, `P1D`.
fn iso(span: Span) -> String {
    let seconds = span.0.as_secs();
    if seconds > 0 && seconds.is_multiple_of(86_400) {
        return format!("P{}D", seconds / 86_400);
    }
    let mut out = String::from("PT");
    for (count, unit) in [
        (seconds / 3600, 'H'),
        (seconds % 3600 / 60, 'M'),
        (seconds % 60, 'S'),
    ] {
        if count > 0 {
            out.push_str(&format!("{count}{unit}"));
        }
    }
    if out == "PT" {
        out.push_str("0S");
    }
    out
}

fn encoded(raw: &str) -> String {
    let mut out = String::new();
    percent_encode(raw, &mut out);
    out.replace('+', "%20")
}

fn metric_list(ctx: &Ctx, args: MetricListArgs) -> Result<Vec<MetricRow>> {
    let azure = Azure::load(ctx)?;
    let target = any(ctx, &azure, &args.resource, args.group.as_deref())?;
    let base = format!(
        "https://management.azure.com{}/providers/Microsoft.Insights",
        target.id
    );
    let get = |url: String| -> Result<Value> {
        ctx.read(Request::get(arm_only(&url)?).auth(&bearer(ctx, ARM)))
            .map_err(|error| {
                if refused_with(&error) == Some(400) && !args.metric.is_empty() {
                    return Failure::usage(format!("{error:#}"))
                        .hint(format!(
                            "the metric names: agent-cli arm metric list {}",
                            target.id
                        ))
                        .into();
                }
                error
            })?
            .json()
    };
    let namespace = args
        .metric_namespace
        .as_deref()
        .map(|namespace| format!("&metricnamespace={}", encoded(namespace)))
        .unwrap_or_default();
    if args.metric.is_empty() {
        let answer = get(format!(
            "{base}/metricDefinitions?api-version={API}{namespace}"
        ))?;
        let rows = list(&answer["value"])
            .iter()
            .map(|held| {
                let primary = text(&held["primaryAggregationType"]);
                let mut aggregations: Vec<String> = primary.iter().cloned().collect();
                for other in strings(&held["supportedAggregationTypes"]) {
                    // `None` is a raw sample, which --aggregation cannot ask for.
                    if other != "None" && !aggregations.contains(&other) {
                        aggregations.push(other);
                    }
                }
                MetricRow {
                    metric: text(&held["name"]["value"]).unwrap_or_default(),
                    unit: text(&held["unit"]),
                    aggregations,
                    dimensions: list(&held["dimensions"])
                        .iter()
                        .filter_map(|dimension| text(&dimension["value"]))
                        .map(|dimension| (dimension, String::new()))
                        .collect(),
                    points: Vec::new(),
                }
            })
            .collect();
        return Ok(limited(ctx, rows, args.limit));
    }
    let until = args.until.unwrap_or_else(When::now);
    let since = args
        .since
        .unwrap_or(When(until.0 - time::Duration::hours(1)));
    let mut url = format!(
        "{base}/metrics?api-version={API}&metricnames={}&timespan={}",
        encoded(&args.metric.join(",")),
        encoded(&format!("{}/{}", since.utc(), until.utc()))
    );
    if let Some(interval) = args.interval {
        url.push_str(&format!("&interval={}", iso(interval)));
    }
    if let Some(aggregation) = &args.aggregation {
        url.push_str(&format!("&aggregation={aggregation}"));
    }
    if let Some(filter) = &args.filter {
        url.push_str(&format!("&$filter={}", encoded(filter)));
    }
    url.push_str(&namespace);
    let answer = get(url)?;
    let wanted: Vec<&str> = args
        .aggregation
        .as_deref()
        .map_or(AGGREGATIONS.to_vec(), |one| vec![one]);
    let mut rows = Vec::new();
    for held in list(&answer["value"]) {
        let metric = text(&held["name"]["value"]).unwrap_or_default();
        // One series without --filter; one per dimension value with it.
        for series in list(&held["timeseries"]) {
            let dimensions: BTreeMap<String, String> = list(&series["metadatavalues"])
                .iter()
                .filter_map(|pair| Some((text(&pair["name"]["value"])?, text(&pair["value"])?)))
                .collect();
            let mut points: Vec<Point> = list(&series["data"])
                .iter()
                .filter_map(|point| {
                    Some(Point {
                        at: stamp(&point["timeStamp"]),
                        value: wanted.iter().find_map(|key| point[*key].as_f64())?,
                    })
                })
                .collect();
            if points.len() > args.limit {
                ctx.note(format!(
                    "[{metric}: the newest {} of {} points; --interval or --limit N]",
                    args.limit,
                    points.len()
                ));
                points.drain(..points.len() - args.limit);
            }
            rows.push(MetricRow {
                metric: metric.clone(),
                unit: text(&held["unit"]),
                aggregations: args.aggregation.iter().cloned().collect(),
                dimensions,
                points,
            });
        }
    }
    Ok(rows)
}

command! {
    pub METRIC_LIST = ["arm", "metric", "list"], Read,
    "Get Azure Monitor metric points for any Azure resource, or list its metrics",
    keywords: ["monitor", "iops", "throttled", "throttling", "cpu", "percentage", "consumed", "bandwidth", "latency", "insights", "disk", "dimension", "split"],
    example: "arm metric list pvc-7c3e9a1b-4d2f-4e8a-9b6c-1f0e2d3c4b5a --metric 'Composite Disk Write Operations/sec' --since 3h --interval 5m --fields metric,points",
    run: metric_list,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use agent_cli_core::testing::Answer;
    use serde_json::json;

    use super::*;
    use crate::testing::azure;

    const DISK: &str = "/subscriptions/00000000-0000-4000-8000-000000000001/resourceGroups/rg-contoso/providers/Microsoft.Compute/disks/disk-1";

    #[test]
    fn an_interval_is_sent_in_iso_8601() {
        let span = |seconds| Span(Duration::from_secs(seconds));
        assert_eq!(iso(span(300)), "PT5M");
        assert_eq!(iso(span(5400)), "PT1H30M");
        assert_eq!(iso(span(86_400)), "P1D");
        assert_eq!(iso(span(30)), "PT30S");
    }

    #[test]
    fn without_a_metric_the_definitions_come_with_their_default_aggregation_first() {
        let (outcome, transport) = azure(
            &[crate::ARM],
            &["arm", "metric", "list", DISK],
            vec![Answer::json(
                &json!({"value": [{"name": {"value": "Composite Disk Read Operations/sec"},
                "unit": "CountPerSecond", "primaryAggregationType": "Average",
                "supportedAggregationTypes": ["Minimum", "Average", "Maximum"]}]}),
            )],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(
            outcome.json(),
            json!([{"metric": "Composite Disk Read Operations/sec", "unit": "CountPerSecond",
                "aggregations": ["Average", "Minimum", "Maximum"]}])
        );
        assert_eq!(
            transport.sent()[0].url,
            format!(
                "https://management.azure.com{DISK}/providers/Microsoft.Insights/metricDefinitions?api-version=2018-01-01"
            )
        );
    }

    #[test]
    fn a_dimension_filter_gives_every_series_its_own_row_with_its_values() {
        let series = |lun: &str, value: f64| {
            json!({"metadatavalues": [{"name": {"value": "LUN"}, "value": lun}],
                "data": [{"timeStamp": "2026-09-29T11:00:00Z", "average": value}]})
        };
        let (outcome, transport) = azure(
            &[crate::ARM],
            &[
                "arm",
                "metric",
                "list",
                DISK,
                "--metric",
                "Data Disk IOPS Consumed Percentage",
                "--filter",
                "LUN eq '*'",
                "--metric-namespace",
                "microsoft.compute/virtualmachinescalesets",
                "--since",
                "2026-09-29T11:00:00Z",
                "--until",
                "2026-09-29T12:00:00Z",
            ],
            vec![Answer::json(
                &json!({"value": [{"name": {"value": "Data Disk IOPS Consumed Percentage"},
                "unit": "Percent", "timeseries": [series("0", 77.0), series("1", 3.5)]}]}),
            )],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        let rows = outcome.json();
        assert_eq!(rows[0]["dimensions"], json!({"LUN": "0"}), "{rows}");
        assert_eq!(rows[1]["dimensions"], json!({"LUN": "1"}));
        assert_eq!(rows[1]["points"][0]["value"], 3.5);
        assert!(
            transport.sent()[0].url.ends_with(
                "&$filter=LUN%20eq%20%27%2A%27&metricnamespace=microsoft.compute%2Fvirtualmachinescalesets"
            ),
            "{}",
            transport.sent()[0].url
        );
    }

    #[test]
    fn points_keep_the_newest_with_a_note_and_a_wrong_name_names_the_list() {
        let data: Vec<_> = (0..4)
            .map(|minute| json!({"timeStamp": format!("2026-09-29T11:0{minute}:00Z"), "maximum": f64::from(minute) * 10.0}))
            .chain([json!({"timeStamp": "2026-09-29T11:04:00Z"})])
            .collect();
        let (outcome, transport) = azure(
            &[crate::ARM],
            &[
                "arm",
                "metric",
                "list",
                DISK,
                "--metric",
                "Composite Disk Read Operations/sec",
                "--since",
                "2026-09-29T11:00:00Z",
                "--until",
                "2026-09-29T12:00:00Z",
                "--interval",
                "1m",
                "--aggregation",
                "maximum",
                "--limit",
                "2",
            ],
            vec![Answer::json(
                &json!({"value": [{"name": {"value": "Composite Disk Read Operations/sec"},
                "unit": "CountPerSecond", "timeseries": [{"data": data}]}]}),
            )],
        );
        assert_eq!(outcome.code, 0, "{outcome:?}");
        assert_eq!(
            outcome.json()[0]["points"],
            json!([{"at": "2026-09-29T11:02:00Z", "value": 20.0}, {"at": "2026-09-29T11:03:00Z", "value": 30.0}])
        );
        assert!(
            outcome.stderr.contains("the newest 2 of 4 points"),
            "{}",
            outcome.stderr
        );
        assert_eq!(
            transport.sent()[0].url,
            format!(
                "https://management.azure.com{DISK}/providers/Microsoft.Insights/metrics?api-version=2018-01-01&metricnames=Composite%20Disk%20Read%20Operations%2Fsec&timespan=2026-09-29T11%3A00%3A00Z%2F2026-09-29T12%3A00%3A00Z&interval=PT1M&aggregation=maximum"
            )
        );

        let (outcome, _) = azure(
            &[crate::ARM],
            &["arm", "metric", "list", DISK, "--metric", "IOPS"],
            vec![Answer::status(
                400,
                r#"{"code":"BadRequest","message":"Failed to find metric configuration for provider: Microsoft.Compute, resource Type: disks, metric: IOPS"}"#,
            )],
        );
        assert_eq!(outcome.code, 2, "{outcome:?}");
        assert!(
            outcome.stderr.contains("arm metric list /subscriptions/"),
            "{}",
            outcome.stderr
        );
    }
}
