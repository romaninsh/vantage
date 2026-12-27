//! Lowering a YAML spec onto a SQL table and its Vista metadata, the same
//! for every dialect. The source is a physical table, a `rhai:`-built
//! SELECT, or a `base:` vista's SELECT (which `rhai:` may transform); then
//! come the columns, the id, the references, dotted imports and contained
//! relations.

use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_expressions::{Expression, Expressive, SelectableDataSource};
use vantage_table::source::SelectSource;
use vantage_table::table::spec::spec_references;
use vantage_table::table::{BuildEnv, BuildKind, Table};
use vantage_table::traits::table_source::TableSource;
use vantage_types::EmptyEntity;
use vantage_vista::{ColumnSpec, ReferenceSpec, VistaMetadata, VistaSpec, resolve_base_spec};

use super::{SqlShellDialect, metadata_options};

mod nested;

/// The spec a dialect's factory builds from.
pub(crate) type SpecOf<T> = VistaSpec<
    <T as SqlSpecDialect>::TableExtras,
    <T as SqlSpecDialect>::ColumnExtras,
    <T as SqlSpecDialect>::ReferenceExtras,
>;

/// What a spec's driver block (`sqlite:`, `postgres:`, `mysql:`) says about
/// where the table's rows come from. A spec without the block reads the
/// table its name names.
#[derive(Default)]
pub(crate) struct SourceBlock<'a> {
    pub table: Option<&'a str>,
    pub rhai: Option<&'a str>,
    pub base: Option<&'a str>,
    pub inherit_columns: &'a [String],
    pub inherit_relations: &'a [String],
    /// Observation args, the `args` map a `rhai:` script sees.
    pub args: &'a [(String, String)],
}

/// What lowering a spec asks of a dialect beyond its shell: its YAML driver
/// blocks and its Rhai query engine.
pub(crate) trait SqlSpecDialect:
    SqlShellDialect<
        Value: From<String> + Into<CborValue>,
        Source = SelectSource<<Self as SqlSpecDialect>::Query>,
    > + SelectableDataSource<
        <Self as TableSource>::Value,
        <Self as TableSource>::Condition,
        Select = <Self as SqlSpecDialect>::Query,
    >
{
    type TableExtras: 'static;
    type ColumnExtras: Clone + Default + 'static;
    type ReferenceExtras: 'static;
    /// The dialect's SELECT.
    type Query: Expressive<<Self as TableSource>::Value> + Clone;

    fn source_block(spec: &SpecOf<Self>) -> SourceBlock<'_>;

    /// A spec column as the dialect's typed column, under the physical name
    /// its column block gives.
    fn spec_column(
        name: &str,
        spec: &ColumnSpec<Self::ColumnExtras>,
    ) -> Result<Self::Column<Self::AnyType>>;

    /// Key `key` of JSON column `host`, as text: a `nested_path` column's
    /// read.
    fn nested_read(host: &str, key: &str) -> Expression<<Self as TableSource>::Value>;

    /// `select`, a transform of `base`'s, with each bare name of a base
    /// column saying the unit it is held in.
    fn with_base_units(
        select: Self::Query,
        _base: &Table<Self, EmptyEntity>,
    ) -> Result<Self::Query> {
        Ok(select)
    }

    /// `table`, which reads `select` made from `base`, with each column that
    /// `select` holds in another unit than its type saying so. A dialect with
    /// one unit for each type has none.
    fn with_inherited_units(
        table: Table<Self, EmptyEntity>,
        _base: &Table<Self, EmptyEntity>,
        _select: &Self::Query,
    ) -> Result<Table<Self, EmptyEntity>> {
        Ok(table)
    }

    /// The Rhai script a reference builds its target with, for a dialect
    /// whose reference blocks declare one.
    fn reference_script(_reference: &ReferenceSpec<Self::ReferenceExtras>) -> Option<String> {
        None
    }

    /// Run a `rhai:` script into a SELECT, `base` in scope when given.
    #[cfg(feature = "rhai")]
    fn eval_select(
        code: &str,
        base: Option<Self::Query>,
        args: &[(String, String)],
    ) -> Result<Self::Query>;

    /// Run a column's `expr:` script into its expression, `table` in scope
    /// when given (relation expressions).
    #[cfg(feature = "rhai")]
    fn eval_column_expr(
        code: &str,
        table: Option<Table<Self, EmptyEntity>>,
        env: vantage_rhai::Env,
    ) -> Result<Expression<<Self as TableSource>::Value>>;
}

/// A spec lowered for a dialect's shell.
pub(crate) struct LoweredSpec<T: SqlSpecDialect> {
    pub table: Table<T, EmptyEntity>,
    pub metadata: VistaMetadata,
    /// A `rhai:` or `base:` source is a query, which takes no writes.
    pub read_only: bool,
}

