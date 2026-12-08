//! A consumed message as a row, decoded leniently: the declared columns are
//! read out of its JSON object, missing ones null, and the whole object is
//! kept as `payload`.

use chrono::{DateTime, SecondsFormat};
use ciborium::Value as CborValue;
use kafkit_client::ConsumerRecord;
use serde_json::Value as Json;
use vantage_types::{Record, json_to_cbor};

/// The columns every topic has, besides the ones it declares.
pub const BUILT_IN_COLUMNS: [&str; 6] = [
    "key",
    "partition",
    "offset",
    "timestamp",
    "headers",
    "payload",
];

type Rec = Record<CborValue>;

/// The id of the message at `offset` of `partition` of `topic`.
pub(crate) fn message_id(topic: &str, partition: i32, offset: i64) -> String {
    format!("{topic}/{partition}/{offset}")
}

/// `record` as a row with `columns` declared, or why it isn't one: no
/// value, a value that isn't JSON, or JSON that isn't an object.
pub(crate) fn decode(record: &ConsumerRecord, columns: &[String]) -> Result<Rec, String> {
    let Some(value) = &record.value else {
        return Err("the message has no value".to_string());
    };
    let json: Json =
        serde_json::from_slice(value).map_err(|e| format!("the message isn't JSON: {e}"))?;
    let Json::Object(fields) = &json else {
        return Err("the message isn't a JSON object".to_string());
    };
    let mut row = Rec::new();
    for column in columns {
        let value = fields.get(column).cloned().map(json_to_cbor);
        row.insert(column.clone(), value.unwrap_or(CborValue::Null));
    }
    row.insert(
        "key".into(),
        match &record.key {
            Some(key) => CborValue::Text(String::from_utf8_lossy(key).into_owned()),
            None => CborValue::Null,
        },
    );
    row.insert(
        "partition".into(),
        CborValue::Integer(record.partition.into()),
    );
    row.insert("offset".into(), CborValue::Integer(record.offset.into()));
    row.insert("timestamp".into(), timestamp(record.timestamp));
    row.insert(
        "headers".into(),
        CborValue::Map(
            record
                .headers
                .iter()
                .map(|h| {
                    let value = match &h.value {
                        Some(v) => CborValue::Text(String::from_utf8_lossy(v).into_owned()),
                        None => CborValue::Null,
                    };
                    (CborValue::Text(h.key.clone()), value)
                })
                .collect(),
        ),
    );
    if !columns.iter().any(|c| c == "payload") {
        row.insert("payload".into(), json_to_cbor(json));
    }
    Ok(row)
}

/// Milliseconds since the epoch as a datetime, `Tag(0, <RFC 3339>)`.
fn timestamp(millis: i64) -> CborValue {
    match DateTime::from_timestamp_millis(millis) {
        Some(at) => CborValue::Tag(
            0,
            Box::new(CborValue::Text(
                at.to_rfc3339_opts(SecondsFormat::Millis, true),
            )),
        ),
        None => CborValue::Null,
    }
}

/// A message's event id, the default key a workflow's `dedup:` claims: the
/// CloudEvents `id` of a structured event (its `payload` has `specversion`),
/// else a `ce_id` or `id` header, else `id`, the message's own.
pub fn event_key(id: &str, row: &Rec) -> String {
    let text = |value: Option<&CborValue>| match value {
        Some(CborValue::Text(t)) if !t.is_empty() => Some(t.clone()),
        _ => None,
    };
    let field = |map: Option<&CborValue>, name: &str| match map {
        Some(CborValue::Map(entries)) => entries
            .iter()
            .find(|(k, _)| matches!(k, CborValue::Text(k) if k == name))
            .map(|(_, v)| v.clone()),
        _ => None,
    };
    let payload = row.get("payload");
    if field(payload, "specversion").is_some()
        && let Some(event) = text(field(payload, "id").as_ref())
    {
        return event;
    }
    let headers = row.get("headers");
    ["ce_id", "id"]
        .into_iter()
        .find_map(|name| text(field(headers, name).as_ref()))
        .unwrap_or_else(|| id.to_string())
}
