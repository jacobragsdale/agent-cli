//! What `k8s kubectl run` takes out of kubectl's answer before it prints:
//! a Secret's values (unless `--reveal`) and `managedFields` (unless
//! `--full`), from JSON it can read and from a template's text by the values
//! a JSON read of the same objects holds.

use serde_json::Value;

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
}
