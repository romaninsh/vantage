//! Multi-key stable ordering. Nulls sort first ascending and NaN after every
//! other number, so the order is total; descending reverses the whole
//! comparison.

use std::cmp::Ordering;

use ciborium::Value as CborValue;
use vantage_types::Record;
use vantage_types::temporal::{
    TAG_DATE, TAG_DURATION, TAG_INSTANT, TAG_LEGACY_DATE, TAG_SURREAL_INSTANT, as_date, as_instant,
};
use vantage_vista::SortDirection;

use super::compare::{cmp_values, lookup, text_or_datetime};
use crate::Row;

/// The place of a value's kind among the others. A filter compares a date
/// with text as text and an instant with text by moment; those answers don't
/// chain, so a sort keeps dates and instants apart from text.
fn rank(v: &CborValue) -> u8 {
    match v {
        CborValue::Null => 0,
        CborValue::Bool(_) => 1,
        CborValue::Float(f) if f.is_nan() => 3,
        CborValue::Integer(_) | CborValue::Float(_) => 2,
        _ if moment(v).is_some() => 4,
        _ if text_or_datetime(v).is_some() => 5,
        CborValue::Tag(TAG_DURATION, _) => 6,
        _ => 7,
    }
}

/// When a date or instant is, as a key that sorts: a date just before its
/// midnight instant, where [`cmp_values`] puts it too.
fn moment(v: &CborValue) -> Option<impl Ord + use<>> {
    match v {
        CborValue::Tag(TAG_INSTANT | TAG_SURREAL_INSTANT, _) => Some((as_instant(v)?, true)),
        CborValue::Tag(TAG_DATE | TAG_LEGACY_DATE, _) => {
            Some((as_date(v)?.and_hms_opt(0, 0, 0)?.and_utc(), false))
        }
        _ => None,
    }
}

/// A number as a whole one, to separate integers past 2^53 that round to the
/// same float.
fn whole(v: &CborValue) -> Option<i128> {
    match v {
        CborValue::Integer(i) => Some(i128::from(*i)),
        CborValue::Float(f) => Some(*f as i128),
        _ => None,
    }
}

fn cmp_cells(a: Option<&CborValue>, b: Option<&CborValue>) -> Ordering {
    let (a, b) = (a.unwrap_or(&CborValue::Null), b.unwrap_or(&CborValue::Null));
    if let (Some(x), Some(y)) = (moment(a), moment(b)) {
        return x.cmp(&y);
    }
    rank(a).cmp(&rank(b)).then_with(|| {
        match (text_or_datetime(a), text_or_datetime(b)) {
            (Some(x), Some(y)) => x.cmp(y),
            _ => cmp_values(a, b).unwrap_or(Ordering::Equal),
        }
        .then_with(|| whole(a).cmp(&whole(b)))
    })
}

pub fn sort_rows(rows: &mut [(String, Row)], order: &[(String, SortDirection)]) {
    if order.is_empty() {
        return;
    }
    rows.sort_by(|(_, a), (_, b)| cmp_rows(order, |path| lookup(a, path), |path| lookup(b, path)));
}

/// [`sort_rows`] comparing the cells `read` gives for a row in place of the
/// row's own. The rows keep theirs.
pub(crate) fn sort_rows_as(
    rows: &mut Vec<(String, Row)>,
    order: &[(String, SortDirection)],
    read: impl Fn(&Row) -> Record<CborValue>,
) {
    let cells: Vec<Record<CborValue>> = rows.iter().map(|(_, row)| read(row)).collect();
    if cells.iter().all(|read| read.is_empty()) {
        return sort_rows(rows, order);
    }
    let mut keyed: Vec<_> = cells.into_iter().zip(std::mem::take(rows)).collect();
    keyed.sort_by(|(x, (_, a)), (y, (_, b))| {
        let left = |path: &str| x.get(path).or_else(|| lookup(a, path));
        let right = |path: &str| y.get(path).or_else(|| lookup(b, path));
        cmp_rows(order, left, right)
    });
    rows.extend(keyed.into_iter().map(|(_, row)| row));
}

fn cmp_rows<'a>(
    order: &[(String, SortDirection)],
    left: impl Fn(&str) -> Option<&'a CborValue>,
    right: impl Fn(&str) -> Option<&'a CborValue>,
) -> Ordering {
    for (path, dir) in order {
        let o = cmp_cells(left(path), right(path));
        let o = match dir {
            SortDirection::Ascending => o,
            SortDirection::Descending => o.reverse(),
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}
