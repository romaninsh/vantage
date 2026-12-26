//! Narrowing the wrapped table: conditions, native conditions, quicksearch
//! and order. Each clause is checked before it is pushed, so a refused one
//! leaves the shell's query as it was.

use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_dataset::traits::ReadableValueSet;
use vantage_expressions::Expressive;
use vantage_table::sorting::{OrderBy, SortDirection as TableSortDirection};
use vantage_table::traits::table_source::TableSource;
use vantage_types::{Entity, Record, temporal};
use vantage_vista::{
    Capability, Condition, FilterOp, NativeCondition, SortDirection, operand_text, unsupported,
};

use super::SurrealTableShell;
use crate::Expr;
use crate::identifier::Identifier;
use crate::operation::SurrealOperation;
use crate::surreal_expr;
use crate::surrealdb::declared::{is_absent, is_duration, sendable};
use crate::surrealdb::impls::table_source::null_safe;
use crate::thing::Thing;
use crate::types::{AnySurrealType, SurrealType};

/// `value` as a carrier date when it is a tagged instant: the instant's UTC
/// date. Text is returned as it is, for the column's coercion to judge, so
/// datetime text matches nothing rather than being truncated.
fn instant_as_date(value: &CborValue) -> CborValue {
    match (value, temporal::as_instant(value)) {
        (CborValue::Tag(..), Some(at)) => temporal::date(&at.date_naive()),
        _ => value.clone(),
    }
}

