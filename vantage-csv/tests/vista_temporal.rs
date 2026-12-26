//! `vantage_vista::contract::check_temporal` over a CSV file per table, with `d`, `t` and `ts`
//! declared `date`, `time` and `timestamp`, and `check_durations` over one with `len` declared
//! `duration`.

#![cfg(feature = "vista")]

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_csv::Csv;
use vantage_dataset::traits::ReadableValueSet;
use vantage_table::table::Table;
use vantage_types::{EmptyEntity, temporal};
use vantage_vista::contract::{
    DurationFixture, Foreign, Stored, TemporalFixture, check_durations, check_temporal,
};
use vantage_vista::{Capability, FilterOp, Vista, VistaFactory};

static TABLES: AtomicUsize = AtomicUsize::new(0);

/// A new file `event.csv` with only a header, and the vista over it. `columns` are its YAML
/// lines after `id`.
fn event(header: &str, columns: &str) -> (PathBuf, Vista) {
    let dir = std::env::temp_dir().join(format!(
        "vantage-csv-temporal-{}-{}",
        std::process::id(),
        TABLES.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("event.csv");
    std::fs::write(&file, format!("{header}\n")).unwrap();
    let yaml = format!(
        "name: event\ncolumns:\n  id: {{ type: string, flags: [id] }}\n{columns}csv:\n  path: {}\n",
        file.display()
    );
    let vista = Csv::new(dir).vista_factory().from_yaml(&yaml).unwrap();
    (file, vista)
}

fn append(file: &PathBuf, line: &str) -> Result<()> {
    let mut out = std::fs::OpenOptions::new()
        .append(true)
        .open(file)
        .map_err(|e| error!(e.to_string()))?;
    writeln!(out, "{line}").map_err(|e| error!(e.to_string()))
}

/// Keeps the last table's file, so `stored` and `seed_foreign` reach past the vista.
struct Fixture {
    file: Mutex<Option<PathBuf>>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            file: Mutex::new(None),
        }
    }

    fn file(&self) -> PathBuf {
        self.file
            .lock()
            .unwrap()
            .clone()
            .expect("fresh() ran first")
    }
}

#[async_trait]
impl TemporalFixture for Fixture {
    async fn fresh(&self) -> Vista {
        let columns = "  d: { type: date }\n  t: { type: time }\n  ts: { type: timestamp }\n";
        let (file, vista) = event("id,d,t,ts", columns);
        *self.file.lock().unwrap() = Some(file);
        vista
    }

    async fn stored(&self, _vista: &Vista, id: &str, column: &str) -> Result<Stored> {
        let file = self.file();
        let mut reader = csv::Reader::from_path(&file).map_err(|e| error!(e.to_string()))?;
        let headers = reader.headers().map_err(|e| error!(e.to_string()))?.clone();
        let at = |name: &str| {
            headers
                .iter()
                .position(|h| h == name)
                .ok_or_else(|| error!(format!("no column {name} in {}", file.display())))
        };
        let (id_at, column_at) = (at("id")?, at(column)?);
        for row in reader.records() {
            let row = row.map_err(|e| error!(e.to_string()))?;
            if row.get(id_at) == Some(id) {
                return Ok(Stored::Text(
                    row.get(column_at).unwrap_or_default().to_string(),
                ));
            }
        }
        Err(error!(format!("row {id} is not in {}", file.display())))
    }

    async fn seed_foreign(&self, _vista: &Vista) -> Result<Vec<Foreign>> {
        let instant = |s: &str| tagged(temporal::TAG_INSTANT, s);
        let foreign = [
            (
                "ts",
                "2026-11-19T16:01:00Z",
                instant("2026-11-19T16:01:00.000000Z"),
            ),
            (
                "ts",
                "2026-11-19 16:01:00",
                instant("2026-11-19T16:01:00.000000Z"),
            ),
            (
                "ts",
                "2026-11-19 16:01:00.5",
                instant("2026-11-19T16:01:00.500000Z"),
            ),
            ("d", "2026-11-19", tagged(temporal::TAG_DATE, "2026-11-19")),
            ("t", "16:01", tagged(temporal::TAG_TIME, "16:01:00.000000")),
        ];
        let mut seeded = Vec::new();
        for (i, (column, written, reads_as)) in foreign.into_iter().enumerate() {
            let cells: Vec<&str> = ["d", "t", "ts"]
                .iter()
                .map(|c| if *c == column { written } else { "" })
                .collect();
            append(&self.file(), &format!("f{i},{}", cells.join(",")))?;
            seeded.push(Foreign::new(column, written, reads_as));
        }
        Ok(seeded)
    }
}

