//! Cells of `date`, `time` and `timestamp` columns as a sort compares them: a write past the vista
//! may leave text, which [`sort_rows`](crate::eval::sort_rows) keeps apart from tagged values.

use ciborium::Value as CborValue;
use vantage_table::table::Table;
use vantage_table::traits::column_like::ColumnLike;
use vantage_types::temporal::{
    self, TAG_DATE, TAG_INSTANT, TAG_TIME, as_date, as_instant, as_time, midnight_date,
};
use vantage_types::{Entity, Record};

use crate::eval::Query;
use crate::{AnyMemoryType, MemoryDB, Row};

enum Kind {
    Date,
    Time,
    Instant,
}

impl Kind {
    fn of_type(ty: &str) -> Option<Self> {
        let ty = ty.split_once("Option<").map_or(ty, |(_, inner)| inner);
        let name = ty.split(['<', '>']).next()?.rsplit("::").next()?;
        match name {
            "NaiveDate" => Some(Self::Date),
            "NaiveTime" => Some(Self::Time),
            "DateTime" | "NaiveDateTime" => Some(Self::Instant),
            _ => None,
        }
    }

    /// `cell` in its canonical form; `None` when it sorts right as it is, or doesn't read.
    fn canonical(&self, cell: &CborValue) -> Option<CborValue> {
        match (self, cell) {
            (_, CborValue::Null) => None,
            (Self::Date, CborValue::Tag(TAG_DATE, _)) => None,
            (Self::Instant, CborValue::Tag(TAG_INSTANT, _)) => None,
            (Self::Date, _) => as_date(cell)
                .or_else(|| midnight_date(cell))
                .map(|day| temporal::date(&day)),
            (Self::Instant, _) => as_instant(cell).map(|at| temporal::instant(&at)),
            // Times compare as text, so a tagged one counts only in its full form.
            (Self::Time, CborValue::Tag(TAG_TIME, text)) if is_full_time(text) => None,
            (Self::Time, _) => as_time(cell).map(|t| temporal::time(&t)),
        }
    }
}

/// `16:01:00.000000`.
fn is_full_time(text: &CborValue) -> bool {
    let CborValue::Text(s) = text else {
        return false;
    };
    s.len() == 15 && s.as_bytes()[8] == b'.'
}

/// The date, time and timestamp columns among a query's order keys.
pub(crate) struct Moments(Vec<(String, Kind)>);

impl Moments {
    pub(crate) fn ordered_by<E: Entity<AnyMemoryType>>(
        table: &Table<MemoryDB, E>,
        q: &Query,
    ) -> Self {
        let keys = q.order.iter().filter_map(|(path, _)| {
            let column = table.columns().get(path)?;
            Some((path.clone(), Kind::of_type(column.get_type())?))
        });
        Self(keys.collect())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The cells of `row` that sort in another form than they are stored in.
    pub(crate) fn sort_cells(&self, row: &Row) -> Record<CborValue> {
        self.0
            .iter()
            .filter_map(|(column, kind)| {
                let cell = kind.canonical(row.get(column)?)?;
                Some((column.clone(), cell))
            })
            .collect()
    }
}
