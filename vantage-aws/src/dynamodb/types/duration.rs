//! Duration ↔ DynamoDB `S` AttributeValue: read in any form `parse_duration` takes, written as ISO
//! 8601. An `N` is refused, since nothing says what it counts. DynamoDB compares the text, so an
//! `eq` finds only items stored in that ISO form: `PT2H` doesn't match `120m`.

use chrono::TimeDelta;
use vantage_types::temporal::{format_duration_iso, parse_duration};

use super::{AttributeValue, DynamoType, DynamoTypeSMarker};

impl DynamoType for TimeDelta {
    type Target = DynamoTypeSMarker;

    fn to_attr(&self) -> AttributeValue {
        AttributeValue::S(format_duration_iso(self))
    }

    fn from_attr(value: AttributeValue) -> Option<Self> {
        match value {
            AttributeValue::S(s) => parse_duration(&s).ok(),
            _ => None,
        }
    }
}
