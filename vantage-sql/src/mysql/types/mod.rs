//! MySQL Type System
//!
//! Uses `ciborium::Value` as the underlying value type for lossless storage.
//! CBOR tags:
//!   Tag(0)    = DateTime, Tag(1004) = Date, Tag(101) = Time, in the carrier forms of
//!               `vantage_types::temporal` (Tag(100) dates are still read)
//!   Tag(1002) = Duration, in a `TIME` column too
//!   Tag(10)   = Decimal (string representation)
//!
//! Type variants track the original MySQL column type so that bind and
//! entity deserialization can reconstruct the correct Rust type.

use vantage_types::vantage_type_system;

vantage_type_system! {
    type_trait: MysqlType,
    method_name: cbor,
    value_type: ciborium::Value,
    null_when: ciborium::Value::Null,
    type_variants: [
        Null,
        Bool,       // BOOLEAN / TINYINT(1)
        Int2,       // SMALLINT, TINYINT
        Int4,       // INT, INTEGER, MEDIUMINT
        Int8,       // BIGINT
        Float4,     // FLOAT
        Float8,     // DOUBLE
        Text,       // TEXT, VARCHAR, CHAR, ENUM, SET
        Decimal,    // DECIMAL, NUMERIC
        DateTime,   // DATETIME, TIMESTAMP
        Date,       // DATE
        Time,       // TIME
        Duration,   // TIME declared `duration`
        Blob        // BLOB, BINARY, VARBINARY
    ]
}

impl MysqlTypeVariants {
    /// Detect the type variant from a CBOR value.
    pub fn from_cbor(value: &ciborium::Value) -> Option<Self> {
        use ciborium::Value::*;

        match value {
            Null => Some(Self::Null),
            Bool(_) => Some(Self::Bool),
            Integer(_) => Some(Self::Int8),
            Float(_) => Some(Self::Float8),
            Text(_) => Some(Self::Text),
            Bytes(_) => Some(Self::Blob),
            Tag(0, _) => Some(Self::DateTime),
            Tag(10, _) => Some(Self::Decimal),
            Tag(100 | 1004, _) => Some(Self::Date),
            Tag(101, _) => Some(Self::Time),
            Tag(1002, _) => Some(Self::Duration),
            Tag(_, inner) => Self::from_cbor(inner),
            _ => None,
        }
    }
}

mod bool;
mod bytes;
mod chrono;
mod decimal;
mod json;
mod numbers;
mod string;
mod value;
