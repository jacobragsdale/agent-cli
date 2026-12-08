//! Log Analytics' query API: a table's columns and rows read into one JSON
//! object per row, and its refusals told in the service's innermost words
//! (the top level only says the request was bad).

pub(crate) mod run;

use serde_json::{Map, Value};

use crate::client::text;

/// The first table's rows as objects keyed by column. A `dynamic` column
/// comes as JSON text, and is read back into JSON.
pub(crate) fn objects(answer: &Value) -> Vec<Value> {
    let table = &answer["tables"][0];
    let columns: Vec<(String, String)> = table["columns"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|column| {
            (
                text(&column["name"]).unwrap_or_default(),
                text(&column["type"]).unwrap_or_default(),
            )
        })
        .collect();
    table["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            let cells = row.as_array().map_or(&[][..], Vec::as_slice);
            let object: Map<String, Value> = columns
                .iter()
                .zip(cells)
                .map(|((name, kind), cell)| {
                    let cell = match cell {
                        Value::String(raw) if kind == "dynamic" => {
                            serde_json::from_str(raw).unwrap_or_else(|_| cell.clone())
                        }
                        _ => cell.clone(),
                    };
                    (name.clone(), cell)
                })
                .collect();
            Value::Object(object)
        })
        .collect()
}

/// What a refusal says, innermost first: `Query could not be parsed at …`,
/// then the level above, as far as they go.
pub(crate) fn said(body: &str) -> String {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let mut level = &parsed["error"];
    let mut words = Vec::new();
    while level.is_object() {
        if let Some(message) = text(&level["message"]) {
            words.push(message);
        }
        level = &level["innererror"];
    }
    if words.is_empty() {
        return agent_cli_core::failure_message(body);
    }
    words.reverse();
    words.join(" \u{2014} ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn columns_and_rows_become_objects_and_dynamic_text_becomes_json() {
        let answer = json!({"tables": [{"name": "PrimaryResult",
            "columns": [{"name": "TimeGenerated", "type": "datetime"}, {"name": "LogMessage", "type": "dynamic"},
                {"name": "PodName", "type": "string"}],
            "rows": [["2026-09-29T02:14:07.5Z", "{\"level\":\"error\"}", "worker-0"]]}]});
        assert_eq!(
            objects(&answer),
            [
                json!({"TimeGenerated": "2026-09-29T02:14:07.5Z", "LogMessage": {"level": "error"}, "PodName": "worker-0"})
            ]
        );
        assert!(objects(&json!({"tables": []})).is_empty());
    }

    #[test]
    fn a_refusal_is_told_innermost_first() {
        let body = r#"{"error":{"message":"The request had some invalid properties","code":"BadArgumentError",
            "innererror":{"code":"SyntaxError","message":"A recognition error occurred in the query.",
            "innererror":{"code":"SYN0002","message":"Query could not be parsed at 'whre' on line [1,16]"}}}}"#;
        assert!(
            said(body).starts_with("Query could not be parsed at 'whre'"),
            "{}",
            said(body)
        );
        assert_eq!(said(r#"{"message":"nope"}"#), "nope");
    }
}
