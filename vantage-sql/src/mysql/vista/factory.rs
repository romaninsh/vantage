//! `MysqlVistaFactory` — typed-table and YAML entry points. MySQL advertises
//! read, write, order, search, windowed reads, native conditions,
//! transactional import and traversal (scripted references with `rhai`); a
//! query-sourced vista is read-only.
//!
//! This file holds the factory and what spec lowering asks of MySQL;
//! `assemble` wraps a table as a Vista and implements `VistaFactory`, and
//! `scripting` hosts the Rhai scripts.

mod assemble;
#[cfg(feature = "rhai")]
mod scripting;

use std::sync::Arc;

use indexmap::IndexMap;
use vantage_core::Result;
use vantage_expressions::{Expression, Expressive as _, ExpressiveEnum};
use vantage_table::column::core::Column as TableColumn;
use vantage_table::conditions::unquote_identifier;
use vantage_table::table::{BuildEnv, Table, TableInjector};
use vantage_table::traits::column_like::ColumnLike as _;
use vantage_types::{EmptyEntity, Entity};
use vantage_vista::{BuildContext, ColumnSpec, ReferenceSpec, SpecResolver, Vista};

use crate::declared::is_duration;
use crate::mysql::MysqlDB;
use crate::mysql::duration::{self, Unit};
use crate::mysql::statements::MysqlSelect;
use crate::mysql::types::AnyMysqlType;
use crate::mysql::vista::spec::{
    MysqlColumnExtras, MysqlReferenceExtras, MysqlTableExtras, MysqlVistaSpec,
};
use crate::primitives::identifier::ident;
use crate::primitives::json_extract::json_extract;
use crate::sql_vista::{
    SourceBlock, SqlSpecDialect, build_spec_table, column_for_type, is_query_sourced,
    metadata_options, source_block,
};

#[derive(Clone)]
pub struct MysqlVistaFactory {
    db: MysqlDB,
    resolver: Option<Arc<dyn SpecResolver<MysqlVistaSpec>>>,
    injector: Option<TableInjector<MysqlDB>>,
}

impl MysqlVistaFactory {
    pub fn new(db: MysqlDB) -> Self {
        Self {
            db,
            resolver: None,
            injector: None,
        }
    }

    /// Attach a build injector, run on every table built from a spec: the
    /// root, each reference target when traversed, each `base:` table, and
    /// the tables a script's `table(name)` builds. A table handed to
    /// [`from_table`](Self::from_table) is the caller's and is wrapped as it
    /// is.
    pub fn with_injector(mut self, injector: TableInjector<MysqlDB>) -> Self {
        self.injector = Some(injector);
        self
    }

    fn env(&self, key: &str, cx: &BuildContext) -> BuildEnv<MysqlVistaSpec, MysqlDB> {
        BuildEnv::root(key, self.resolver.clone(), self.injector.clone()).with_context(cx.clone())
    }

    /// Attach a spec resolver, which finds a YAML spec by table name so
    /// references and `base:` can rebuild their tables from the live spec.
    /// Without it, a traversal yields a column-less target `Table` and the
    /// next query fails loudly.
    pub fn with_resolver(mut self, resolver: Arc<dyn SpecResolver<MysqlVistaSpec>>) -> Self {
        self.resolver = Some(resolver);
        self
    }

    pub fn from_table<E>(&self, table: Table<MysqlDB, E>) -> Result<Vista>
    where
        E: Entity<AnyMysqlType> + 'static,
    {
        let name = table.table_name().to_string();
        let metadata = table.vista_metadata(metadata_options());
        let read_only = is_query_sourced(table.source());
        Ok(self.wrap(table, name, metadata, read_only))
    }

    /// Build a `Table<MysqlDB, EmptyEntity>` from a spec, resolving any
    /// `references:` against the attached resolver.
    pub fn table_from_spec(&self, spec: &MysqlVistaSpec) -> Result<Table<MysqlDB, EmptyEntity>> {
        let env = self.env(&spec.name, &BuildContext::default());
        build_spec_table(spec, self.db.clone(), &env)
    }
}

/// The column a select's field reads, when it is only a column, and the name
/// the select gives it.
fn field_parts(field: &Expression<AnyMysqlType>) -> (Option<String>, Option<String>) {
    let column = |expr: &Expression<AnyMysqlType>| {
        let last = expr.template.rsplit('.').next()?;
        unquote_identifier(last).filter(|_| expr.parameters.is_empty())
    };
    match (field.template.as_str(), field.parameters.as_slice()) {
        ("{} AS {}", [ExpressiveEnum::Nested(value), ExpressiveEnum::Nested(name)]) => {
            (column(value), column(name))
        }
        (_, []) => match field.template.split_once(" AS ") {
            Some((value, name)) => (
                column(&Expression::new(value, vec![])),
                column(&Expression::new(name, vec![])),
            ),
            None => (column(field), column(field)),
        },
        _ => (None, None),
    }
}

impl SqlSpecDialect for MysqlDB {
    type TableExtras = MysqlTableExtras;
    type ColumnExtras = MysqlColumnExtras;
    type ReferenceExtras = MysqlReferenceExtras;
    type Query = MysqlSelect;

