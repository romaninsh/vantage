//! A `task` collection whose `len` is a length of time, held in the text forms an API may use,
//! for the duration contracts. The mock servers filter, sort and page it by length, and refuse
//! a filter that isn't ISO 8601.

use std::sync::Mutex;

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use serde_json::{Value, json};
use vantage_types::temporal::{duration, format_duration_iso, parse_duration};
use vantage_vista::contract::Foreign;

#[derive(Default)]
pub struct Tasks(Mutex<Vec<Value>>);

impl Tasks {
    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    pub fn rows(&self) -> Vec<Value> {
        self.0.lock().unwrap().clone()
    }

    /// The seven lengths a read-only contract compares, and the ways to have none.
    pub fn seed(&self) -> Vec<Foreign> {
        let of = |ms: i64| duration(&TimeDelta::milliseconds(ms));
        let null = CborValue::Null;
        let cells = [
            (json!("02:00:00.5"), of(7_200_500)),
            (json!("4d 4h"), of(360_000_000)),
            (json!("-00:05:00"), of(-300_000)),
            (json!("45m"), of(2_700_000)),
            (json!("PT2H"), of(7_200_000)),
            (json!("-PT10M"), of(-600_000)),
            (json!("10:00:00"), of(36_000_000)),
            (json!(null), null.clone()),
            (json!(""), null),
        ];
        let mut rows = self.0.lock().unwrap();
        cells
            .into_iter()
            .enumerate()
            .map(|(i, (cell, reads_as))| {
                rows.push(json!({ "id": format!("f{i}"), "len": cell }));
                Foreign::new("len", cell.to_string(), reads_as)
            })
            .collect()
    }

    /// A number has no unit, so it is no length.
    pub fn seed_number(&self) -> String {
        let mut rows = self.0.lock().unwrap();
        rows.push(json!({ "id": "u0", "len": 5400 }));
        "5400".to_string()
    }
}

/// The length a cell holds, if any.
pub fn length(cell: &Value) -> Option<TimeDelta> {
    parse_duration(cell.as_str()?).ok()
}

/// The length a filter names, which must be ISO 8601.
pub fn filtered(text: &str) -> Result<TimeDelta, String> {
    match parse_duration(text) {
        Ok(d) if format_duration_iso(&d) == text => Ok(d),
        _ => Err(format!("`{text}` isn't an ISO 8601 length")),
    }
}

/// Shortest first or longest first, rows without a length last.
pub fn sort(rows: &mut [Value], descending: bool) {
    rows.sort_by(|a, b| match (length(&a["len"]), length(&b["len"])) {
        (Some(a), Some(b)) if descending => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (a, b) => a.is_none().cmp(&b.is_none()),
    });
}
