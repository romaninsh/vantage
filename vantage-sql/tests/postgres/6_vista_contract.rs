//! `vantage_vista::contract` over PostgreSQL.
//!
//! Requires a running PostgreSQL on `postgres://vantage:vantage@localhost:5433/vantage`.
//! Each test uses its own suffixed tables to avoid collisions.

#![cfg(feature = "vista")]

use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use sqlx::postgres::types::PgInterval;
use vantage_core::error;
use vantage_dataset::prelude::WritableValueSet;
use vantage_expressions::ExprDataSource;
use vantage_sql::postgres::{AnyPostgresType, PostgresDB, pg_ident};
use vantage_table::table::Table;
use vantage_types::EmptyEntity;
use vantage_types::temporal::{TAG_DATE, TAG_INSTANT, TAG_TIME, duration};
use vantage_vista::contract::{
    self, DurationFixture, Foreign, Stored, TemporalFixture, check_durations, check_temporal,
};
use vantage_vista::{Capability, Vista, VistaFactory};

const PG_URL: &str = "postgres://vantage:vantage@localhost:5433/vantage";

/// Clients `alice` and `bob`; orders `o1`, `o2` (alice) and `o3` (bob), in
/// tables named `contract_client_<suffix>` and `contract_orders_<suffix>`.
async fn setup(suffix: &str) -> PostgresDB {
    let db = PostgresDB::connect(PG_URL).await.unwrap();
    let (client, orders) = names(suffix);
    for sql in [
        format!("DROP TABLE IF EXISTS \"{client}\""),
        format!("DROP TABLE IF EXISTS \"{orders}\""),
        format!("CREATE TABLE \"{client}\" (id TEXT PRIMARY KEY, name TEXT NOT NULL)"),
        format!("CREATE TABLE \"{orders}\" (id TEXT PRIMARY KEY, client_id TEXT, total BIGINT)"),
        format!("INSERT INTO \"{client}\" VALUES ('alice','Alice'),('bob','Bob')"),
        format!(
            "INSERT INTO \"{orders}\" VALUES ('o1','alice',10),('o2','alice',20),('o3','bob',30)"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(db.pool())
            .await
            .unwrap();
    }
    db
}

fn names(suffix: &str) -> (String, String) {
    (
        format!("contract_client_{suffix}"),
        format!("contract_orders_{suffix}"),
    )
}

fn orders(db: PostgresDB, suffix: &str) -> Table<PostgresDB, EmptyEntity> {
    Table::<PostgresDB, EmptyEntity>::new(&names(suffix).1, db)
        .with_id_column("id")
        .with_column_of::<String>("client_id")
        .with_column_of::<i64>("total")
}

fn clients(db: PostgresDB, suffix: &str) -> Table<PostgresDB, EmptyEntity> {
    let target = db.clone();
    let suffix_owned = suffix.to_string();
    Table::<PostgresDB, EmptyEntity>::new(&names(suffix).0, db)
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_many("orders", "client_id", move |_| {
            orders(target.clone(), &suffix_owned)
        })
}

#[tokio::test]
async fn postgres_contract_advertised() {
    let db = setup("advertised").await;
    let factory = db.vista_factory();
    let client = factory
        .from_table(clients(db.clone(), "advertised"))
        .unwrap();
    contract::check_advertised(&client).await;
    let orders = factory
        .from_table(orders(db.clone(), "advertised"))
        .unwrap();
    contract::check_advertised_writes(&orders).await;
}

#[tokio::test]
async fn postgres_contract_clone() {
    let db = setup("clone").await;
    let vista = db
        .vista_factory()
        .from_table(orders(db.clone(), "clone"))
        .unwrap();
    contract::check_clone(&vista, "client_id", CborValue::Text("alice".into())).await;
}

/// Each `fresh()` takes the next `contract_temporal_<n>` table, dropped and recreated, so
/// a run leaves at most one table per probe behind.
struct Temporal {
    db: PostgresDB,
    next: AtomicUsize,
}

impl Temporal {
    async fn new() -> Self {
        Self {
            db: PostgresDB::connect(PG_URL).await.unwrap(),
            next: AtomicUsize::new(0),
        }
    }

    async fn exec(&self, sql: String) -> vantage_core::Result<()> {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(self.db.pool())
            .await
            .map_err(|e| {
                error!(
                    "postgres statement failed",
                    sql = sql.clone(),
                    detail = e.to_string()
                )
            })?;
        Ok(())
    }
}

/// `column` rendered by Postgres itself in the carrier's text form; a naive timestamp is a UTC
/// wall clock by convention.
fn canonical_sql(column: &str) -> Option<&'static str> {
    Some(match column {
        "d" => "to_char(d, 'YYYY-MM-DD')",
        "t" => "to_char(DATE '2000-01-01' + t, 'HH24:MI:SS.US')",
        "ts" => "to_char(ts, 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
        "tz" => "to_char(tz AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
        _ => return None,
    })
}

