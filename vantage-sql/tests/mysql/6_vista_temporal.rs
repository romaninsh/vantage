//! `vantage_vista::contract::check_temporal` over MySQL, on a vista built from YAML with declared
//! `date`, `time` and `timestamp` columns.
//!
//! Requires a running MySQL on `mysql://vantage:vantage@localhost:3306/vantage`.

#![cfg(feature = "vista")]

use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_dataset::prelude::*;
use vantage_sql::mysql::MysqlDB;
use vantage_table::table::Table;
use vantage_types::temporal::{TAG_DATE, TAG_INSTANT, TAG_TIME, duration};
use vantage_types::{EmptyEntity, Record};
use vantage_vista::contract::{
    DurationFixture, Foreign, Stored, TemporalFixture, check_durations, check_temporal,
};
use vantage_vista::{Capability, FilterOp, Vista, VistaFactory};

const MYSQL_URL: &str = "mysql://vantage:vantage@localhost:3306/vantage";

struct Fixture {
    db: MysqlDB,
    tables: AtomicUsize,
}

impl Fixture {
    async fn new() -> Self {
        Self {
            db: MysqlDB::connect(MYSQL_URL).await.unwrap(),
            tables: AtomicUsize::new(0),
        }
    }

    async fn execute(&self, sql: &str) -> Result<()> {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(self.db.pool())
            .await
            .map_err(|e| error!(format!("{sql}: {e}")))?;
        Ok(())
    }
}

#[async_trait]
impl TemporalFixture for Fixture {
    async fn fresh(&self) -> Vista {
        let name = format!("temporal_{}", self.tables.fetch_add(1, Ordering::SeqCst));
        for sql in [
            format!("DROP TABLE IF EXISTS `{name}`"),
            format!(
                "CREATE TABLE `{name}` (
                    id VARCHAR(64) PRIMARY KEY,
                    d DATE NULL,
                    t TIME(6) NULL,
                    ts DATETIME(6) NULL,
                    tz TIMESTAMP(6) NULL
                )"
            ),
        ] {
            self.execute(&sql).await.unwrap();
        }
        self.db
            .vista_factory()
            .from_yaml(&format!(
                "name: {name}\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  \
                 d: {{ type: date }}\n  t: {{ type: time }}\n  ts: {{ type: timestamp }}\n  \
                 tz: {{ type: timestamp }}\nmysql:\n  table: {name}\n"
            ))
            .unwrap()
    }

    fn zone_aware(&self) -> bool {
        true
    }

    /// `TIMESTAMP` holds 1970-01-01 to 2038-01-19 only.
    fn zone_aware_full_range(&self) -> bool {
        false
    }

    async fn stored(&self, vista: &Vista, id: &str, column: &str) -> Result<Stored> {
        let (kind, render) = match column {
            "d" => ("DATE", "DATE_FORMAT(d, '%Y-%m-%d')"),
            "t" => ("TIME(6)", "TIME_FORMAT(t, '%H:%i:%s.%f')"),
            "ts" => ("DATETIME(6)", "DATE_FORMAT(ts, '%Y-%m-%dT%H:%i:%s.%fZ')"),
            "tz" => (
                "TIMESTAMP(6)",
                "DATE_FORMAT(CONVERT_TZ(tz, @@session.time_zone, '+00:00'), '%Y-%m-%dT%H:%i:%s.%fZ')",
            ),
            other => return Err(error!(format!("the table has no temporal column {other}"))),
        };
        let sql = format!("SELECT {render} FROM `{}` WHERE id = ?", vista.name());
        let canonical: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(self.db.pool())
            .await
            .map_err(|e| error!(format!("{sql}: {e}")))?;
        Ok(match canonical {
            Some(canonical) => Stored::Native {
                kind: kind.to_string(),
                canonical,
            },
            None => Stored::Carrier(CborValue::Null),
        })
    }

    async fn seed_foreign(&self, vista: &Vista) -> Result<Vec<Foreign>> {
        let tag = |n: u64, s: &str| CborValue::Tag(n, Box::new(CborValue::Text(s.to_string())));
        let foreign = [
            (
                "ts",
                "'2026-11-19 16:01:00'",
                tag(TAG_INSTANT, "2026-11-19T16:01:00.000000Z"),
            ),
            (
                "ts",
                "'2026-11-19 16:01:00.123456'",
                tag(TAG_INSTANT, "2026-11-19T16:01:00.123456Z"),
            ),
            ("d", "'2026-11-19'", tag(TAG_DATE, "2026-11-19")),
            ("t", "'16:01'", tag(TAG_TIME, "16:01:00.000000")),
        ];
        let mut seeded = Vec::new();
        for (i, (column, literal, reads_as)) in foreign.into_iter().enumerate() {
            self.execute(&format!(
                "INSERT INTO `{}` (id, {column}) VALUES ('f{i}', {literal})",
                vista.name()
            ))
            .await?;
            seeded.push(Foreign::new(
                column,
                format!("{literal} in {column}"),
                reads_as,
            ));
        }
        Ok(seeded)
    }
}

