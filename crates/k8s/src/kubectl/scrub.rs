//! What `k8s kubectl run` takes out of kubectl's answer before it prints:
//! a Secret's values (unless `--reveal`) and `managedFields` (unless
//! `--full`), from JSON it can read and from a template's text by the values
//! a JSON read of the same objects holds.

use agent_cli_core::Failure;
use anyhow::Result;
use serde_json::Value;

use super::base64_decode;
use crate::shape::hide_secret_values;

/// The annotation `kubectl apply` leaves, which holds a Secret's data as
/// it was applied.
const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";

/// What came out, for the notes.
#[derive(Default)]
pub(crate) struct Taken {
    pub(crate) secrets: usize,
    pub(crate) managed_fields: usize,
}

/// Walks every object in `value` (a List's items, an object's nested
/// lists): Secrets lose their values when `hide`, every object its
/// `metadata.managedFields` when `trim`.
pub(crate) fn json(value: &mut Value, hide: bool, trim: bool, taken: &mut Taken) {
    match value {
        Value::Array(items) => {
            for item in items {
                json(item, hide, trim, taken);
            }
        }
        Value::Object(map) => {
            if trim
                && let Some(Value::Object(metadata)) = map.get_mut("metadata")
                && metadata.remove("managedFields").is_some()
            {
                taken.managed_fields += 1;
            }
            if hide && map.get("kind").and_then(Value::as_str) == Some("Secret") {
                let mut secret = Value::Object(std::mem::take(map));
                if !hide_secret_values(&mut secret).is_empty() {
                    taken.secrets += 1;
                }
                if let Some(applied) = secret["metadata"]["annotations"].get_mut(LAST_APPLIED) {
                    *applied = Value::String("*** (holds the Secret's data; --reveal)".to_owned());
                }
                if let Value::Object(hidden) = secret {
                    *map = hidden;
                }
                return;
            }
            for child in map.values_mut() {
                json(child, hide, trim, taken);
            }
        }
        _ => {}
    }
}

/// Every value a Secret in `value` holds that a template could print: as
/// stored, and decoded when `decoded` (a go-template's `base64decode`).
pub(crate) fn secret_values(value: &Value, decoded: bool, found: &mut Vec<String>) {
    match value {
        Value::Array(items) => items
            .iter()
            .for_each(|item| secret_values(item, decoded, found)),
        Value::Object(map) if map.get("kind").and_then(Value::as_str) == Some("Secret") => {
            for (field, encoded) in [("data", true), ("stringData", false)] {
                let Some(values) = map.get(field).and_then(Value::as_object) else {
                    continue;
                };
                for held in values.values().filter_map(Value::as_str) {
                    found.push(held.to_owned());
                    if encoded
                        && decoded
                        && let Ok(bytes) = base64_decode(held)
                        && let Ok(text) = String::from_utf8(bytes)
                    {
                        found.push(text.trim_end_matches('\n').to_owned());
                        found.push(text);
                    }
                }
            }
            if let Some(applied) = map
                .get("metadata")
                .and_then(|metadata| metadata["annotations"][LAST_APPLIED].as_str())
            {
                found.push(applied.to_owned());
            }
        }
        Value::Object(map) => map
            .values()
            .for_each(|child| secret_values(child, decoded, found)),
        _ => {}
    }
}

/// The shortest value masking can find without masking ordinary words.
const SHORTEST: usize = 4;

/// `text` with each of `values` masked. A value too short to find safely
/// is refused rather than guessed at.
pub(crate) fn text(text: &str, mut values: Vec<String>) -> Result<(String, usize)> {
    values.retain(|value| !value.is_empty());
    if values.iter().any(|value| value.chars().count() < SHORTEST) {
        return Err(Failure::usage(
            "a Secret here holds a value too short to mask in a template's output; read it with -o json (values masked) or pass --reveal",
        )
        .hint("agent-cli k8s secret get NAME --reveal")
        .into());
    }
    // Longest first, so a value inside another is not masked half-way.
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    values.dedup();
    let mut out = text.to_owned();
    let mut masked = 0;
    for value in &values {
        let found = out.matches(value.as_str()).count();
        if found > 0 {
            masked += found;
            out = out.replace(value.as_str(), "***");
        }
    }
    Ok((out, masked))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn secrets_lose_their_values_and_every_object_its_managed_fields() {
        let mut listed = json!({"kind": "List", "items": [
            {"kind": "Secret", "metadata": {"name": "db", "managedFields": [{}],
                "annotations": {LAST_APPLIED: "{\"data\":{\"password\":\"aHVudGVyMg==\"}}"}},
             "data": {"password": "aHVudGVyMg=="}},
            {"kind": "ConfigMap", "metadata": {"name": "app", "managedFields": [{}]},
             "data": {"mode": "fast"}}]});
        let mut taken = Taken::default();
        json(&mut listed, true, true, &mut taken);
        assert_eq!((taken.secrets, taken.managed_fields), (1, 2));
        let text = listed.to_string();
        assert!(!text.contains("aHVudGVyMg"), "{text}");
        assert_eq!(listed["items"][0]["data"]["password"], "*** (7 bytes)");
        assert_eq!(listed["items"][1]["data"]["mode"], "fast");
        assert!(
            listed["items"][1]["metadata"]
                .get("managedFields")
                .is_none()
        );
    }

    #[test]
    fn a_template_loses_every_value_a_secret_holds() {
        let read = json!({"kind": "List", "items": [
            {"kind": "Secret", "metadata": {"name": "db"}, "data": {"password": "aHVudGVyMg=="}}]});
        let mut values = Vec::new();
        secret_values(&read, true, &mut values);
        let (out, masked) = text("db aHVudGVyMg== hunter2", values).unwrap();
        assert_eq!(out, "db *** ***");
        assert_eq!(masked, 2);

        let short = json!({"kind": "Secret", "data": {"pin": "MTI="}});
        let mut values = Vec::new();
        secret_values(&short, true, &mut values);
        assert!(text("12", values).is_err(), "a two-byte value is refused");
    }
}