fn tagged(tag: u64, s: &str) -> CborValue {
    CborValue::Tag(tag, Box::new(CborValue::Text(s.into())))
}

#[async_trait]
impl TemporalFixture for Temporal {
    async fn fresh(&self) -> Vista {
        let name = format!(
            "contract_temporal_{}",
            self.next.fetch_add(1, Ordering::SeqCst)
        );
        self.exec(format!("DROP TABLE IF EXISTS \"{name}\""))
            .await
            .unwrap();
        self.exec(format!(
            "CREATE TABLE \"{name}\" (
                id TEXT PRIMARY KEY,
                d DATE,
                t TIME,
                ts TIMESTAMP WITHOUT TIME ZONE,
                tz TIMESTAMPTZ
            )"
        ))
        .await
        .unwrap();
        self.db
            .vista_factory()
            .from_yaml(&format!(
                "name: {name}\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  \
                 d: {{ type: date }}\n  t: {{ type: time }}\n  ts: {{ type: timestamp }}\n  \
                 tz: {{ type: timestamp }}\npostgres:\n  table: {name}\n"
            ))
            .expect("temporal vista loads")
    }

    fn zone_aware(&self) -> bool {
        true
    }

    async fn stored(&self, vista: &Vista, id: &str, column: &str) -> vantage_core::Result<Stored> {
        let render = canonical_sql(column)
            .ok_or_else(|| error!("not a temporal column", column = column.to_string()))?;
        let sql = format!(
            "SELECT pg_typeof({column})::text, {render} FROM \"{}\" WHERE id = $1",
            vista.name()
        );
        let (kind, canonical): (String, Option<String>) =
            sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .fetch_one(self.db.pool())
                .await
                .map_err(|e| {
                    error!(
                        "postgres read failed",
                        sql = sql.clone(),
                        detail = e.to_string()
                    )
                })?;
        Ok(Stored::Native {
            kind,
            canonical: canonical.unwrap_or_default(),
        })
    }

    async fn seed_foreign(&self, vista: &Vista) -> vantage_core::Result<Vec<Foreign>> {
        let instant = |s: &str| tagged(TAG_INSTANT, s);
        // As Odoo and psql write them: naive wall clocks, an offset, short times.
        let foreign = [
            (
                "ts",
                "2026-11-19 16:01:00",
                instant("2026-11-19T16:01:00.000000Z"),
            ),
            (
                "ts",
                "2026-11-19 16:01:00.123456",
                instant("2026-11-19T16:01:00.123456Z"),
            ),
            (
                "tz",
                "2026-11-19 17:01:00+01",
                instant("2026-11-19T16:01:00.000000Z"),
            ),
            ("d", "2026-11-19", tagged(TAG_DATE, "2026-11-19")),
            ("t", "16:01", tagged(TAG_TIME, "16:01:00.000000")),
        ];
        let mut seeded = Vec::new();
        for (i, (column, written, reads_as)) in foreign.into_iter().enumerate() {
            self.exec(format!(
                "INSERT INTO \"{}\" (id, {column}) VALUES ('f{i}', '{written}')",
                vista.name()
            ))
            .await?;
            seeded.push(Foreign::new(column, format!("'{written}'"), reads_as));
        }
        Ok(seeded)
    }
}

#[tokio::test]
async fn postgres_temporal_contract() {
    check_temporal(&Temporal::new().await).await;
}

/// `contract_duration_<n>` tables, as [`Temporal`]'s.
struct Durations(Temporal);

#[async_trait]
impl DurationFixture for Durations {
    async fn fresh(&self) -> Vista {
        let name = format!(
            "contract_duration_{}",
            self.0.next.fetch_add(1, Ordering::SeqCst)
        );
        for sql in [
            format!("DROP TABLE IF EXISTS \"{name}\""),
            format!("CREATE TABLE \"{name}\" (id TEXT PRIMARY KEY, len INTERVAL)"),
        ] {
            self.0.exec(sql).await.unwrap();
        }
        self.0
            .db
            .vista_factory()
            .from_yaml(&format!(
                "name: {name}\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  \
                 len: {{ type: duration }}\npostgres:\n  table: {name}\n"
            ))
            .expect("duration vista loads")
    }

    fn smallest(&self) -> TimeDelta {
        TimeDelta::microseconds(1)
    }

    fn largest(&self) -> TimeDelta {
        TimeDelta::microseconds(i64::MAX)
    }

    /// Months and days are shown as Postgres holds them, so neither passes as hours.
    async fn stored(&self, vista: &Vista, id: &str) -> vantage_core::Result<Stored> {
        let sql = format!("SELECT len FROM \"{}\" WHERE id = $1", vista.name());
        let len: PgInterval = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(self.0.db.pool())
            .await
            .map_err(|e| error!("postgres read failed", detail = e.to_string()))?;
        let micros = len.microseconds;
        Ok(Stored::Native {
            kind: "interval".to_string(),
            canonical: match (len.months, len.days) {
                (0, 0) => format!("{micros}us"),
                (months, days) => format!("{months} months {days} days {micros}us"),
            },
        })
    }