/// Build `spec`'s table and describe it to Vista. Each spec reference, a
/// `references:` entry or a column-level `references:`, is lowered from the
/// spec itself, so its target is the spec name the resolver knows rather
/// than whatever table that spec reads; relations a derived table inherits
/// keep their built table's name.
pub(crate) fn lower_spec<T>(
    spec: &SpecOf<T>,
    db: T,
    env: &BuildEnv<SpecOf<T>, T>,
) -> Result<LoweredSpec<T>>
where
    T: SqlSpecDialect,
    T::Column<T::AnyType>: Expressive<T::Value>,
{
    #[cfg(not(feature = "rhai"))]
    if let Some((relation, _)) = spec
        .references
        .iter()
        .find(|(_, r)| T::reference_script(r).is_some())
    {
        return Err(error!(
            "reference declares a `rhai:` build script but vantage-sql was built without the `rhai` feature",
            vista = spec.name.as_str(),
            relation = relation.as_str()
        ));
    }

    let table = build_spec_table(spec, db, env)?;
    let mut metadata = table.vista_metadata(metadata_options());
    // Only the spec knows a column reads the session (the loader flags it).
    for (name, column) in &spec.columns {
        if column.has_flag(vantage_vista::ColumnFlag::PerSession) {
            metadata = metadata.with_column_flag(name, vantage_vista::ColumnFlag::PerSession);
        }
    }
    for mut lowered in spec_references(spec, &table.id_field_name())? {
        if let Some(code) = spec
            .references
            .get(&lowered.name)
            .and_then(T::reference_script)
        {
            lowered = lowered.with_build_script(code)?;
        }
        metadata = metadata.with_reference(lowered);
    }
    let block = T::source_block(spec);
    let read_only = block.rhai.is_some() || block.base.is_some();
    Ok(LoweredSpec {
        table,
        metadata,
        read_only,
    })
}

/// Build the table `spec` describes, then run `env`'s injector on it. Each
/// `references:` entry rebuilds its target through the resolver at traversal
/// time (see `Table::with_spec_references`).
pub(crate) fn build_spec_table<T>(
    spec: &SpecOf<T>,
    db: T,
    env: &BuildEnv<SpecOf<T>, T>,
) -> Result<Table<T, EmptyEntity>>
where
    T: SqlSpecDialect,
    T::Column<T::AnyType>: Expressive<T::Value>,
{
    let block = T::source_block(spec);
    if let Some(base) = block.base {
        nested::refuse_on_derived::<T>(spec)?;
        return build_derived_table(spec, &block, base, db, env);
    }
    let contained = spec.contained_relations()?;

    let mut table = match block.rhai {
        Some(code) => {
            let select = rhai_select::<T>(code, None, block.args)?;
            Table::from_select(db, spec.name.clone(), select)
        }
        None => Table::new(block.table.unwrap_or(&spec.name), db),
    };

    // Dotted spec columns (`author.name`) are implicit-reference imports, not
    // plain columns: a raw `add_column` would select a nonexistent
    // identifier. They lower through `with_active_columns` below, once the
    // references they traverse are registered.
    for (name, col_spec) in spec.columns.iter().filter(|(n, _)| !n.contains('.')) {
        table.add_spec_column(name, col_spec, env.context(), T::spec_column)?;
    }
    let id = spec.resolve_id_column("id");
    refuse_misplaced_durations::<T>(spec, &id)?;
    table.set_spec_id(&id, &spec.columns)?;

    let mut table = table.with_spec_references(spec, env, build_spec_table::<T>)?;
    for (name, col_spec) in &spec.columns {
        if let Some(code) = &col_spec.expr {
            table = with_expr_column::<T>(table, name, code)?;
        }
    }
    let mut table = nested::with_nested_columns(table, spec, env.context())?;

    if spec.columns.keys().any(|n| n.contains('.')) {
        // Every non-lazy spec column is listed, so the plain set keeps
        // projecting while each dotted name becomes a read-only correlated
        // import aliased under the literal dotted name. So is each host a
        // `nested_path` added.
        let hosts = contained.values().map(|c| c.host_column.as_str());
        let names: Vec<&str> = spec
            .columns
            .iter()
            .filter(|(_, c)| c.lazy.is_none())
            .map(|(n, _)| n.as_str())
            .chain(hosts.filter(|h| !spec.columns.contains_key(*h)))
            .collect();
        table = table.with_active_columns(&names)?;
    }

    let table = table.with_contained_specs(&spec.contained, T::spec_column)?;
    let mut table = nested::with_nested_relations(table, spec, &contained)?;
    env.inject(&spec.name, &mut table, build_spec_table::<T>)?;
    Ok(table)
}

