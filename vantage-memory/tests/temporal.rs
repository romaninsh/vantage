//! `vantage_vista::contract::check_temporal` over a memory table, and over the Dio facade
//! (`dio.cached()`) of a memory table. Both read and seed past the vista through the store.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::NaiveDate;
use ciborium::Value as CborValue;
use vantage_core::Result;
use vantage_dataset::traits::ReadableValueSet;
use vantage_diorama::{Cache, Dio, Lens, Loader, LoaderCx};
use vantage_memory::prelude::MemoryOperation;
use vantage_memory::{MemoryDB, MemoryStore, MemoryVistaFactory};
use vantage_table::table::Table;
use vantage_types::{EmptyEntity, Record, temporal};
use vantage_vista::contract::{Foreign, Stored, TemporalFixture, check_temporal};
use vantage_vista::{SortDirection, Vista, VistaFactory};

const EVENT: &str = r#"
name: event
id_column: id
columns:
  id: { type: string, flags: [id, orderable] }
  d: { type: date, flags: [orderable] }
  t: { type: time, flags: [orderable] }
  ts: { type: timestamp, flags: [orderable] }
"#;

fn text(s: &str) -> CborValue {
    CborValue::Text(s.into())
}

fn tag(n: u64, s: &str) -> CborValue {
    CborValue::Tag(n, Box::new(text(s)))
}

async fn copy_whole_master(cx: LoaderCx) -> Result<()> {
    let rows = cx.master().list_values().await?;
    cx.reconcile(rows).await
}

/// A Dio over `master` whose in-memory cache is filled from the master on start.
async fn eager_dio(master: Vista) -> Dio {
    Lens::builder()
        .cache(Cache::memory())
        .loader(Loader::eager(copy_whole_master))
        .build()
        .expect("lens builds")
        .dio(master)
        .build()
        .await
        .expect("dio builds")
}

/// Keeps the last table's store (and Dio, when the vista is its facade), so `stored` and
/// `seed_foreign` reach past the vista.
struct Fixture {
    cached: bool,
    last: Mutex<Option<(MemoryStore, Option<Arc<Dio>>)>>,
}

impl Fixture {
    fn new(cached: bool) -> Self {
        Self {
            cached,
            last: Mutex::new(None),
        }
    }

    fn store(&self) -> MemoryStore {
        let last = self.last.lock().unwrap();
        last.as_ref().expect("fresh() ran first").0.clone()
    }
}

#[async_trait]
impl TemporalFixture for Fixture {
    async fn fresh(&self) -> Vista {
        let store = MemoryStore::new();
        let master = MemoryVistaFactory::new(store.clone())
            .from_yaml(EVENT)
            .expect("event spec builds");
        if !self.cached {
            *self.last.lock().unwrap() = Some((store, None));
            return master;
        }
        let dio = Arc::new(eager_dio(master).await);
        let vista = dio.cached();
        *self.last.lock().unwrap() = Some((store, Some(dio)));
        vista
    }

    async fn stored(&self, _vista: &Vista, id: &str, column: &str) -> Result<Stored> {
        let row = self.store().table("event").get(id);
        let value = row
            .and_then(|r| r.get(column).cloned())
            .unwrap_or(CborValue::Null);
        Ok(Stored::Carrier(value))
    }

    async fn seed_foreign(&self, _vista: &Vista) -> Result<Vec<Foreign>> {
        let day = tag(temporal::TAG_DATE, "2026-11-19");
        let at = tag(temporal::TAG_INSTANT, "2026-11-19T16:01:00.000000Z");
        let foreign = vec![
            (
                "d",
                tag(temporal::TAG_LEGACY_DATE, "2026-11-19"),
                day.clone(),
            ),
            ("d", text("2026-11-19"), day),
            (
                "t",
                text("16:01"),
                tag(temporal::TAG_TIME, "16:01:00.000000"),
            ),
            (
                "ts",
                tag(temporal::TAG_INSTANT, "2026-11-19 16:01:00"),
                at.clone(),
            ),
            (
                "ts",
                tag(temporal::TAG_INSTANT, "2026-11-19T17:01:00+01:00"),
                at,
            ),
        ];
        let table = self.store().table("event");
        let seeded = foreign
            .into_iter()
            .enumerate()
            .map(|(i, (column, written, reads_as))| {
                let row: Record<CborValue> = [(column.to_string(), written.clone())]
                    .into_iter()
                    .collect();
                table.upsert(&format!("f{i}"), row);
                Foreign::new(column, format!("{written:?}"), reads_as)
            })
            .collect();
        // Written behind the cache, so the Dio re-reads its master, as it would after any
        // outside change.
        let dio = self
            .last
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|(_, dio)| dio.clone());
        if let Some(dio) = dio {
            dio.refresh().await?;
        }
        Ok(seeded)
    }
}

