//! The SurrealDB type system: the `SurrealType` trait over CBOR values and
//! the type-erased `AnySurrealType`.

use std::time::Duration;

use chrono::TimeDelta;
use vantage_core::VantageError;
use vantage_types::temporal::TAG_DURATION;
use vantage_types::{Record, TerminalRender, vantage_type_system};

vantage_type_system! {
    type_trait: SurrealType,
    method_name: cbor,
    value_type: ciborium::Value,
    // `NONE` (tag 6) too: a write types null as `NONE` before it is checked
    // against the set's conditions.
    null_when: ciborium::Value::Null | ciborium::Value::Tag(6, _),
    type_variants: [
        // Primitive types
        None,
        Bool,
        Int,
        Float,
        String,
        Bytes,

        // Advanced numeric types
        Decimal,
        Number,

        // Temporal types
        DateTime,
        Duration,

        // Identifier types
        Uuid,
        Thing,

        // Collection types
        Array,
        Object,
        Set,

        // Spatial types
        Geometry,
        Point,
        Line,
        Polygon,
        MultiPoint,
        MultiLine,
        MultiPolygon,
        Collection,

        // Range types
        Range
    ]
}

impl SurrealTypeVariants {
    /// The SurrealDB type of a CBOR value, reading SurrealDB's CBOR tags.
    pub fn from_cbor(value: &ciborium::Value) -> Option<Self> {
        use ciborium::Value::*;

        match value {
            Null => Some(SurrealTypeVariants::None),
            Bool(_) => Some(SurrealTypeVariants::Bool),
            Integer(_) => Some(SurrealTypeVariants::Int),
            Float(_) => Some(SurrealTypeVariants::Float),
            Text(_) => Some(SurrealTypeVariants::String),
            Bytes(_) => Some(SurrealTypeVariants::Bytes),
            Array(_) => Some(SurrealTypeVariants::Array),
            Map(_) => Some(SurrealTypeVariants::Object),

            // Tagged values for SurrealDB specific types
            Tag(0, _) => Some(SurrealTypeVariants::DateTime), // RFC 3339 datetime
            Tag(6, _) => Some(SurrealTypeVariants::None),     // NONE value
            Tag(8, _) => Some(SurrealTypeVariants::Thing),    // Record ID
            Tag(9, _) => Some(SurrealTypeVariants::Uuid),     // UUID string
            Tag(10, _) => Some(SurrealTypeVariants::Decimal), // Decimal string
            Tag(12, _) => Some(SurrealTypeVariants::DateTime), // Compact datetime
            Tag(13, _) => Some(SurrealTypeVariants::Duration), // Duration string
            Tag(14, _) => Some(SurrealTypeVariants::Duration), // Compact duration
            Tag(TAG_DURATION, _) => Some(SurrealTypeVariants::Duration), // Carrier duration
            Tag(37, _) => Some(SurrealTypeVariants::Uuid),    // UUID binary
            Tag(49, _) => Some(SurrealTypeVariants::Range),   // Range
            Tag(88, _) => Some(SurrealTypeVariants::Point),   // Geometry Point
            Tag(89, _) => Some(SurrealTypeVariants::Line),    // Geometry Line
            Tag(90, _) => Some(SurrealTypeVariants::Polygon), // Geometry Polygon
            Tag(91, _) => Some(SurrealTypeVariants::MultiPoint), // Geometry MultiPoint
            Tag(92, _) => Some(SurrealTypeVariants::MultiLine), // Geometry MultiLine
            Tag(93, _) => Some(SurrealTypeVariants::MultiPolygon), // Geometry MultiPolygon
            Tag(94, _) => Some(SurrealTypeVariants::Collection), // Geometry Collection

            // Recurse into other tagged values
            Tag(_, boxed_value) => Self::from_cbor(boxed_value),

            // Unknown/unhandled types
            _ => None,
        }
    }

    /// Check if this type is a primitive type
    pub fn is_primitive(&self) -> bool {
        matches!(
            self,
            SurrealTypeVariants::None
                | SurrealTypeVariants::Bool
                | SurrealTypeVariants::Int
                | SurrealTypeVariants::Float
                | SurrealTypeVariants::String
                | SurrealTypeVariants::Bytes
        )
    }

    /// Check if this type is a collection type
    pub fn is_collection(&self) -> bool {
        matches!(
            self,
            SurrealTypeVariants::Array | SurrealTypeVariants::Object | SurrealTypeVariants::Set
        )
    }

    /// Check if this type is a geometry type
    pub fn is_geometry(&self) -> bool {
        matches!(
            self,
            SurrealTypeVariants::Geometry
                | SurrealTypeVariants::Point
                | SurrealTypeVariants::Line
                | SurrealTypeVariants::Polygon
                | SurrealTypeVariants::MultiPoint
                | SurrealTypeVariants::MultiLine
                | SurrealTypeVariants::MultiPolygon
                | SurrealTypeVariants::Collection
        )
    }

    /// Check if this type is a temporal type
    pub fn is_temporal(&self) -> bool {
        matches!(
            self,
            SurrealTypeVariants::DateTime | SurrealTypeVariants::Duration
        )
    }
}

mod bool;
mod datetime;
mod decimal;
pub(crate) mod duration;
mod generic;
mod numbers;
mod string;
mod value;

