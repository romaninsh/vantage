//! `vantage_vista::contract` over `AggregateShell`: the master Vista of a
//! derived Dio, grouping a mock source by `status`.

mod support;

use std::sync::Mutex;

use async_trait::async_trait;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_diorama::Dio;
use vantage_diorama::aggregate::{Aggregation as _, GroupBy, Max, Reduce};
use vantage_types::Record;
use vantage_types::temporal::duration;
use vantage_vista::contract::{DurationFixture, Foreign, Stored};
use vantage_vista::{Column, Vista, contract, mocks::MockShell};

use support::aggregate::{DEBOUNCE, int, master, record, source, text};

/// Groups `open` (two rows), `done` and `held` (one row each), so the
/// derived set has three rows and `orders == 1` keeps two of them.
async fn derived() -> Dio {
    let shell = master(&[("status", "String")]);
    for (id, status) in [("a", "open"), ("b", "open"), ("c", "done"), ("d", "held")] {
        shell.set_record(id, record(&[("status", text(status))]));
    }
    let orders = Reduce::new(vec![Column::new("orders", "i64")], |_key, rows, _schema| {
        let mut out = Record::new();
        out.insert("orders".to_string(), int(rows.len() as i64));
        out
    });
    let src = source(shell).await;
    src.aggregate(GroupBy::column("status", orders))
        .await
        .expect("derived dio")
}

/// The longest `len` of each `id`, over a source whose rows the fixture changes. A derived set
/// takes no writes, so the contract reads, filters, sorts and pages what is seeded.
#[derive(Default)]
struct Durations(Mutex<Option<(MockShell, Dio, Dio)>>);

#[async_trait]
impl DurationFixture for Durations {
    async fn fresh(&self) -> Vista {
        let shell = master(&[("len", "duration")]);
        let src = source(shell.clone()).await;
        let longest = Reduce::new(
            vec![Column::new("len", "duration")],
            |_key, rows, schema| {
                let rows = rows.iter().enumerate();
                let rows = rows.map(|(i, row)| (i.to_string(), (*row).clone()));
                let len = Max::of("len").compute(&rows.collect(), schema);
                record(&[("len", len)])
            },
        );
        let derived = src
            .aggregate(GroupBy::column("id", longest))
            .await
            .expect("derived dio");
        let vista = Vista::clone(derived.master());
        *self.0.lock().unwrap() = Some((shell, src, derived));
        vista
    }

    fn smallest(&self) -> TimeDelta {
        TimeDelta::nanoseconds(1)
    }

    fn largest(&self) -> TimeDelta {
        TimeDelta::MAX
    }

    async fn stored(&self, _vista: &Vista, id: &str) -> Result<Stored> {
        Err(error!(format!("nothing writes row {id} to a derived set")))
    }

    /// In the carrier form, the only one a source's driver hands on.
    async fn seed_foreign(&self, vista: &Vista) -> Result<Vec<Foreign>> {
        let (shell, src, _) = self.0.lock().unwrap().clone().expect("fresh() ran");
        let minutes = |n: i64| TimeDelta::minutes(n);
        let half_past_two = minutes(120) + TimeDelta::milliseconds(500);
        let lengths = [
            half_past_two,
            minutes(6000),
            minutes(-5),
            minutes(45),
            minutes(120),
            minutes(-10),
            minutes(600),
        ];
        let cells = lengths.iter().map(duration).chain([CborValue::Null]);
        let mut seeded = Vec::new();
        for (i, len) in cells.enumerate() {
            let id = format!("f{i}");
            shell.set_record(&id, record(&[("id", text(&id)), ("len", len.clone())]));
            seeded.push(Foreign::new("len", format!("{len:?}"), len));
        }
        src.refresh().await?;
        while vista.count().await? < seeded.len() as i64 {
            tokio::time::sleep(DEBOUNCE / 8).await;
        }
        Ok(seeded)
    }

    /// `facade_durations_contract` covers the totals.
    async fn total(&self, _vista: &Vista, _op: &str) -> Result<Option<CborValue>> {
        Ok(None)
    }
}

#[tokio::test]
async fn aggregate_durations_contract() {
    contract::check_durations(&Durations::default()).await;
}

#[tokio::test]
async fn aggregate_contract_advertised() {
    contract::check_advertised(derived().await.master()).await;
}

#[tokio::test]
async fn aggregate_contract_clone() {
    contract::check_clone(derived().await.master(), "orders", int(1)).await;
}