/// Text written past the vista sorts by the date, time or instant it is, among tagged ones: `b` and
/// `e` are the same moment, so they keep the order they were written in.
#[tokio::test]
async fn text_sorts_among_tagged_moments() {
    let (date, time, instant) = (
        temporal::TAG_DATE,
        temporal::TAG_TIME,
        temporal::TAG_INSTANT,
    );
    for (column, cells) in [
        (
            "d",
            [
                text("2026-01-03"),
                tag(date, "2026-01-02"),
                text("2026-01-01"),
                tag(date, "2026-01-04"),
                text("2026-01-02"),
            ],
        ),
        (
            "t",
            [
                text("10:00"),
                tag(time, "09:00:00.000000"),
                text("08:00"),
                tag(time, "11:00:00.000000"),
                text("09:00"),
            ],
        ),
        (
            "ts",
            [
                text("2026-01-02 10:00:00"),
                tag(instant, "2026-01-02T09:00:00.000000Z"),
                text("2026-01-02T12:00:00+04:00"),
                tag(instant, "2026-01-02T11:00:00.000000Z"),
                text("2026-01-02T10:00:00+01:00"),
            ],
        ),
    ] {
        let store = MemoryStore::new();
        let vista = MemoryVistaFactory::new(store.clone()).from_yaml(EVENT);
        for (id, cell) in ["c", "b", "a", "d", "e"].into_iter().zip(cells) {
            let row = [(column.to_string(), cell)].into_iter().collect();
            store.table("event").upsert(id, row);
        }
        let vista = vista.unwrap();
        for (dir, wanted) in [
            (SortDirection::Ascending, ["a", "b", "e", "c", "d"]),
            (SortDirection::Descending, ["d", "c", "b", "e", "a"]),
        ] {
            let sorted = vista.clone().with_order(column, dir).unwrap();
            let ids: Vec<_> = sorted.list_values().await.unwrap().into_keys().collect();
            assert_eq!(ids, wanted, "{column} {dir:?}");
        }
    }
}

/// It keeps its place after every date, as text, and the rows come back as they were stored.
#[tokio::test]
async fn text_that_is_no_date_does_not_fail_a_sort() {
    let store = MemoryStore::new();
    let day = tag(temporal::TAG_DATE, "2026-01-02");
    let cells = [text("soon"), day, text("2026-01-01")];
    for (id, cell) in ["c", "b", "a"].into_iter().zip(cells.clone()) {
        let row = [("d".to_string(), cell)].into_iter().collect();
        store.table("event").upsert(id, row);
    }
    let mut table = Table::<MemoryDB, EmptyEntity>::new("event", MemoryDB::from_store(store))
        .with_id_column("id")
        .with_column_of::<Option<NaiveDate>>("d");
    table.add_order(table["d"].clone().ascending());
    let rows = table.list_values().await.unwrap();
    let rows: Vec<_> = rows.iter().map(|(id, r)| (&**id, r["d"].value())).collect();
    let [soon, day, first] = &cells;
    assert_eq!(rows, [("a", first), ("b", day), ("c", soon)]);
}

#[tokio::test]
async fn memory_temporal_contract() {
    check_temporal(&Fixture::new(false)).await;
}

#[tokio::test]
async fn diorama_temporal_contract() {
    check_temporal(&Fixture::new(true)).await;
}
