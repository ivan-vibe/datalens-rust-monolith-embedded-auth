//! Ultra-fast in-process mock data-api for the "rail" benchmark.
//!
//! `DL_MOCK_INPROC=<fixtures.json>` replaces the data-api hop with an in-memory table:
//! no socket, no SQL, no fixture hashing. The file maps synthetic dataset ids to canned
//! `fields` / `result` / `pivot` / `distinct` responses; hundreds of "databases" share a
//! template response with different ids.
use std::collections::HashMap;
use std::sync::OnceLock;

use dl_api::dto::PivotResponse;
use serde_json::Value;

struct Store {
    fields: HashMap<String, (Value, Value)>,
    result: HashMap<String, Value>,
    pivot: HashMap<String, Value>,
    distinct: HashMap<String, Value>,
}

static STORE: OnceLock<Option<Store>> = OnceLock::new();

fn path() -> Option<String> {
    std::env::var("DL_MOCK_INPROC")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn store() -> Option<&'static Store> {
    STORE
        .get_or_init(|| {
            let file = path()?;
            let text = std::fs::read_to_string(&file).ok()?;
            let root: Value = serde_json::from_str(&text).ok()?;
            let mut fields = HashMap::new();
            let mut result = HashMap::new();
            let mut pivot = HashMap::new();
            let mut distinct = HashMap::new();
            for (ds, body) in root.get("fields")?.as_object()? {
                let f = body.get("fields").cloned().unwrap_or_else(|| Value::Array(vec![]));
                let r = body.get("revision_id").cloned().unwrap_or(Value::Null);
                fields.insert(ds.clone(), (f, r));
            }
            for (ds, body) in root.get("result")?.as_object()? {
                result.insert(ds.clone(), body.clone());
            }
            for (ds, body) in root.get("pivot")?.as_object()? {
                pivot.insert(ds.clone(), body.clone());
            }
            for (ds, body) in root.get("distinct")?.as_object()? {
                distinct.insert(ds.clone(), body.clone());
            }
            Some(Store { fields, result, pivot, distinct })
        })
        .as_ref()
}

pub fn enabled() -> bool {
    path().is_some()
}

pub fn fields(dataset: &str) -> Option<(Value, Value)> {
    store()?.fields.get(dataset).cloned()
}

pub fn result(dataset: &str) -> Option<Value> {
    store()?.result.get(dataset).cloned()
}

pub fn pivot(dataset: &str) -> Option<Value> {
    store()?.pivot.get(dataset).cloned()
}

/// The canned `/pivot` bodies parsed into the typed data-api DTO, once per dataset.
/// `None` marks a fixture that does not deserialize (it keeps the JSON mock path).
///
/// Filled lazily: the mock `Store` itself is initialized on the first access, so the
/// typed cache cannot be built before it.
static PIVOT_TYPED: OnceLock<HashMap<String, Option<PivotResponse>>> = OnceLock::new();

pub(crate) fn parse_typed_pivot(value: &Value) -> Option<PivotResponse> {
    let mut response: PivotResponse = serde_json::from_value(value.clone()).ok()?;
    // Keep the same `sources[].size` the JSON mock path reports: the compact length of the
    // canned body (the typed round trip may drop fields the DTO does not know).
    response.json_len = dl_api::json_len(value);
    Some(response)
}

/// The canned `/pivot` answer as the typed data-api response. The parse happens once per
/// dataset (lazily, like `STORE`); `None` when the dataset has no fixture or the canned
/// body does not deserialize into `PivotResponse` — the caller keeps the JSON mock path.
pub fn pivot_typed(dataset: &str) -> Option<PivotResponse> {
    PIVOT_TYPED
        .get_or_init(|| {
            let Some(store) = store() else {
                return HashMap::new();
            };
            store
                .pivot
                .iter()
                .map(|(dataset, value)| (dataset.clone(), parse_typed_pivot(value)))
                .collect()
        })
        .get(dataset)
        .cloned()
        .flatten()
}

pub fn distinct(dataset: &str) -> Option<Value> {
    store()?.distinct.get(dataset).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn minimal_pivot() -> Value {
        json!({
            "fields": [],
            "pivot": {"structure": []},
            "pivot_data": {
                "columns": [],
                "columns_with_info": [],
                "row_dimension_headers": [],
                "rows": []
            },
            "blocks": [],
            "notifications": [],
            "data_export": {
                "background": {"allowed": false, "reason": null},
                "basic": {"allowed": true, "reason": null}
            }
        })
    }

    #[test]
    fn parse_typed_pivot_keeps_the_canned_body_length_and_rejects_garbage() {
        let value = minimal_pivot();
        let typed = parse_typed_pivot(&value).expect("minimal pivot parses");
        assert_eq!(typed.json_len, dl_api::json_len(&value));
        assert!(typed.json_len > 0);
        assert!(parse_typed_pivot(&json!({"not": "a pivot"})).is_none());
        assert!(parse_typed_pivot(&json!({"fields": []})).is_none());
    }
}
