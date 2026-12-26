//! `vantage_vista::contract::check_temporal` over a live SurrealDB 3
//! (`SURREALDB_URL`, defaults to localhost:8000). The fixture works in a
//! randomised database of its own; every `fresh` call defines a numbered
//! table there.

#![cfg(feature = "vista")]

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use surreal_client::SurrealConnection;
use uuid::Uuid;
use vantage_core::{Result, error};
use vantage_dataset::traits::ReadableValueSet;
use vantage_expressions::ExprDataSource;
use vantage_surrealdb::surreal_expr;
use vantage_surrealdb::surrealdb::SurrealDB;
#[cfg(feature = "rhai")]
use vantage_table::table::Table;
#[cfg(feature = "rhai")]
use vantage_types::EmptyEntity;
use vantage_types::temporal::{TAG_DATE, TAG_INSTANT, TAG_TIME, duration};
use vantage_vista::contract::{
    DurationFixture, Foreign, Stored, TemporalFixture, check_durations, check_temporal,
};
use vantage_vista::{Capability, FilterOp, Vista, VistaFactory};

fn surreal_dsn(database: &str) -> String {
    let base = std::env::var("SURREALDB_URL")
        .unwrap_or_else(|_| "cbor://root:root@localhost:8000/bakery/v2".to_string());
    let (prefix, _) = base.rsplit_once('/').unwrap_or((&base, ""));
    format!("{}/{}", prefix, database)
}

const INSTANT_FORMAT: &str = "%Y-%m-%dT%H:%M:%S.%6fZ";

struct SurrealTemporal {
    db: SurrealDB,
    next: AtomicUsize,
    /// The table of the last `fresh` vista, so `stored` and `seed_foreign`
    /// reach past it.
    table: Mutex<String>,
}

impl SurrealTemporal {
    async fn new() -> Self {
        let database = format!("vista_temporal_{}", Uuid::new_v4().simple());
        let client = SurrealConnection::dsn(surreal_dsn(&database))
            .expect("Invalid SURREALDB_URL DSN")
            .connect()
            .await
            .expect("Failed to connect to SurrealDB");
        Self {
            db: SurrealDB::new(client),
            next: AtomicUsize::new(0),
            table: Mutex::new(String::new()),
        }
    }

    fn table(&self) -> String {
        let table = self.table.lock().unwrap().clone();
        assert!(!table.is_empty(), "fresh() ran first");
        table
    }

    /// A vista over a new, empty table with a text id and `columns`.
    async fn fresh_with(&self, columns: &str) -> Vista {
        let table = format!("event_{}", self.next.fetch_add(1, Ordering::SeqCst));
        let define = format!("DEFINE TABLE {table} SCHEMALESS");
        self.db
            .execute(&surreal_expr!(define.as_str()))
            .await
            .unwrap();
        *self.table.lock().unwrap() = table;
        self.vista(columns)
    }

    /// Another vista over the last `fresh` one's table.
    fn vista(&self, columns: &str) -> Vista {
        let table = self.table();
        self.db
            .vista_factory()
            .from_yaml(&format!(
                "name: {table}\ncolumns:\n  id: {{ type: thing, flags: [id, orderable] }}\n{columns}"
            ))
            .unwrap()
    }
}

#[async_trait]
impl TemporalFixture for SurrealTemporal {
    async fn fresh(&self) -> Vista {
        self.fresh_with(
            "  d: { type: date, flags: [orderable] }\n  \
             t: { type: time, flags: [orderable] }\n  \
             ts: { type: timestamp, flags: [orderable] }\n",
        )
        .await
    }