impl std::fmt::Display for AnySurrealType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use ciborium::Value;
        match &self.value {
            Value::Null => write!(f, "NULL"),
            Value::Bool(b) => write!(f, "{}", b),
            Value::Integer(i) => write!(f, "{}", i128::from(*i)),
            Value::Float(v) => write!(f, "{}", v),
            Value::Text(s) => write!(f, "\"{}\"", s),
            Value::Bytes(b) => write!(f, "h'{}'", hex::encode(b)),
            Value::Array(arr) => {
                write!(f, "[")?;
                for (i, item) in arr.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    if let Some(any) = AnySurrealType::from_cbor(item) {
                        write!(f, "{}", any)?;
                    } else {
                        write!(f, "{:?}", item)?;
                    }
                }
                write!(f, "]")
            }
            Value::Map(map) => {
                write!(f, "{{")?;
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    let key_str = match k {
                        Value::Text(s) => s.clone(),
                        _ => format!("{:?}", k),
                    };
                    if let Some(any) = AnySurrealType::from_cbor(v) {
                        write!(f, "{}: {}", key_str, any)?;
                    } else {
                        write!(f, "{}: {:?}", key_str, v)?;
                    }
                }
                write!(f, "}}")
            }
            Value::Tag(6, _) => write!(f, "NONE"),
            Value::Tag(8, inner) => {
                // Record ID: Tag(8, Array([Text(table), Text(id)]))
                if let Value::Array(parts) = inner.as_ref()
                    && let (Some(Value::Text(table)), Some(Value::Text(id))) =
                        (parts.first(), parts.get(1))
                {
                    return write!(f, "{}:{}", table, id);
                }
                write!(f, "{:?}", inner)
            }
            Value::Tag(10, inner) => {
                // Decimal
                if let Value::Text(s) = inner.as_ref() {
                    write!(f, "{}", s)
                } else {
                    write!(f, "{:?}", inner)
                }
            }
            Value::Tag(tag @ (13 | 14 | TAG_DURATION), inner) => {
                match duration::duration_text(&self.value) {
                    Some(text) => write!(f, "{text}"),
                    None => write!(f, "{tag}({})", AnySurrealType::from((**inner).clone())),
                }
            }
            Value::Tag(_, inner) => {
                if let Some(any) = AnySurrealType::from_cbor(inner) {
                    write!(f, "{}", any)
                } else {
                    write!(f, "{:?}", inner)
                }
            }
            other => write!(f, "{:?}", other),
        }
    }
}

impl TerminalRender for AnySurrealType {
    fn render(&self) -> vantage_types::RichText {
        use ciborium::Value;
        use vantage_types::{RichText, Style};
        match &self.value {
            Value::Null | Value::Tag(6, _) => RichText::styled("—", Style::Muted),
            Value::Text(s) => RichText::plain(s.clone()),
            Value::Bool(true) => RichText::styled("true", Style::Success),
            Value::Bool(false) => RichText::styled("false", Style::Error),
            _ => RichText::plain(format!("{}", self)),
        }
    }
}

// TryFrom<AnySurrealType> impls for common types — enables AssociatedExpression::get()
macro_rules! impl_try_from_surreal {
    ($($ty:ty),*) => {
        $(
            impl TryFrom<AnySurrealType> for $ty {
                type Error = VantageError;
                fn try_from(val: AnySurrealType) -> Result<Self, Self::Error> {
                    val.try_get::<$ty>().ok_or_else(|| {
                        vantage_core::error!(
                            "Cannot convert AnySurrealType to target type",
                            target = std::any::type_name::<$ty>(),
                            value = format!("{}", val)
                        )
                    })
                }
            }
        )*
    };
}

impl_try_from_surreal!(i64, f64, bool, String, usize, TimeDelta, Duration);

impl TryFrom<AnySurrealType> for Vec<AnySurrealType> {
    type Error = VantageError;
    fn try_from(val: AnySurrealType) -> Result<Self, Self::Error> {
        val.try_get::<Vec<AnySurrealType>>().ok_or_else(|| {
            vantage_core::error!(
                "Cannot convert AnySurrealType to Vec",
                value = format!("{}", val)
            )
        })
    }
}

impl TryFrom<AnySurrealType> for Record<AnySurrealType> {
    type Error = VantageError;
    fn try_from(val: AnySurrealType) -> Result<Self, Self::Error> {
        let value = val.into_value();
        let map = match value {
            ciborium::Value::Map(m) => m,
            ciborium::Value::Array(arr) => arr
                .into_iter()
                .find_map(|v| match v {
                    ciborium::Value::Map(m) => Some(m),
                    _ => None,
                })
                .ok_or_else(|| vantage_core::error!("Expected map in array result"))?,
            _ => return Err(vantage_core::error!("Expected map or array result")),
        };
        map.into_iter()
            .map(|(k, v)| {
                let key = match k {
                    ciborium::Value::Text(s) => s,
                    other => {
                        return Err(vantage_core::error!(
                            "Expected text key in record conversion",
                            key = format!("{:?}", other)
                        ));
                    }
                };
                let val = AnySurrealType::from_cbor(&v).ok_or_else(|| {
                    vantage_core::error!(
                        "Failed to convert record value from CBOR",
                        key = key.clone(),
                        value = format!("{:?}", v)
                    )
                })?;
                Ok((key, val))
            })
            .collect()
    }
}