    fn source_block(spec: &MysqlVistaSpec) -> SourceBlock<'_> {
        match &spec.driver.mysql {
            Some(block) => source_block!(block),
            None => SourceBlock::default(),
        }
    }

    /// The `mysql.column` block names the physical column.
    fn spec_column(
        name: &str,
        spec: &ColumnSpec<MysqlColumnExtras>,
    ) -> Result<TableColumn<AnyMysqlType>> {
        let physical = spec
            .driver
            .mysql
            .as_ref()
            .and_then(|b| b.column.clone())
            .or_else(|| spec.nested_path.clone());
        TableColumn::from_spec(name, spec, physical, column_for_type)
    }

    /// MySQL's JSON functions answer in a binary collation, which reads back
    /// as bytes and matches case-sensitively; the cast makes it text.
    fn nested_read(host: &str, key: &str) -> Expression<AnyMysqlType> {
        let read = json_extract(ident(host), vec![key.to_string()]).expr();
        Expression::new("CAST({} AS CHAR)", vec![ExpressiveEnum::Nested(read)])
    }

    /// `sql::ident("len")` in the transform is a column of the table the base
    /// reads or, past the fields and `WHERE`, the select's own alias.
    fn with_base_units(
        mut select: MysqlSelect,
        base: &Table<MysqlDB, EmptyEntity>,
    ) -> Result<MysqlSelect> {
        let mut columns: IndexMap<String, Unit> = IndexMap::new();
        for (name, column) in base.columns() {
            match base.try_expression_column(name)? {
                // Inherited from the base's own base.
                Some(expr) => {
                    if let [ExpressiveEnum::Nested(held)] = expr.parameters.as_slice()
                        && let (Some(held), _) = field_parts(held)
                    {
                        columns.insert(held, duration::unit(&expr));
                    }
                }
                None if is_duration(column.get_type()) => {
                    columns.insert(column.alias().unwrap_or(name).to_string(), Unit::Length);
                }
                None => {}
            }
        }
        let joined = !select.joins.is_empty();
        let of_column = |text: &str| {
            let (owner, name) = match text.rsplit_once('.') {
                Some((owner, name)) => (unquote_identifier(owner), name),
                None => (None, text),
            };
            let is_other = joined && owner.is_some_and(|owner| owner != base.table_name());
            let name = unquote_identifier(name).filter(|_| !is_other);
            Ok(name
                .and_then(|name| columns.get(&name).copied())
                .unwrap_or(Unit::Plain))
        };
        for field in &mut select.fields {
            // A column passed on as it is keeps its name;
            // `with_inherited_units` knows it by that.
            if field_parts(field).0.is_none() {
                *field = duration::with_units(field.clone(), &of_column)?;
            }
        }
        for condition in &mut select.where_conditions {
            *condition = duration::with_units(condition.clone(), &of_column)?;
        }
        let aliases: IndexMap<String, Unit> = select
            .fields
            .iter()
            .filter_map(|field| match field_parts(field) {
                (Some(_), _) => None,
                (None, name) => Some((name?, duration::unit(field))),
            })
            .collect();
        let of_alias = |text: &str| match unquote_identifier(text).as_ref() {
            Some(name) if aliases.get(name) == Some(&Unit::Unknown) => {
                Err(duration::unknown(base.table_name(), name))
            }
            Some(name) if aliases.contains_key(name) => Ok(aliases[name]),
            _ => of_column(text),
        };
        for condition in &mut select.having {
            *condition = duration::with_units(condition.clone(), &of_alias)?;
        }
        // A name alone sorts the same without its unit, and MariaDB refuses
        // an alias inside an expression.
        let formulas = select
            .order_by
            .iter_mut()
            .filter(|(by, _)| !by.parameters.is_empty());
        for (by, _) in formulas {
            *by = duration::with_units(by.clone(), &of_alias)?;
        }
        Ok(select)
    }

    /// A total is a number in the derived table too, so its column is an
    /// expression that says it is one.
    fn with_inherited_units(
        mut table: Table<MysqlDB, EmptyEntity>,
        base: &Table<MysqlDB, EmptyEntity>,
        select: &MysqlSelect,
    ) -> Result<Table<MysqlDB, EmptyEntity>> {
        let of_base = |name: &str| -> Result<Unit> {
            let expr = base.try_expression_column(name)?;
            Ok(expr.map_or(Unit::Plain, |expr| duration::unit(&expr)))
        };
        let names: Vec<String> = table.columns().keys().cloned().collect();
        for name in names {
            let field = select.fields.iter().find_map(|field| {
                let (value, held_as) = field_parts(field);
                (held_as.as_deref() == Some(name.as_str()))
                    .then_some((duration::unit(field), value))
            });
            let unit = match field {
                // The base's own column, passed on by its name.
                Some((Unit::Plain, Some(column))) => of_base(&column)?,
                Some((unit, _)) => unit,
                None => of_base(&name)?,
            };
            let held = ident(&name).expr();
            let held = match unit {
                Unit::Plain => continue,
                Unit::Length => duration::length(held),
                Unit::Total => duration::total(held),
                Unit::Unknown => {
                    return Err(duration::unknown(table.table_name(), &name));
                }
            };
            table = table.with_expression(&name, move |_| held.clone());
        }
        Ok(table)
    }

    fn reference_script(reference: &ReferenceSpec<MysqlReferenceExtras>) -> Option<String> {
        reference.driver.mysql.as_ref()?.rhai.clone()
    }

    #[cfg(feature = "rhai")]
    fn eval_column_expr(
        code: &str,
        table: Option<Table<Self, vantage_types::EmptyEntity>>,
        env: vantage_rhai::Env,
    ) -> Result<
        vantage_expressions::Expression<
            <Self as vantage_table::traits::table_source::TableSource>::Value,
        >,
    > {
        crate::mysql::vista::rhai_source::eval_column_expr(code, table, env)
    }

    #[cfg(feature = "rhai")]
    fn eval_select(
        code: &str,
        base: Option<MysqlSelect>,
        args: &[(String, String)],
    ) -> Result<MysqlSelect> {
        crate::mysql::vista::rhai_source::eval_to_select_args(code, base, args)
    }
}
