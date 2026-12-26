//! `CsvVistaFactory` — typed-table and YAML entry points, plus the
//! `VistaFactory` trait impl. CSV is read-only, so the factory advertises
//! no write capability.

use chrono::{DateTime, NaiveDate, NaiveTime, TimeDelta, Utc};
use vantage_core::{Result, error};
use vantage_table::column::core::Column as TableColumn;
use vantage_table::table::{BuildEnv, Table, TableInjector, VistaMetadataOptions};
use vantage_types::{EmptyEntity, Entity};
use vantage_vista::{BuildContext, Capability, NoExtras, Vista, VistaCapabilities, VistaFactory};

use crate::csv::Csv;
use crate::type_system::AnyCsvType;
use crate::vista::source::CsvTableShell;
use crate::vista::spec::{CsvColumnExtras, CsvTableExtras, CsvVistaSpec};

pub struct CsvVistaFactory {
    csv: Csv,
    injector: Option<TableInjector<Csv>>,
}

impl CsvVistaFactory {
    pub fn new(csv: Csv) -> Self {
        Self {
            csv,
            injector: None,
        }
    }

    /// Attach a build injector, run on every table built from a spec. CSV
    /// specs declare no references and the factory has no spec resolver, so
    /// the injector's table builder always errors here. A table handed to
    /// [`from_table`](Self::from_table) is the caller's and is wrapped as it
    /// is.
    pub fn with_injector(mut self, injector: TableInjector<Csv>) -> Self {
        self.injector = Some(injector);
        self
    }

    /// Wrap a typed table as a Vista. Column metadata is harvested from the
    /// table; reads go through `Table`.
    pub fn from_table<E>(&self, table: Table<Csv, E>) -> Result<Vista>
    where
        E: Entity<AnyCsvType> + 'static,
    {
        let metadata = table.vista_metadata(VistaMetadataOptions {
            references: true,
            ..VistaMetadataOptions::default()
        });
        let name = table.table_name().to_string();
        let any_table = table.into_entity::<EmptyEntity>();
        let shell = CsvTableShell::new(any_table, csv_capabilities(), metadata);
        Ok(Vista::new(name, shell))
    }

    /// Build a `Table<Csv, EmptyEntity>` from a spec. Each column is added
    /// with its YAML-declared type; `csv.source` becomes the column's alias
    /// so `read_csv` knows which CSV header to read from.
    pub fn table_from_spec(&self, spec: &CsvVistaSpec) -> Result<Table<Csv, EmptyEntity>> {
        self.table_from_spec_in(spec, &BuildContext::default())
    }

    fn table_from_spec_in(
        &self,
        spec: &CsvVistaSpec,
        cx: &BuildContext,
    ) -> Result<Table<Csv, EmptyEntity>> {
        let env = BuildEnv::root(&spec.name, None, self.injector.clone()).with_context(cx.clone());
        build_csv_table(spec, self.csv.clone(), &env)
    }
}

/// The table `spec` describes over the files under `csv`'s base directory,
/// then run through `env`'s injector.
fn build_csv_table(
    spec: &CsvVistaSpec,
    csv: Csv,
    env: &BuildEnv<CsvVistaSpec, Csv>,
) -> Result<Table<Csv, EmptyEntity>> {
    let csv_path = if spec.driver.csv.path.is_absolute() {
        spec.driver.csv.path.clone()
    } else {
        csv.base_dir().join(&spec.driver.csv.path)
    };
    let stem = csv_path
        .file_stem()
        .ok_or_else(|| error!("csv.path must point to a file", path = csv_path.display()))?
        .to_string_lossy()
        .to_string();
    let parent = csv_path
        .parent()
        .ok_or_else(|| error!("csv.path must have a parent", path = csv_path.display()))?
        .to_path_buf();

    let id_column = spec.resolve_id_column("id");
    let csv = Csv::new(parent).with_id_column(&id_column);
    if let Some(name) = spec
        .columns
        .iter()
        .find_map(|(name, c)| c.nested_path.as_ref().map(|_| name))
    {
        return Err(error!(format!(
            "column {name}: nested_path isn't supported by CSV"
        )));
    }
    let mut table = Table::<Csv, EmptyEntity>::new(stem, csv);
    table.add_spec_columns(&spec.columns, env.context(), build_column)?;
    table.set_spec_id_field(&id_column)?;
    env.inject(&spec.name, &mut table, build_csv_table)?;
    Ok(table)
}

impl VistaFactory for CsvVistaFactory {
    type TableExtras = CsvTableExtras;
    type ColumnExtras = CsvColumnExtras;
    type ReferenceExtras = NoExtras;

    fn build_from_spec(&self, spec: CsvVistaSpec) -> Result<Vista> {
        self.build_from_spec_in(spec, &BuildContext::default())
    }

    fn build_from_spec_in(&self, spec: CsvVistaSpec, cx: &BuildContext) -> Result<Vista> {
        let vista_name = spec.name.clone();
        let table = self.table_from_spec_in(&spec, cx)?;
        Ok(self.from_table(table)?.with_name(vista_name))
    }
}

/// What the CSV shell implements: in-memory windows over the filtered rows,
/// and traversal. No write is advertised, so the Vista refuses every write.
fn csv_capabilities() -> VistaCapabilities {
    [Capability::Window, Capability::Traverse]
        .into_iter()
        .collect()
}

/// The `csv.source` block names the CSV header to read.
pub(crate) fn build_column(
    name: &str,
    col_spec: &vantage_vista::ColumnSpec<CsvColumnExtras>,
) -> Result<TableColumn<AnyCsvType>> {
    let header = col_spec.driver.csv.as_ref().and_then(|b| b.source.clone());
    TableColumn::from_spec(name, col_spec, header, column_for_type)
}

/// Runtime type dispatch — YAML type alias to `Column<T>` (then erased to
/// `Column<AnyCsvType>` for storage). New aliases should land in both
/// `column_for_type` and the typed-table convenience macros.
pub(crate) fn column_for_type(name: &str, ty: &str) -> Result<TableColumn<AnyCsvType>> {
    let col: TableColumn<AnyCsvType> = match ty {
        "int" | "integer" | "i64" | "i32" => {
            TableColumn::from_column(TableColumn::<i64>::new(name))
        }
        "float" | "double" | "f64" | "f32" => {
            TableColumn::from_column(TableColumn::<f64>::new(name))
        }
        "bool" | "boolean" => TableColumn::from_column(TableColumn::<bool>::new(name)),
        // CSV has no byte-count cell: it reads as text.
        "string" | "text" | "str" | "bytes" => {
            TableColumn::from_column(TableColumn::<String>::new(name))
        }
        // Text in any accepted form, read as the carrier value (see `crate::temporal`).
        "date" => TableColumn::from_column(TableColumn::<NaiveDate>::new(name)),
        "time" => TableColumn::from_column(TableColumn::<NaiveTime>::new(name)),
        "timestamp" => TableColumn::from_column(TableColumn::<DateTime<Utc>>::new(name)),
        "duration" => TableColumn::from_column(TableColumn::<TimeDelta>::new(name)),
        "json" => TableColumn::from_column(TableColumn::<serde_json::Value>::new(name)),
        other => {
            return Err(error!(
                "Unknown YAML column type",
                column = name,
                ty = other.to_string()
            ));
        }
    };
    Ok(col)
}
