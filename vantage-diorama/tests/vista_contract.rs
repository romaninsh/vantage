//! `vantage_vista::contract` over the Dio facade (`dio.cached()`), mastered by
//! in-memory SQLite, a master that can page, order, search and filter. The
//! facade advertises only what it answers itself, whatever the master can do.

use std::sync::Mutex;

use async_trait::async_trait;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_core::Result;
use vantage_dataset::traits::ReadableValueSet as _;
use vantage_diorama::Dio;
use vantage_diorama::aggregate::{Avg, Max, Min, Sum};
use vantage_memory::{MemoryStore, MemoryVistaFactory};
use vantage_sql::sqlite::SqliteDB;
use vantage_table::table::Table;
use vantage_types::EmptyEntity;
use vantage_types::temporal::duration;
use vantage_vista::contract::{DurationFixture, Foreign, Stored};
use vantage_vista::{Capability, Vista, VistaFactory as _, contract};

mod support;

/// Products `p1`..`p3`, two of them in category `drink`.
async fn master() -> vantage_vista::Vista {
    let db = SqliteDB::connect("sqlite::memory:").await.unwrap();
    for sql in [
        "CREATE TABLE product (id TEXT PRIMARY KEY, name TEXT, category TEXT)",
        "INSERT INTO product VALUES ('p1','Tea','drink'),('p2','Cake','food'),('p3','Coffee','drink')",
    ] {
        sqlx::query(sql).execute(db.pool()).await.unwrap();
    }
    let table = Table::<SqliteDB, EmptyEntity>::new("product", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_column_of::<String>("category");
    db.vista_factory().from_table(table).unwrap()
}

/// A Dio whose in-memory cache is filled from the master on start.
async fn dio() -> Dio {
    support::eager_dio(master().await).await
}

#[tokio::test]
async fn facade_contract_advertised() {
    contract::check_advertised(&dio().await.cached()).await;
}

#[tokio::test]
async fn facade_contract_advertised_writes() {
    contract::check_advertised_writes(&dio().await.cached()).await;
}

#[tokio::test]
async fn facade_contract_clone() {
    let dio = dio().await;
    contract::check_clone(&dio.cached(), "category", CborValue::Text("drink".into())).await;
}

/// A memory table with a duration column under a Dio, whose facade is what the contract writes and
/// reads. It keeps the last one's store.
#[derive(Default)]
struct Durations(Mutex<Option<(MemoryStore, Dio)>>);

impl Durations {
    fn last(&self) -> (MemoryStore, Dio) {
        self.0.lock().unwrap().clone().expect("fresh() ran")
    }
}

#[async_trait]
impl DurationFixture for Durations {
    async fn fresh(&self) -> Vista {
        let store = MemoryStore::new();
        let master = MemoryVistaFactory::new(store.clone())
            .from_yaml(
                "name: task\nid_column: id\ncolumns:\n  id: { type: string, flags: [id] }\n  \
                 len: { type: duration }\n",
            )
            .expect("the master builds");
        let dio = support::eager_dio(master).await;
        let facade = dio.cached();
        *self.0.lock().unwrap() = Some((store, dio));
        facade
    }

    fn smallest(&self) -> TimeDelta {
        TimeDelta::nanoseconds(1)
    }

    fn largest(&self) -> TimeDelta {
        TimeDelta::MAX
    }

    async fn stored(&self, _facade: &Vista, id: &str) -> Result<Stored> {
        let row = self.last().0.table("task").get(id);
        let len = row.and_then(|r| r.get("len").cloned());
        Ok(Stored::Carrier(len.unwrap_or(CborValue::Null)))
    }

    /// The cache holds what a refresh reads from the master.
    async fn seed_foreign(&self, _facade: &Vista) -> Result<Vec<Foreign>> {
        let (store, dio) = self.last();
        let surreal = CborValue::Array(vec![7200.into(), 500_000_000.into()]);
        let foreign = [
            (CborValue::Tag(14, Box::new(surreal)), 7_200_500),
            (CborValue::Text("PT45M".into()), 2_700_000),
        ];
        let mut seeded = Vec::new();
        for (i, (written, millis)) in foreign.into_iter().enumerate() {
            seed(&store, &format!("f{i}"), written.clone());
            let reads_as = duration(&TimeDelta::milliseconds(millis));
            seeded.push(Foreign::new("len", format!("{written:?}"), reads_as));
        }
        dio.refresh().await?;
        Ok(seeded)
    }

    async fn total(&self, _facade: &Vista, op: &str) -> Result<Option<CborValue>> {
        let (_, dio) = self.last();
        let total = match op {
            "sum" => dio.value_scenery(Sum::of("len")).open().await?,
            "avg" => dio.value_scenery(Avg::of("len")).open().await?,
            "min" => dio.value_scenery(Min::of("len")).open().await?,
            _ => dio.value_scenery(Max::of("len")).open().await?,
        };
        Ok(total.value())
    }
}

fn seed(store: &MemoryStore, id: &str, len: CborValue) {
    let row = [("len".to_string(), len)].into_iter().collect();
    store.table("task").upsert(id, row);
}

#[tokio::test]
async fn facade_durations_contract() {
    contract::check_durations(&Durations::default()).await;
}

/// The contract asks each read to fail over a cell that can't be read. A Dio's reads take what its
/// cache holds, which such a row never enters: loading it is what fails.
#[tokio::test]
async fn an_unreadable_duration_fails_the_load_by_name() -> Result<()> {
    let fixture = Durations::default();
    let facade = fixture.fresh().await;
    let (store, dio) = fixture.last();
    seed(&store, "u0", CborValue::Text("1 mon".into()));
    let err = dio.refresh().await.expect_err("fails").to_string();
    assert!(err.contains("`len`") && err.contains("1 mon"), "{err}");
    assert!(facade.get_value("u0").await?.is_none());
    Ok(())
}

/// The facade evaluates search and operator conditions itself, so it
/// advertises both; it advertises nothing it would refuse.
#[tokio::test]
async fn facade_capability_set() {
    let facade = dio().await.cached();
    let mut advertised: Vec<Capability> = facade.capabilities().iter().collect();
    advertised.sort_by_key(|c| format!("{c:?}"));
    let mut expected = vec![
        Capability::Insert,
        Capability::Update,
        Capability::Delete,
        Capability::DeleteAll,
        Capability::Subscribe,
        Capability::Search,
        Capability::FilterOps,
        Capability::Order,
        Capability::Window,
        Capability::ConfineWrites,
    ];
    expected.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(advertised, expected);
}