fn tagged(tag: u64, s: &str) -> CborValue {
    CborValue::Tag(tag, Box::new(CborValue::Text(s.to_string())))
}

/// A file takes no writes, so the contract reads, filters and pages over the seeded rows.
#[async_trait]
impl DurationFixture for Fixture {
    async fn fresh(&self) -> Vista {
        let (file, vista) = event("id,len", "  len: { type: duration }\n");
        *self.file.lock().unwrap() = Some(file);
        vista
    }

    fn smallest(&self) -> TimeDelta {
        TimeDelta::nanoseconds(1)
    }

    fn largest(&self) -> TimeDelta {
        TimeDelta::MAX
    }

    async fn stored(&self, _vista: &Vista, id: &str) -> Result<Stored> {
        Err(error!(format!("nothing writes row {id} to a CSV file")))
    }

    async fn seed_foreign(&self, _vista: &Vista) -> Result<Vec<Foreign>> {
        let foreign = [
            ("2h0.5s", 7_200_500),
            ("100:00:00", 360_000_000),
            ("-PT5M", -300_000),
            ("0.75h", 2_700_000),
            ("PT2H", 7_200_000),
            ("-10m", -600_000),
            ("10h", 36_000_000),
        ];
        let mut seeded = Vec::new();
        for (i, (written, millis)) in foreign.into_iter().enumerate() {
            append(&self.file(), &format!("f{i},{written}"))?;
            let reads_as = temporal::duration(&TimeDelta::milliseconds(millis));
            seeded.push(Foreign::new("len", written, reads_as));
        }
        append(&self.file(), &format!("f{},", seeded.len()))?;
        seeded.push(Foreign::new("len", "an empty cell", CborValue::Null));
        Ok(seeded)
    }

    async fn seed_unreadable(&self, _vista: &Vista) -> Result<Option<String>> {
        append(&self.file(), "u0,90")?;
        Ok(Some("90".to_string()))
    }

    /// `Csv` answers every total with an error.
    async fn total(&self, _vista: &Vista, _op: &str) -> Result<Option<CborValue>> {
        Ok(None)
    }
}

#[test]
fn a_filter_value_that_doesnt_read_is_the_callers_mistake() {
    let (_, mut vista) = event(
        "id,d,len",
        "  d: { type: date }\n  len: { type: duration }\n",
    );
    for column in ["d", "len"] {
        let refused = vista.add_condition(column, FilterOp::Eq, "soon");
        let error = refused.expect_err(column);
        assert!(error.is_invalid_value(), "{error}");
        assert!(error.message().contains(column), "{error}");
    }
}

#[tokio::test]
async fn csv_temporal_contract() {
    check_temporal(&Fixture::new()).await;
}

/// A CSV cell holds text, so only a column of one duration has it read as a length.
#[tokio::test]
async fn a_column_of_several_durations_keeps_its_text() {
    let (file, _) = event("id,rest,pause,laps", "");
    append(&file, "1,120m,60m,2h 45m").unwrap();
    let csv = Csv::new(file.parent().unwrap());
    let events = Table::<Csv, EmptyEntity>::new("event", csv)
        .with_id_column("id")
        .with_column_of::<Option<TimeDelta>>("rest")
        .with_column_of::<std::time::Duration>("pause")
        .with_column_of::<Vec<TimeDelta>>("laps");
    let row = events.get_value("1").await.unwrap().unwrap();
    assert_eq!(row["pause"].value(), "PT1H");
    assert_eq!(row["rest"].value(), "PT2H");
    assert_eq!(row["laps"].value(), "2h 45m");
}

#[tokio::test]
async fn csv_durations_contract() {
    let fixture = Fixture::new();
    let vista = DurationFixture::fresh(&fixture).await;
    let has = |c: Capability| vista.capabilities().has(c);
    assert!(has(Capability::Window));
    for missing in [
        Capability::Insert,
        Capability::Update,
        Capability::FilterOps,
        Capability::Order,
    ] {
        assert!(!has(missing), "{missing:?}");
    }
    check_durations(&fixture).await;
}