/// A `duration` where the database can't treat it as one is an error: an id
/// is matched as text, and a JSON key's text neither sorts nor adds up by
/// length.
fn refuse_misplaced_durations<T: SqlSpecDialect>(spec: &SpecOf<T>, id: &str) -> Result<()> {
    for (name, column) in &spec.columns {
        if column.col_type.as_deref() != Some("duration") {
            continue;
        }
        let why = if name == id {
            "the id column can't be a `duration`; declare it `string`"
        } else if column.nested_path.is_some() {
            "a `nested_path` column can't be a `duration`, since JSON holds text; declare `int` \
             and store its seconds"
        } else {
            continue;
        };
        return Err(error!(
            format!("`{name}`: {why}"),
            vista = spec.name.as_str(),
            column = name
        ));
    }
    Ok(())
}

/// Build a derived table: resolve `base` eagerly, build its table (injected
/// as [`BuildKind::Base`], so its conditions are in the select the derived
/// table reads), run the optional `rhai:` transform over its `select()`
/// (with `base` in the script's scope), inherit the listed columns and
/// relations, add the spec's own references alongside the inherited ones,
/// and inject the derived table too.
fn build_derived_table<T>(
    spec: &SpecOf<T>,
    block: &SourceBlock<'_>,
    base: &str,
    db: T,
    env: &BuildEnv<SpecOf<T>, T>,
) -> Result<Table<T, EmptyEntity>>
where
    T: SqlSpecDialect,
    T::Column<T::AnyType>: Expressive<T::Value>,
{
    let (_, base_spec) = resolve_base_spec(env.resolver.clone(), base)?;
    let base_env = env.nested(
        base,
        BuildKind::Base {
            derived: spec.name.clone(),
        },
    )?;
    let base_table = build_spec_table(&base_spec, db, &base_env)?;

    let select = match block.rhai {
        Some(code) => {
            let select = rhai_select::<T>(code, Some(base_table.try_select()?), block.args)?;
            T::with_base_units(select, &base_table)?
        }
        None => base_table.try_select()?,
    };
    let table = Table::derive_from_spec(
        &base_table,
        spec,
        select.clone(),
        block.inherit_columns,
        block.inherit_relations,
        env.context(),
        T::spec_column,
    )?;
    refuse_misplaced_durations::<T>(spec, &table.id_field_name())?;
    let table = T::with_inherited_units(table, &base_table, &select)?;
    let mut table = table.with_spec_references(spec, env, build_spec_table::<T>)?;
    for (name, col_spec) in &spec.columns {
        if let Some(code) = &col_spec.expr {
            table = with_expr_column::<T>(table, name, code)?;
        }
    }
    env.inject(&spec.name, &mut table, build_spec_table::<T>)?;
    Ok(table)
}

/// Column `name` as its `expr:` script's expression. The script runs each
/// time a query that includes the column is built, with the table as
/// `table`, so a relation expression's target is built then, never here.
/// [`Table::check_expressions`] runs it once at the load.
#[cfg(feature = "rhai")]
fn with_expr_column<T>(
    table: Table<T, EmptyEntity>,
    name: &str,
    code: &str,
) -> Result<Table<T, EmptyEntity>>
where
    T: SqlSpecDialect,
{
    let code = code.to_string();
    Ok(table.with_try_expression(name, move |table| {
        T::eval_column_expr(&code, Some(table.clone()), vantage_rhai::Env::new())
    }))
}

#[cfg(not(feature = "rhai"))]
fn with_expr_column<T>(
    _table: Table<T, EmptyEntity>,
    name: &str,
    _code: &str,
) -> Result<Table<T, EmptyEntity>>
where
    T: SqlSpecDialect,
{
    Err(error!(
        "column declares an `expr:` script but vantage-sql was built without the `rhai` feature",
        column = name
    ))
}

#[cfg(feature = "rhai")]
fn rhai_select<T: SqlSpecDialect>(
    code: &str,
    base: Option<T::Query>,
    args: &[(String, String)],
) -> Result<T::Query> {
    T::eval_select(code, base, args)
}

#[cfg(not(feature = "rhai"))]
fn rhai_select<T: SqlSpecDialect>(
    _code: &str,
    base: Option<T::Query>,
    _args: &[(String, String)],
) -> Result<T::Query> {
    Err(match base {
        None => error!(
            "vista declares a `rhai:` source but vantage-sql was built without the `rhai` feature"
        ),
        Some(_) => error!(
            "vista declares a `rhai:` transform but vantage-sql was built without the `rhai` feature"
        ),
    })
}