#[tokio::test]
async fn mysql_temporal_contract() {
    check_temporal(&Fixture::new().await).await;
}

/// `duration_<n>` tables, as [`Fixture`]'s.
struct Durations(Fixture);

impl Durations {
    async fn new() -> Self {
        Self(Fixture::new().await)
    }

    async fn table(&self, name: &str, len: &str) {
        for sql in [
            format!("DROP TABLE IF EXISTS `{name}`"),
            format!("CREATE TABLE `{name}` (id VARCHAR(64) PRIMARY KEY, len {len} NULL)"),
        ] {
            self.0.execute(&sql).await.unwrap();
        }
    }

    /// `len` of type `len` over table `name`, with `more` columns.
    fn vista(&self, name: &str, len: &str, more: &str) -> Vista {
        self.0
            .db
            .vista_factory()
            .from_yaml(&format!(
                "name: {name}\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  \
                 len: {len}\n{more}mysql:\n  table: {name}\n"
            ))
            .unwrap()
    }
}

fn longest() -> TimeDelta {
    TimeDelta::seconds(838 * 3600 + 59 * 60 + 59)
}

#[async_trait]
impl DurationFixture for Durations {
    async fn fresh(&self) -> Vista {
        let name = format!("duration_{}", self.0.tables.fetch_add(1, Ordering::SeqCst));
        self.table(&name, "TIME(6)").await;
        self.vista(&name, "{ type: duration }", "")
    }

    fn smallest(&self) -> TimeDelta {
        TimeDelta::microseconds(1)
    }

    fn largest(&self) -> TimeDelta {
        longest()
    }

    async fn stored(&self, vista: &Vista, id: &str) -> Result<Stored> {
        let sql = format!(
            "SELECT CAST(len AS CHAR) FROM `{}` WHERE id = ?",
            vista.name()
        );
        let canonical: String = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(self.0.db.pool())
            .await
            .map_err(|e| error!(format!("{sql}: {e}")))?;
        Ok(Stored::Native {
            kind: "TIME(6)".to_string(),
            canonical,
        })
    }

    async fn seed_foreign(&self, vista: &Vista) -> Result<Vec<Foreign>> {
        let foreign = [
            ("'02:45'", TimeDelta::minutes(165)),
            ("'100:00:00'", TimeDelta::hours(100)),
            ("'1 02:00:00'", TimeDelta::hours(26)),
            ("'-00:05:00'", TimeDelta::minutes(-5)),
            ("'-00:00:00.5'", TimeDelta::milliseconds(-500)),
            ("'00:00:00.000001'", TimeDelta::microseconds(1)),
            ("'838:59:59'", longest()),
        ];
        let mut seeded = Vec::new();
        for (i, (literal, reads_as)) in foreign.into_iter().enumerate() {
            self.0
                .execute(&format!(
                    "INSERT INTO `{}` VALUES ('f{i}', {literal})",
                    vista.name()
                ))
                .await?;
            seeded.push(Foreign::new("len", literal, duration(&reads_as)));
        }
        Ok(seeded)
    }

    /// `avg` has no table method: callers write it as an expression column.
    async fn total(&self, vista: &Vista, op: &str) -> Result<Option<CborValue>> {
        let table = Table::<MysqlDB, EmptyEntity>::new(vista.name(), self.0.db.clone())
            .with_id_column("id")
            .with_column_of::<TimeDelta>("len");
        let len = table.columns()["len"].clone();
        let total = match op {
            "sum" => table.get_sum(&len).await?,
            "min" => table.get_min(&len).await?,
            "max" => table.get_max(&len).await?,
            _ => {
                let avg = "  avg: { type: duration, expr: 'table.avg(\"len\")' }\n";
                let rows = self.vista(vista.name(), "{ type: duration }", avg);
                let row = rows.get_some_value().await?;
                return Ok(Some(row.map_or(CborValue::Null, |(_, r)| r["avg"].clone())));
            }
        };
        Ok(Some(total.into_value()))
    }
}