    /// A datetime is rendered by SurrealQL: `d` as its day when it falls on
    /// midnight UTC, anything else as the instant's UTC wall clock.
    async fn stored(&self, _vista: &Vista, id: &str, column: &str) -> Result<Stored> {
        let table = self.table();
        let c = column;
        let rendered = if column == "d" {
            format!(
                "IF time::floor({c}, 1d) = {c} THEN time::format({c}, '%Y-%m-%d') \
                 ELSE time::format({c}, '{INSTANT_FORMAT}') END"
            )
        } else {
            format!("time::format({c}, '{INSTANT_FORMAT}')")
        };
        let query = format!(
            "SELECT VALUE \
             IF {c} = NONE THEN ['none', ''] \
             ELSE IF type::is_datetime({c}) THEN ['datetime', {rendered}] \
             ELSE IF type::is_string({c}) THEN ['string', {c}] \
             ELSE ['other', <string> {c}] END \
             FROM ONLY {table}:{id}"
        );
        let pair: Vec<String> = self
            .db
            .execute(&surreal_expr!(query.as_str()))
            .await?
            .try_get()
            .ok_or_else(|| error!(format!("{table}:{id}.{column} is not readable as a pair")))?;
        let [kind, value]: [String; 2] = pair
            .try_into()
            .map_err(|p| error!(format!("{table}:{id}.{column} reads {p:?}")))?;
        Ok(match kind.as_str() {
            "datetime" => Stored::Native {
                kind,
                canonical: value,
            },
            "string" => Stored::Text(value),
            other => Stored::Text(format!("<{other}> {value}")),
        })
    }

