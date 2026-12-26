//! A record to send: its declared columns as a JSON object, and its `key`
//! and `headers` as the message's own.

use bytes::Bytes;
use ciborium::Value as CborValue;
use kafkit_client::RecordHeader;
use serde_json::{Map, Value as Json};
use vantage_core::{Result, error};
use vantage_types::temporal::{as_duration, format_duration_iso};
use vantage_types::{PlainDialect, Record, cbor_to_json, cbor_to_string};

pub(crate) struct Message {
    pub key: Option<String>,
    pub headers: Vec<RecordHeader>,
    pub value: Json,
}

impl Message {
    /// `record` as a message to `topic` with `columns` declared. A key in
    /// `record` wins over `key`. `partition`, `offset`, `timestamp` and
    /// `payload` are Kafka's, so a record setting them is refused, as is
    /// one missing a declared column or naming one that isn't declared.
    pub fn from_record(
        topic: &str,
        columns: &[String],
        key: Option<&str>,
        record: &Record<CborValue>,
    ) -> Result<Self> {
        let refuse = |why: String| error!(why, topic = topic.to_string()).mark_invalid_value();
        let mut message = Message {
            key: key.map(str::to_string),
            headers: Vec::new(),
            value: Json::Null,
        };
        let mut payload = Map::new();
        for (name, value) in record {
            if columns.contains(name) {
                payload.insert(name.clone(), cbor_to_json(&PlainDialect, value.clone()));
                continue;
            }
            match name.as_str() {
                "key" => {
                    message.key = match value {
                        CborValue::Null => None,
                        other => Some(text(other)),
                    }
                }
                "headers" => message.headers = headers(value).map_err(refuse)?,
                "partition" | "offset" | "timestamp" | "payload" => {
                    return Err(refuse(format!(
                        "`{name}` is set by Kafka; a message sets its declared columns, `key` and \
                         `headers`"
                    )));
                }
                _ => {
                    return Err(refuse(format!(
                        "`{name}` isn't a column of topic `{topic}`"
                    )));
                }
            }
        }
        if let Some(missing) = columns.iter().find(|c| !payload.contains_key(*c)) {
            return Err(refuse(format!(
                "the message is missing column `{missing}`, which topic `{topic}` declares"
            )));
        }
        message.value = Json::Object(payload);
        Ok(message)
    }
}

/// `value` as a key or header holds it. `cbor_to_string` would put a
/// duration's text in quotes.
fn text(value: &CborValue) -> String {
    match (value, as_duration(value)) {
        (CborValue::Tag(..), Some(length)) => format_duration_iso(&length),
        _ => cbor_to_string(&PlainDialect, value),
    }
}

/// `headers` as a map of text (or null) values.
fn headers(value: &CborValue) -> std::result::Result<Vec<RecordHeader>, String> {
    let CborValue::Map(entries) = value else {
        return match value {
            CborValue::Null => Ok(Vec::new()),
            _ => Err("`headers` is a map of names to text".to_string()),
        };
    };
    entries
        .iter()
        .map(|(name, value)| {
            let CborValue::Text(name) = name else {
                return Err("a header name is text".to_string());
            };
            Ok(match value {
                CborValue::Null => RecordHeader::null(name.clone()),
                CborValue::Bytes(bytes) => {
                    RecordHeader::new(name.clone(), Bytes::from(bytes.clone()))
                }
                other => RecordHeader::new(name.clone(), Bytes::from(text(other))),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use vantage_types::temporal::duration;

    use super::*;

    /// ISO 8601 everywhere, and bare text where the message takes text.
    #[test]
    fn a_duration_is_sent_as_iso() {
        let length = duration(&TimeDelta::minutes(165));
        let headers = CborValue::Map(vec![("took".into(), length.clone())]);
        let record = Record::from_iter([
            ("took".to_string(), length.clone()),
            ("key".to_string(), length),
            ("headers".to_string(), headers),
        ]);
        let columns = ["took".to_string()];
        let message = Message::from_record("runs", &columns, None, &record).unwrap();
        assert_eq!(message.value, serde_json::json!({ "took": "PT2H45M" }));
        assert_eq!(message.key.as_deref(), Some("PT2H45M"));
        assert_eq!(message.headers[0].value.as_deref(), Some(&b"PT2H45M"[..]));
    }
}