#[tokio::test]
async fn mysql_durations_contract() {
    let fixture = Durations::new().await;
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
    check_durations(&fixture).await;
}

/// MySQL itself would store 838:59:59 in some modes, so the driver refuses first.
#[tokio::test]
async fn a_duration_past_the_range_changes_no_row() {
    let fixture = Durations::new().await;
    let name = "duration_range";
    fixture.table(name, "TIME(6)").await;
    let mut vista = fixture.vista(name, "{ type: duration }", "");
    let row = |length: TimeDelta| Record::from_iter([("len".to_string(), duration(&length))]);
    let id = |id: &str| id.to_string();
    let hour = row(TimeDelta::hours(1));
    vista.insert_value(id("a"), &hour).await.unwrap();
    let barely = longest() + TimeDelta::microseconds(1);
    for (over, given) in [
        (barely, "838:59:59.000001"),
        (-barely, "-838:59:59.000001"),
        (TimeDelta::days(40), "960:00:00"),
    ] {
        let refused = [
            vista.insert_value(id("b"), &row(over)).await.err(),
            vista.patch_value(id("a"), &row(over)).await.err(),
            vista.replace_value(id("a"), &row(over)).await.err(),
            vista
                .add_condition("len", FilterOp::Lt, duration(&over))
                .err(),
        ];
        for err in refused {
            let err = err.expect("refused").to_string();
            let wanted =
                format!("`len`: {given} is outside the range of MySQL's `TIME`, ±838:59:59");
            assert!(err.contains(&wanted), "{err}");
        }
    }
    let rows = vista.list_values().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows["a"]["len"], hour["len"]);
}

/// `CAST(… AS TIME)` would store the digits, 20000 for 2h.
#[tokio::test]
async fn a_duration_is_never_stored_as_a_number() {
    let fixture = Durations::new().await;
    let name = "duration_in_bigint";
    fixture.table(name, "BIGINT").await;
    let vista = fixture.vista(name, "{ type: duration }", "");
    let id = |id: &str| id.to_string();
    let hours = Record::from_iter([("len".to_string(), duration(&TimeDelta::hours(2)))]);
    let empty = Record::from_iter([("len".to_string(), CborValue::Null)]);
    vista.insert_value(id("a"), &empty).await.unwrap();
    let rows = [(id("b"), hours.clone())].into_iter().collect();
    for err in [
        vista.insert_value(id("b"), &hours).await.err(),
        vista.patch_value(id("a"), &hours).await.err(),
        vista.replace_value(id("a"), &hours).await.err(),
        vista.import_values(&rows).await.err(),
    ] {
        let err = err.expect("refused").to_string();
        assert!(err.contains("`len`") || err.contains("'len'"), "{err}");
    }
    let rows = vista.list_values().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows["a"]["len"], CborValue::Null);
}

/// A `TIME` column is a time of day unless it's declared a duration, and one it can't be is an
/// error, not a null.
#[tokio::test]
async fn a_time_column_stays_a_time_of_day() {
    let fixture = Durations::new().await;
    let name = "duration_time_of_day";
    fixture.table(name, "TIME(6)").await;
    let insert = |id: &str, len: &str| format!("INSERT INTO `{name}` VALUES ('{id}', '{len}')");
    fixture.0.execute(&insert("a", "16:01")).await.unwrap();
    let time = CborValue::Tag(
        TAG_TIME,
        Box::new(CborValue::Text("16:01:00.000000".into())),
    );
    let vistas = ["{ type: time }", "{}"].map(|len| fixture.vista(name, len, ""));
    for vista in &vistas {
        let rows = vista.list_values().await.unwrap();
        assert_eq!(rows["a"]["len"], time);
    }
    for held in ["100:00:00", "-00:05:00"] {
        fixture
            .0
            .execute(&format!("DELETE FROM `{name}`"))
            .await
            .unwrap();
        fixture.0.execute(&insert("a", held)).await.unwrap();
        for vista in &vistas {
            let err = vista.list_values().await.unwrap_err().to_string();
            assert!(err.contains("`len`") && err.contains(held), "{err}");
        }
    }
}