impl<E> SurrealTableShell<E>
where
    E: Entity<AnySurrealType> + 'static,
{
    /// The left-hand side of a condition on `field`.
    ///
    /// An `expr:` column is filtered on its parenthesised expression: WHERE
    /// runs before the projection, so its alias isn't a field there.
    ///
    /// A dotted path (`address.city`) that isn't itself a column walks into
    /// the object or record link a declared, stored root column holds.
    ///
    /// `None` when neither the field nor such a root is a column.
    fn condition_subject(&self, field: &str) -> Result<Option<Expr>> {
        if self.table.is_calculated_column(field)
            && let Some(expression) = self.table.try_get_column_expr(field)?
        {
            return Ok(Some(surreal_expr!("({})", (expression))));
        }
        if let Some(column) = self.table.columns().get(field) {
            return Ok(Some(column.expr()));
        }
        let Some((root, path)) = field.split_once('.') else {
            return Ok(None);
        };
        if self.table.is_calculated_column(root) {
            return Ok(None);
        }
        let Some(root) = self.table.columns().get(root) else {
            return Ok(None);
        };
        Ok(Some(
            path.split('.').fold(root.expr(), |subject, segment| {
                surreal_expr!("{}.{}", (subject), (Identifier::new(segment)))
            }),
        ))
    }

    /// `value` as `field` compares it: typed by the column exactly as a write
    /// would type it (`coerce_column_value`), so date text compares as a
    /// datetime and a key on a has-one key column as a record id; SurrealDB
    /// compares values by type, and text matches neither. On the id column a
    /// `table:key` or bare key becomes this table's record id (see
    /// `parse_id`).
    ///
    /// An `IN` list converts each element. No value (null, `""`) is compared
    /// as given; [`apply_condition`](Self::apply_condition) doesn't send one
    /// that orders a `duration` column. A value that doesn't fit the column is
    /// compared as given too (in the form a write sends it, SurrealDB refusing
    /// a tag 0 datetime): it matches nothing, as it did before typing.
    ///
    /// An instant against a `date` column compares as its UTC date (stored as
    /// that date's midnight), which a write would refuse: a filter such as
    /// "due within 7 days of now" has no date of its own to give.
    ///
    /// A `duration` column refuses a value that doesn't fit, as a write does:
    /// SurrealDB orders every duration after any number or text, so
    /// `len > 90` would match all of them.
    fn operand(&self, field: &str, value: &CborValue) -> Result<CborValue> {
        Ok(match value {
            CborValue::Text(id) if self.metadata.id_column.as_deref().unwrap_or("id") == field => {
                self.parse_id(id).to_cbor()
            }
            CborValue::Array(items) => CborValue::Array(
                items
                    .iter()
                    .map(|v| self.operand(field, v))
                    .collect::<Result<_>>()?,
            ),
            CborValue::Null | CborValue::Tag(6, _) => value.clone(),
            CborValue::Text(text) if text.is_empty() => value.clone(),
            // A tagged empty duration or decimal, which SurrealDB can't parse.
            CborValue::Tag(10 | 13, inner) if matches!(&**inner, CborValue::Text(s) if s.is_empty()) => {
                CborValue::Text(String::new())
            }
            _ => {
                let kind = super::declared_kind(&self.table, field);
                let value = match kind {
                    Some("date") => instant_as_date(value),
                    _ => value.clone(),
                };
                let typed = self
                    .table
                    .data_source()
                    .coerce_column_value(&self.table, field, AnySurrealType::from(value.clone()))
                    .map(AnySurrealType::into_value);
                let typed = match typed {
                    Err(e) if kind == Some("duration") => return Err(e),
                    typed => typed.unwrap_or(value),
                };
                // What the column left untyped is sent as a write sends it.
                sendable(field, super::datetimes_as_tag12(typed))?.into_value()
            }
        })
    }

    /// `condition` with the operand [`apply_condition`](Self::apply_condition)
    /// sends, so rows held in memory are judged as the database judged them;
    /// in the carrier forms rows are read in.
    /// `Like` matches the value's own text, so it stays as given.
    pub(super) fn typed_condition(&self, condition: &Condition) -> Condition {
        if condition.op == FilterOp::Like {
            return condition.clone();
        }
        let mut typed = condition.clone();
        let kind = super::declared_kind(&self.table, &condition.column);
        // A refused operand never reached the database; it stays as given.
        if let Ok(operand) = self.operand(&condition.column, &condition.value) {
            typed.value = super::comparable(kind, operand);
        }
        typed
    }

    pub(super) fn apply_condition(&mut self, condition: &Condition) -> Result<()> {
        let field = condition.column.as_str();
        let subject = self
            .condition_subject(field)?
            .ok_or_else(|| error!("Unknown column for condition", field = field))?;
        let value = &condition.value;
        let operand = || self.operand(field, value).map(AnySurrealType::from);
        let expr = match condition.op {
            // SurrealDB orders every duration after null and text, so a
            // cleared filter would match every row with a length.
            FilterOp::Gt | FilterOp::Gte | FilterOp::Lt | FilterOp::Lte
                if is_absent(value) && is_duration(&self.table, field) =>
            {
                surreal_expr!("false")
            }
            FilterOp::Eq => subject.eq(operand()?),
            FilterOp::Ne => subject.ne(operand()?),
            FilterOp::Gt => subject.gt(operand()?),
            FilterOp::Gte => subject.gte(operand()?),
            FilterOp::Lt => subject.lt(operand()?),
            FilterOp::Lte => subject.lte(operand()?),
            // `value` is a CBOR array → a SurrealDB array literal; `field IN [ … ]`.
            FilterOp::InSet => subject.in_(operand()?),
            FilterOp::Is | FilterOp::IsNot => {
                let value = (!value.is_null()).then(operand).transpose()?;
                null_safe(subject, value, condition.op == FilterOp::IsNot)
            }
            // A lowercased `CONTAINS`: a case-insensitive substring match.
            //
            // Not the fuzzy `~`: SurrealDB 3.0 removed those operators (3.2.3
            // answers `Unexpected token '~'`), and fuzzy was never this
            // operator's meaning anyway.
            //
            // The operand is the value's own text, not the coerced operand —
            // on the id column that would have turned the pattern into a Thing
            // and compared a record id against a substring.
            FilterOp::Like => {
                let needle = AnySurrealType::from(CborValue::Text(operand_text(value)));
                surreal_expr!(
                    "string::lowercase(<string>{}) CONTAINS string::lowercase({})",
                    (subject),
                    needle
                )
            }
            // The SurrealDB expression builder has no `NOT IN` combinator, so
            // the operator is refused and the caller filters locally.
            _ => return unsupported(Capability::FilterOps),
        };
        self.table.add_condition(expr);
        Ok(())
    }

    /// Takes a SurrealDB [`Expr`] (`Expression<AnySurrealType>`, the table's
    /// condition type), the type a Rhai `with_condition(...)` expression
    /// lowers to.
    pub(super) fn apply_native_condition(&mut self, condition: NativeCondition) -> Result<()> {
        let condition = condition.downcast::<Expr>().map_err(|other| {
            error!(
                "SurrealDB takes an Expression<AnySurrealType> as a native condition",
                key = other.key()
            )
            .mark_incorrect_usage()
        })?;
        self.table.add_condition(condition);
        Ok(())
    }

    /// Replace the quicksearch condition; `None` drops it.
    pub(super) fn apply_search(&mut self, text: Option<&str>) -> Result<()> {
        let condition = text.map(|text| {
            self.table
                .data_source()
                .search_table_condition(&self.table, text)
        });
        self.current_search_handle = self
            .table
            .replace_temp_condition(self.current_search_handle, condition)?;
        Ok(())
    }

    /// Replace the order; `None` drops it.
    pub(super) fn apply_order(&mut self, order: Option<(&str, SortDirection)>) -> Result<()> {
        let Some((field, dir)) = order else {
            self.table.clear_orders();
            return Ok(());
        };
        self.check_order_column(field)?;
        self.table.clear_orders();
        self.push_order(field, dir)
    }

    /// A tie-breaker after the orders already set: `ORDER BY a, b`.
    pub(super) fn push_order(&mut self, field: &str, dir: SortDirection) -> Result<()> {
        self.check_order_column(field)?;
        let direction = match dir {
            SortDirection::Ascending => TableSortDirection::Ascending,
            SortDirection::Descending => TableSortDirection::Descending,
        };
        self.table.add_order(OrderBy {
            expression: surreal_expr!("{}", (Identifier::new(field))),
            direction,
        });
        Ok(())
    }

    fn check_order_column(&self, field: &str) -> Result<()> {
        if !self.table.columns().contains_key(field) {
            return Err(error!("Unknown column for order", field = field));
        }
        Ok(())
    }

    /// The row just inserted as `thing`, read with the quicksearch lifted: a
    /// new row conforms to the set's conditions, but needn't match the
    /// search text. A row that still can't be read (one outside a native
    /// condition, say) is an error.
    pub(super) async fn read_back(&self, thing: &Thing) -> Result<Record<CborValue>> {
        let mut table = self.table.clone();
        table.replace_temp_condition(self.current_search_handle, None)?;
        table
            .get_value(thing.clone())
            .await?
            .map(|record| super::to_cbor_record(&self.table, record))
            .ok_or_else(|| {
                error!(
                    "inserted row can't be read back through the set",
                    id = thing.to_string()
                )
            })?
    }
}