    async fn seed_foreign(&self, _vista: &Vista) -> Result<Vec<Foreign>> {
        let table = self.table();
        let tag = |n: u64, s: &str| CborValue::Tag(n, Box::new(CborValue::Text(s.to_string())));
        let instant = tag(TAG_INSTANT, "2026-11-19T16:01:00.000000Z");
        let day = tag(TAG_DATE, "2026-11-19");
        let foreign = [
            ("ts", r#"d"2026-11-19T16:01:00Z""#, instant.clone()),
            ("ts", r#""2026-11-19T16:01:00Z""#, instant),
            ("d", r#"d"2026-11-19T00:00:00Z""#, day.clone()),
            ("d", r#""2026-11-19""#, day),
            ("t", r#""16:01""#, tag(TAG_TIME, "16:01:00.000000")),
        ];
        let mut seeded = Vec::new();
        for (i, (column, written, reads_as)) in foreign.into_iter().enumerate() {
            let create = format!("CREATE {table}:f{i} SET {column} = {written}");
            self.db.execute(&surreal_expr!(create.as_str())).await?;
            seeded.push(Foreign::new(column, written, reads_as));
        }
        Ok(seeded)
    }
}

const LEN: &str = "  len: { type: duration, flags: [orderable] }\n";

#[async_trait]
impl DurationFixture for SurrealTemporal {
    async fn fresh(&self) -> Vista {
        self.fresh_with(LEN).await
    }

    fn signed(&self) -> bool {
        false
    }

    fn smallest(&self) -> TimeDelta {
        TimeDelta::nanoseconds(1)
    }

    /// SurrealDB counts seconds in 64 bits, a thousand times further.
    fn largest(&self) -> TimeDelta {
        TimeDelta::MAX
    }

    /// Whole seconds and the nanoseconds left over, since SurrealDB writes a
    /// long duration in years.
    async fn stored(&self, _vista: &Vista, id: &str) -> Result<Stored> {
        let table = self.table();
        let query = format!(
            "SELECT VALUE [type::of(len), \
             <string> duration::secs(len) + 's' + <string> (duration::nanos(len) % 1000000000) + 'ns'] \
             FROM ONLY {table}:{id}"
        );
        let pair: Vec<String> = self
            .db
            .execute(&surreal_expr!(query.as_str()))
            .await?
            .try_get()
            .ok_or_else(|| error!(format!("{table}:{id}.len is not readable as a pair")))?;
        let [kind, canonical]: [String; 2] = pair
            .try_into()
            .map_err(|p| error!(format!("{table}:{id}.len reads {p:?}")))?;
        Ok(Stored::Native { kind, canonical })
    }

    async fn seed_foreign(&self, _vista: &Vista) -> Result<Vec<Foreign>> {
        let table = self.table();
        let millis = |n: i64| duration(&TimeDelta::milliseconds(n));
        let foreign = [
            ("0ns", millis(0)),
            ("2h45m", millis(9_900_000)),
            ("1s500ms", millis(1_500)),
            ("1y", millis(365 * 86_400_000)),
            ("\"45m\"", millis(2_700_000)),
            ("NONE", CborValue::Null),
            ("NULL", CborValue::Null),
        ];
        let mut seeded = Vec::new();
        for (i, (written, reads_as)) in foreign.into_iter().enumerate() {
            let create = format!("CREATE {table}:f{i} SET len = {written}");
            self.db.execute(&surreal_expr!(create.as_str())).await?;
            seeded.push(Foreign::new("len", written, reads_as));
        }
        Ok(seeded)
    }

    /// Longer than a `TimeDelta` goes.
    async fn seed_unreadable(&self, _vista: &Vista) -> Result<Option<String>> {
        let create = format!("CREATE {}:u0 SET len = 400000000000y", self.table());
        self.db.execute(&surreal_expr!(create.as_str())).await?;
        Ok(Some("12614400000000000000s".to_string()))
    }

    /// `table.sum("len")` in an `expr:` column, and the Rust table's own total
    /// where it has one: there is no `get_avg`.
    #[cfg(feature = "rhai")]
    async fn total(&self, _vista: &Vista, op: &str) -> Result<Option<CborValue>> {
        let vista = self.vista(&format!(
            "{LEN}  total: {{ type: duration, expr: 'table.{op}(\"len\")' }}\n"
        ));
        let page = vista.fetch_window(0, 1).await?;
        let scripted = page.rows[0].1["total"].clone();

        let table = Table::<SurrealDB, EmptyEntity>::new(self.table(), self.db.clone())
            .with_id_column("id")
            .with_column_of::<TimeDelta>("len");
        let len = &table["len"];
        let typed = match op {
            "sum" => table.get_sum(len).await?,
            "min" => table.get_min(len).await?,
            "max" => table.get_max(len).await?,
            _ => return Ok(Some(scripted)),
        };
        if *typed.value() != scripted {
            return Err(error!(format!("get_{op} gives {typed}, not {scripted:?}")));
        }
        Ok(Some(scripted))
    }

    #[cfg(not(feature = "rhai"))]
    async fn total(&self, _vista: &Vista, _op: &str) -> Result<Option<CborValue>> {
        Ok(None)
    }
}

#[tokio::test]
async fn surrealdb_temporal_contract() {
    check_temporal(&SurrealTemporal::new().await).await;
}

#[tokio::test]
async fn surrealdb_durations_contract() {
    let fixture = SurrealTemporal::new().await;
    let vista = DurationFixture::fresh(&fixture).await;
    for capability in [
        Capability::Insert,
        Capability::Update,
        Capability::ConfineWrites,
        Capability::FilterOps,
        Capability::Order,
        Capability::Window,
    ] {
        assert!(vista.capabilities().has(capability), "{capability:?}");
    }
    check_durations(&fixture).await;
}

/// SurrealDB orders every duration after null and text, and null before text.
#[tokio::test]
async fn a_blank_length_orders_no_row() {
    let fixture = SurrealTemporal::new().await;
    let vista = DurationFixture::fresh(&fixture).await;
    DurationFixture::seed_foreign(&fixture, &vista)
        .await
        .unwrap();
    let blank = CborValue::Text(String::new());
    let tagged = CborValue::Tag(13, Box::new(blank.clone()));
    for op in [FilterOp::Gt, FilterOp::Gte, FilterOp::Lt, FilterOp::Lte] {
        for value in [CborValue::Null, blank.clone(), tagged.clone()] {
            let label = format!("len {op:?} {value:?}");
            let narrowed = vista.clone().with_condition("len", op, value).unwrap();
            let rows = narrowed.list_values().await.unwrap();
            assert!(rows.is_empty(), "{label}: {rows:?}");
        }
    }
}