    async fn seed_foreign(&self, vista: &Vista) -> vantage_core::Result<Vec<Foreign>> {
        let foreign = [
            ("02:45:00", TimeDelta::minutes(165)),
            ("1 day 02:00:00", TimeDelta::hours(26)),
            ("2 days", TimeDelta::days(2)),
            ("-1 day +01:00:00", TimeDelta::hours(-23)),
            ("PT-5M", TimeDelta::minutes(-5)),
            ("00:00:00.000001", TimeDelta::microseconds(1)),
        ];
        let mut seeded = Vec::new();
        for (i, (written, reads_as)) in foreign.into_iter().enumerate() {
            self.0
                .exec(format!(
                    "INSERT INTO \"{}\" VALUES ('f{i}', '{written}')",
                    vista.name()
                ))
                .await?;
            seeded.push(Foreign::new(
                "len",
                format!("'{written}'"),
                duration(&reads_as),
            ));
        }
        Ok(seeded)
    }

    async fn seed_unreadable(&self, vista: &Vista) -> vantage_core::Result<Option<String>> {
        let written = "1 mon 3 days 02:00:00";
        self.0
            .exec(format!(
                "INSERT INTO \"{}\" VALUES ('u0', '{written}')",
                vista.name()
            ))
            .await?;
        Ok(Some(written.to_string()))
    }

    async fn total(&self, vista: &Vista, op: &str) -> vantage_core::Result<Option<CborValue>> {
        let table = Table::<PostgresDB, EmptyEntity>::new(vista.name(), self.0.db.clone())
            .with_id_column("id")
            .with_column_of::<TimeDelta>("len");
        let len = table.columns()["len"].clone();
        let total = match op {
            "sum" => table.get_sum(&len).await?,
            "min" => table.get_min(&len).await?,
            "max" => table.get_max(&len).await?,
            _ => {
                self.0
                    .db
                    .aggregate(&table.select_empty(), op, pg_ident("len"))
                    .await?
            }
        };
        Ok(Some(total.into_value()))
    }
}

#[tokio::test]
async fn postgres_durations_contract() {
    let fixture = Durations(Temporal::new().await);
    let vista = fixture.fresh().await;
    for capability in [
        Capability::Insert,
        Capability::Update,
        Capability::FilterOps,
        Capability::Order,
        Capability::Window,
        Capability::ConfineWrites,
    ] {
        assert!(vista.capabilities().has(capability), "{capability:?}");
    }
    let days = TimeDelta::days(106_751_992);
    for (over, given) in [(days, "106751992d"), (-days, "-106751992d")] {
        let over = [("len".to_string(), duration(&over))].into_iter().collect();
        let err = vista.insert_value("over".to_string(), &over).await;
        let err = err.unwrap_err().to_string();
        let wanted = format!(
            "`len`: {given} is outside the range Vantage writes to an `interval`, \
             a 64-bit number of microseconds (about ±106751991 days)"
        );
        assert!(err.contains(&wanted), "{err}");
    }
    check_durations(&fixture).await;
}

/// `infinity` is no length either, and an undeclared column follows the same rules.
#[tokio::test]
async fn an_undeclared_interval_reads_as_a_duration() {
    let db = PostgresDB::connect(PG_URL).await.unwrap();
    let read = |sql: &str| {
        let query = vantage_expressions::Expression::new(sql, vec![]);
        let db = db.clone();
        async move { db.execute(&query).await }
    };
    let cell = |rows: AnyPostgresType| match rows.into_value() {
        CborValue::Array(rows) => match rows.into_iter().next() {
            Some(CborValue::Map(mut cells)) => cells.remove(0).1,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    let day = read("SELECT INTERVAL '1 day 02:00' AS gap").await.unwrap();
    assert_eq!(cell(day), duration(&TimeDelta::hours(26)));
    let list = read("SELECT ARRAY[INTERVAL '26:00', NULL] AS gaps")
        .await
        .unwrap();
    assert_eq!(
        cell(list),
        CborValue::Array(vec![duration(&TimeDelta::hours(26)), CborValue::Null])
    );
    for (sql, value) in [
        (
            "SELECT INTERVAL '14 mons -1 days' AS gap",
            "14 mons -1 days",
        ),
        ("SELECT INTERVAL 'infinity' AS gap", "infinity"),
        ("SELECT INTERVAL '-infinity' AS gap", "-infinity"),
        ("SELECT ARRAY[INTERVAL '1 mon'] AS gap", "1 mon"),
    ] {
        let err = read(sql).await.expect_err(sql).to_string();
        assert!(err.contains("`gap`") && err.contains(value), "{err}");
    }
}
