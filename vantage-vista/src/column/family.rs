//! What kind of value a declared column type names.
//!
//! Declared types come from many places: a YAML spec (`i64`, `varchar(255)`),
//! a SQL catalog (`bigint`, `numeric(10, 2)`), or a table's Rust type through
//! `std::any::type_name` (`alloc::string::String`, `core::option::Option<i64>`,
//! `rust_decimal::decimal::Decimal`). Each is reduced to one base name before
//! it is classified, so every spelling of a type lands in the same family.

use super::Column;

/// The family of a column's declared type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ColumnFamily {
    Integer,
    Float,
    /// Exact decimals (`decimal`, `numeric`): numeric, but never parsed
    /// through a float.
    Decimal,
    Text,
    Bool,
    /// Lengths of time (`duration`, `interval`, Rust
    /// `chrono::TimeDelta`), carried as
    /// [`TAG_DURATION`](vantage_types::temporal::TAG_DURATION).
    Duration,
    /// Bytes (`binary`, `bytea`, `blob`, Rust `Vec<u8>`). Not `bytes`, which
    /// is a byte count.
    Binary,
}

impl Column {
    /// The family of the declared type; `None` when the column is untyped or
    /// its type names none of the families.
    pub fn family(&self) -> Option<ColumnFamily> {
        let name = base_name(self.original_type.as_deref()?);
        let family = match name.as_str() {
            "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64"
            | "u128" | "usize" | "int" | "integer" | "bigint" | "smallint" | "serial"
            | "bigserial" => ColumnFamily::Integer,
            "f32" | "f64" | "float" | "double" | "real" | "number" => ColumnFamily::Float,
            "decimal" | "numeric" => ColumnFamily::Decimal,
            "string" | "str" | "text" | "varchar" | "char" => ColumnFamily::Text,
            "bool" | "boolean" => ColumnFamily::Bool,
            "duration" | "interval" | "timedelta" => ColumnFamily::Duration,
            "binary" | "bytea" | "blob" | "vec<u8>" => ColumnFamily::Binary,
            _ => return None,
        };
        Some(family)
    }
}

/// `t` reduced to its lowercase base name: `Option<..>` unwrapped, a Rust
/// path cut to its last segment, a reference's `&` and SQL's `(..)`
/// parameters dropped. `Vec<u8>` keeps its argument (`vec<u8>`): it is the
/// one generic that names a family.
fn base_name(t: &str) -> String {
    let t = t.trim().trim_start_matches('&').trim();
    let (head, args) = match (t.find('<'), t.rfind('>')) {
        (Some(open), Some(close)) if open < close => (&t[..open], Some(&t[open + 1..close])),
        _ => (t, None),
    };
    let name = head.rsplit("::").next().unwrap_or(head);
    if let Some(inner) = args
        && name == "Option"
    {
        return base_name(inner);
    }
    if let Some(inner) = args
        && name == "Vec"
        && inner.trim() == "u8"
    {
        return "vec<u8>".to_string();
    }
    let name = name.split('(').next().unwrap_or(name);
    name.trim().to_ascii_lowercase()
}
