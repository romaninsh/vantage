//! `check_durations` over `Converting`, a wrapper on `MockShell` that treats a `duration` column
//! the way a driver must, and over the same store with one thing wrong at a time.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use indexmap::IndexMap;
use vantage_core::{Result, VantageError, error};
use vantage_dataset::Inserted;
use vantage_types::Record;
use vantage_types::temporal::{TAG_DURATION, as_duration, duration};
use vantage_vista::contract::{DurationFixture, Foreign, Stored, check_durations};
use vantage_vista::{
    Capability, Column, ColumnFlag, Condition, FilterOp, Page, TableShell, Vista,
    VistaCapabilities, VistaMetadata, mocks::MockShell,
};

use super::{rec, t};

type Rec = Record<CborValue>;

/// What a store does wrong.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Flaw {
    KeepsWhatItsGiven,
    ClampsAtTheLargest,
    ClampsNegativePatches,
    SortsByClockText,
    ComparesWholeSeconds,
    RoundsUp,
    RefusesFiner,
    CountsNumbersAsSeconds,
    CountsYears,
    TakesRubbishAsZero,
    ReadsEmptyAsZero,
    RefusesNull,
    HidesUnreadable,
    FailsToReadZero,
    DropsTheSign,
    ReturnsWhatItsGiven,
    ShowsRawWindows,
    NeverEndsACursor,
    RefusesWithoutTheColumn,
    RefusesWithoutTheValue,
    HangsOnFresh,
    ClampsTotals,
    CountsNullsInAvg,
}

#[derive(Clone, Copy)]
struct Limits {
    signed: bool,
    smallest: TimeDelta,
    largest: TimeDelta,
}

/// The carrier's own range: memory, redb.
const CARRIER: Limits = Limits {
    signed: true,
    smallest: TimeDelta::nanoseconds(1),
    largest: TimeDelta::MAX,
};
/// SurrealDB.
const UNSIGNED: Limits = Limits {
    signed: false,
    ..CARRIER
};
/// MySQL's `TIME(6)`.
const TIME6: Limits = Limits {
    signed: true,
    smallest: TimeDelta::microseconds(1),
    largest: TimeDelta::seconds(838 * 3600 + 59 * 60 + 59),
};

/// Writes, reads and conditions of `len` as durations, within `limits`.
#[derive(Clone)]
struct Converting {
    inner: Box<dyn TableShell>,
    capabilities: VistaCapabilities,
    limits: Limits,
    flaw: Option<Flaw>,
    /// Refuses `in`, and has no way to write a null.
    no_null_or_in: bool,
    calls: Arc<AtomicUsize>,
}

impl Converting {
    fn has(&self, flaw: Flaw) -> bool {
        self.flaw == Some(flaw)
    }

    fn called(&self) {
        self.calls.fetch_add(1, Ordering::Relaxed);
    }

    fn refuse(&self, value: &CborValue, reason: &str) -> VantageError {
        match self.flaw {
            Some(Flaw::RefusesWithoutTheColumn) => error!(format!("{value:?} {reason}")),
            Some(Flaw::RefusesWithoutTheValue) => error!(format!("`len` {reason}")),
            _ => error!(format!("`len`: {value:?} {reason}")),
        }
    }

    fn cut(&self, d: TimeDelta) -> Result<TimeDelta> {
        if self.limits.smallest == TimeDelta::nanoseconds(1) {
            return Ok(d);
        }
        let nanos = d.num_nanoseconds().unwrap();
        let step = self.limits.smallest.num_nanoseconds().unwrap();
        if nanos % step != 0 && self.has(Flaw::RefusesFiner) {
            return Err(self.refuse(&duration(&d), "is finer than a microsecond"));
        }
        let half = if self.has(Flaw::RoundsUp) {
            nanos.signum() * step / 2
        } else {
            0
        };
        Ok(TimeDelta::nanoseconds((nanos + half) / step * step))
    }

    fn cleared(&self) -> Result<CborValue> {
        if self.has(Flaw::RefusesNull) {
            return Err(self.refuse(&CborValue::Null, "isn't a duration"));
        }
        if self.no_null_or_in {
            return Err(error!("`len` can't be set to null").mark_unsupported());
        }
        Ok(CborValue::Null)
    }

    fn to_store(&self, value: &CborValue) -> Result<CborValue> {
        let read = match value {
            CborValue::Null => return self.cleared(),
            CborValue::Text(s) if s.is_empty() => {
                if !self.has(Flaw::ReadsEmptyAsZero) {
                    return self.cleared();
                }
                Some(TimeDelta::zero())
            }
            CborValue::Text(s) if s == "1y" && self.has(Flaw::CountsYears) => {
                Some(TimeDelta::days(365))
            }
            CborValue::Array(items) if matches!(items[..], [CborValue::Integer(_), _]) => {
                as_duration(&CborValue::Tag(14, Box::new(value.clone())))
            }
            CborValue::Array(items) => {
                let items: Result<Vec<_>> = items.iter().map(|v| self.to_store(v)).collect();
                return items.map(CborValue::Array);
            }
            CborValue::Integer(n) if self.has(Flaw::CountsNumbersAsSeconds) => {
                i64::try_from(*n).ok().map(TimeDelta::seconds)
            }
            CborValue::Text(_) | CborValue::Tag(TAG_DURATION, _)
                if self.has(Flaw::TakesRubbishAsZero) =>
            {
                as_duration(value).or(Some(TimeDelta::zero()))
            }
            other => as_duration(other),
        };
        let mut d = read.ok_or_else(|| self.refuse(value, "isn't a duration"))?;
        if d < TimeDelta::zero() && !self.limits.signed {
            if !self.has(Flaw::DropsTheSign) {
                return Err(self.refuse(value, "is negative"));
            }
            d = d.abs();
        }
        let largest = self.limits.largest;
        if d.abs() > largest {
            if !self.has(Flaw::ClampsAtTheLargest) {
                return Err(self.refuse(value, "is out of range"));
            }
            d = if d < TimeDelta::zero() {
                -largest
            } else {
                largest
            };
        }
        let d = self.cut(d)?;
        Ok(if self.has(Flaw::SortsByClockText) {
            t(&clock(&d))
        } else {
            duration(&d)
        })
    }

    fn value_from_store(&self, value: &CborValue) -> Result<CborValue> {
        match as_duration(value) {
            Some(d) => Ok(duration(&d)),
            None if *value == CborValue::Null || self.has(Flaw::HidesUnreadable) => {
                Ok(CborValue::Null)
            }
            None => Err(self.refuse(value, "isn't a duration")),
        }
    }

    fn record_to_store(&self, record: &Rec) -> Result<Rec> {
        convert(record, |v| self.to_store(v))
    }

    fn record_from_store(&self, record: &Rec) -> Result<Rec> {
        convert(record, |v| self.value_from_store(v))
    }

    /// The record a write reports back.
    fn returned(&self, given: &Rec, stored: Rec) -> Result<Rec> {
        if self.has(Flaw::ReturnsWhatItsGiven) {
            return Ok(given.clone());
        }
        self.record_from_store(&stored)
    }

    fn page(&self, page: Page) -> Result<Page> {
        let rows: Result<Vec<_>> = page
            .rows
            .into_iter()
            .map(|(id, r)| Ok((id, self.record_from_store(&r)?)))
            .collect();
        Ok(Page::new(rows?))
    }

    /// Conditions on `len` with both sides cut to whole seconds.
    fn whole_seconds(&mut self, op: FilterOp, operand: &CborValue) -> Result<()> {
        let seconds = as_duration(operand).unwrap().num_seconds();
        let at = |n: i64| duration(&TimeDelta::seconds(n));
        let conditions = match op {
            FilterOp::Eq => vec![(FilterOp::Gte, seconds), (FilterOp::Lt, seconds + 1)],
            FilterOp::Gt => vec![(FilterOp::Gte, seconds + 1)],
            FilterOp::Lte => vec![(FilterOp::Lt, seconds + 1)],
            op => vec![(op, seconds)],
        };
        for (op, seconds) in conditions {
            self.inner
                .add_condition(&Condition::new("len", op, at(seconds)))?;
        }
        Ok(())
    }
}

/// `record` with its `len` converted.
fn convert(record: &Rec, to: impl Fn(&CborValue) -> Result<CborValue>) -> Result<Rec> {
    record
        .iter()
        .map(|(k, v)| {
            let v = if k == "len" { to(v)? } else { v.clone() };
            Ok((k.clone(), v))
        })
        .collect()
}

/// `HH:MM:SS.ffffff`, which sorts by length only up to 99 hours and above zero.
fn clock(d: &TimeDelta) -> String {
    let sign = if *d < TimeDelta::zero() { "-" } else { "" };
    let d = d.abs();
    let (seconds, micros) = (d.num_seconds(), d.subsec_nanos() / 1000);
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    format!(
        "{sign}{hours:02}:{minutes:02}:{:02}.{micros:06}",
        seconds % 60
    )
}

vantage_vista::forward_table_shell!(Converting, inner, {
    fn capabilities(&self) -> &VistaCapabilities {
        &self.capabilities
    }
    async fn list(&self) -> Result<IndexMap<String, Rec>> {
        self.called();
        self.inner
            .list()
            .await?
            .into_iter()
            .map(|(id, r)| Ok((id, self.record_from_store(&r)?)))
            .collect()
    }
    async fn get(&self, id: &str) -> Result<Option<Rec>> {
        self.called();
        let zero = duration(&TimeDelta::zero());
        match self.inner.get(id).await? {
            Some(r) if self.has(Flaw::FailsToReadZero) && r.get("len") == Some(&zero) => {
                Err(self.refuse(&zero, "isn't a duration"))
            }
            Some(r) => self.record_from_store(&r).map(Some),
            None => Ok(None),
        }
    }
    async fn fetch_window(&self, offset: usize, limit: usize) -> Result<Page> {
        self.called();
        let page = self.inner.fetch_window(offset, limit).await?;
        if self.has(Flaw::ShowsRawWindows) {
            return Ok(page);
        }
        self.page(page)
    }
    /// The token is the offset of the next page.
    async fn fetch_cursor(
        &self,
        token: Option<CborValue>,
        limit: usize,
    ) -> Result<(Page, Option<CborValue>)> {
        self.called();
        let offset = token
            .and_then(|t| usize::try_from(i128::from(t.as_integer()?)).ok())
            .unwrap_or(0);
        let page = self.page(self.inner.fetch_window(offset, limit).await?)?;
        let next = offset + page.rows.len();
        let more = (next as i64) < self.inner.count().await? || self.has(Flaw::NeverEndsACursor);
        Ok((page, more.then(|| CborValue::Integer((next as u64).into()))))
    }
    fn add_condition(&mut self, condition: &Condition) -> Result<()> {
        if condition.column != "len" {
            return self.inner.add_condition(condition);
        }
        if condition.op == FilterOp::InSet && self.no_null_or_in {
            return Err(error!("no `in` here").mark_unsupported());
        }
        let value = self.to_store(&condition.value)?;
        if self.has(Flaw::ComparesWholeSeconds)
            && condition.op != FilterOp::InSet
            && !value.is_null()
        {
            return self.whole_seconds(condition.op, &value);
        }
        self.inner
            .add_condition(&Condition::new("len", condition.op, value))
    }
    async fn insert(
        &self,
        id: Option<&str>,
        record: &Rec,
    ) -> Result<(String, Inserted<CborValue>)> {
        self.called();
        let (id, inserted) = self
            .inner
            .insert(id, &self.record_to_store(record)?)
            .await?;
        Ok((
            id,
            match inserted {
                Inserted::Created(r) => Inserted::Created(self.returned(record, r)?),
                Inserted::Existed(r) => Inserted::Existed(self.record_from_store(&r)?),
                Inserted::Accepted => Inserted::Accepted,
            },
        ))
    }
    async fn replace(&self, id: &str, record: &Rec) -> Result<Rec> {
        self.called();
        let to_store = self.record_to_store(record)?;
        let stored = self.inner.replace(id, &to_store).await?;
        self.returned(record, stored)
    }
    async fn upsert(&self, id: &str, record: &Rec) -> Result<Rec> {
        self.called();
        let to_store = self.record_to_store(record)?;
        let stored = self.inner.upsert(id, &to_store).await?;
        self.returned(record, stored)
    }
    async fn patch(&self, id: &str, partial: &Rec) -> Result<Rec> {
        self.called();
        let lowest = -self.limits.largest;
        let below = |v: &CborValue| as_duration(v).is_some_and(|d| d < lowest);
        let partial = &convert(partial, |v| {
            let clamps = self.has(Flaw::ClampsNegativePatches) && below(v);
            Ok(if clamps { duration(&lowest) } else { v.clone() })
        })?;
        let to_store = self.record_to_store(partial)?;
        let stored = self.inner.patch(id, &to_store).await?;
        self.returned(partial, stored)
    }
});

/// Keeps the last table's store, so `stored` and the seeds reach past the vista.
struct Fixture {
    limits: Limits,
    flaw: Option<Flaw>,
    read_only: bool,
    /// Like SpacetimeDB: no null to write, no `in`, no order, no confined writes.
    few_features: bool,
    calls: Arc<AtomicUsize>,
    store: Mutex<Option<MockShell>>,
}

impl Fixture {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            flaw: None,
            read_only: false,
            few_features: false,
            calls: Arc::default(),
            store: Mutex::new(None),
        }
    }

    fn with(limits: Limits, flaw: Flaw) -> Self {
        Self {
            flaw: Some(flaw),
            ..Self::new(limits)
        }
    }

    fn store(&self) -> MockShell {
        self.store
            .lock()
            .unwrap()
            .clone()
            .expect("fresh() ran first")
    }

    fn seed(&self, id: &str, len: &CborValue) {
        self.store()
            .set_record(id, rec(&[("id", t(id)), ("len", len.clone())]));
    }
}

#[async_trait]
impl DurationFixture for Fixture {
    async fn fresh(&self) -> Vista {
        if self.flaw == Some(Flaw::HangsOnFresh) {
            std::future::pending::<()>().await;
        }
        let orderable =
            |name: &str, kind: &str| Column::new(name, kind).with_flag(ColumnFlag::Orderable);
        let store = MockShell::new().with_metadata(
            VistaMetadata::new()
                .with_column(orderable("id", "String").with_flag(ColumnFlag::Id))
                .with_column(orderable("len", "duration"))
                .with_id_column("id"),
        );
        *self.store.lock().unwrap() = Some(store.clone());
        let vista = Vista::new("task", store);
        if self.flaw == Some(Flaw::KeepsWhatItsGiven) {
            return vista;
        }
        let mut capabilities = (*vista.capabilities()).with(Capability::Cursor);
        let mut missing = Vec::new();
        if self.read_only {
            missing.extend([Capability::Insert, Capability::Update, Capability::Delete]);
        }
        if self.few_features {
            missing.extend([
                Capability::Order,
                Capability::Window,
                Capability::Cursor,
                Capability::ConfineWrites,
            ]);
        }
        for capability in missing {
            capabilities = capabilities.without(capability);
        }
        let (limits, flaw, no_null_or_in) = (self.limits, self.flaw, self.few_features);
        let calls = self.calls.clone();
        vista.map_shell(|inner| Converting {
            inner,
            capabilities,
            limits,
            flaw,
            no_null_or_in,
            calls,
        })
    }

    fn signed(&self) -> bool {
        self.limits.signed
    }

    fn smallest(&self) -> TimeDelta {
        self.limits.smallest
    }

    fn largest(&self) -> TimeDelta {
        self.limits.largest
    }

    async fn stored(&self, _vista: &Vista, id: &str) -> Result<Stored> {
        let row = self.store().get(id).await?.unwrap_or_default();
        Ok(match row.get("len") {
            Some(CborValue::Text(s)) => Stored::Native {
                kind: "clock".to_string(),
                canonical: s.clone(),
            },
            other => Stored::Carrier(other.cloned().unwrap_or(CborValue::Null)),
        })
    }

    async fn seed_foreign(&self, _vista: &Vista) -> Result<Vec<Foreign>> {
        let seconds = |n: i64| duration(&TimeDelta::seconds(n));
        let int = |n: i64| CborValue::Integer(n.into());
        let tagged = |tag: u64, v: CborValue| CborValue::Tag(tag, Box::new(v));
        let half = duration(&TimeDelta::milliseconds(7_200_500));
        let foreign = if self.read_only {
            // `MockShell` compares what it holds, so only the carrier form filters there.
            [7200, 360_000, -300, 2700, -600, 36_000]
                .map(seconds)
                .into_iter()
                .chain([half, CborValue::Null])
                .map(|v| (v.clone(), v))
                .collect()
        } else {
            vec![
                (tagged(14, CborValue::Array(vec![int(7200)])), seconds(7200)),
                (tagged(13, t("10h")), seconds(36_000)),
                (t("PT45M"), seconds(2700)),
                (
                    tagged(
                        TAG_DURATION,
                        CborValue::Map(vec![(int(1), int(7200)), (int(-3), int(500))]),
                    ),
                    half,
                ),
                (CborValue::Null, CborValue::Null),
            ]
        };
        Ok(foreign
            .into_iter()
            .enumerate()
            .map(|(i, (written, reads_as))| {
                self.seed(&format!("f{i}"), &written);
                Foreign::new("len", format!("{written:?}"), reads_as)
            })
            .collect())
    }

    async fn seed_unreadable(&self, _vista: &Vista) -> Result<Option<String>> {
        self.seed("u0", &t("1 mon"));
        Ok(Some("1 mon".to_string()))
    }

    async fn total(&self, _vista: &Vista, op: &str) -> Result<Option<CborValue>> {
        let rows = self.store().list().await?;
        let lengths: Vec<TimeDelta> = rows
            .values()
            .filter_map(|r| as_duration(r.get("len")?))
            .collect();
        let rows = if self.flaw == Some(Flaw::CountsNullsInAvg) {
            rows.len()
        } else {
            lengths.len()
        };
        let sum: TimeDelta = lengths.iter().sum();
        let total = match op {
            "sum" => Some(sum),
            "avg" => Some(sum / rows as i32),
            "min" => lengths.into_iter().min(),
            _ => lengths.into_iter().max(),
        };
        Ok(total.map(|d| match self.flaw {
            Some(Flaw::ClampsTotals) => duration(&d.min(self.limits.largest)),
            _ => duration(&d),
        }))
    }
}

/// What `check_durations` panics with over `fixture`; empty when it passes.
async fn report(fixture: Fixture) -> String {
    match tokio::spawn(async move { check_durations(&fixture).await }).await {
        Ok(()) => String::new(),
        Err(e) => *e.into_panic().downcast::<String>().expect("a report"),
    }
}

/// The names of the probes that fail over `fixture`, in the order they run.
async fn failing(fixture: Fixture) -> Vec<String> {
    report(fixture)
        .await
        .lines()
        .skip(1)
        .map(|line| line.split(':').next().unwrap_or(line).to_string())
        .collect()
}

/// A driver's test has little over 4 seconds for the whole check, and a remote store may take 10
/// ms per call.
#[tokio::test]
async fn mock_durations_contract() {
    let fixture = Fixture::new(TIME6);
    check_durations(&fixture).await;
    let calls = fixture.calls.load(Ordering::Relaxed);
    assert!(calls < 230, "{calls} calls");
}

#[tokio::test]
async fn mock_durations_contract_over_the_whole_range() {
    check_durations(&Fixture::new(CARRIER)).await;
}

#[tokio::test]
async fn mock_durations_contract_without_a_sign() {
    check_durations(&Fixture::new(UNSIGNED)).await;
}

#[tokio::test]
async fn mock_durations_contract_with_few_features() {
    let fixture = Fixture {
        few_features: true,
        ..Fixture::new(CARRIER)
    };
    check_durations(&fixture).await;
}

/// Every write is refused there, so passing also says that nothing was written.
#[tokio::test]
async fn mock_durations_contract_read_only() {
    let fixture = Fixture {
        read_only: true,
        ..Fixture::new(CARRIER)
    };
    check_durations(&fixture).await;
}

/// `fresh` has a deadline too.
#[tokio::test]
async fn mock_durations_catch_a_fixture_that_hangs() {
    assert_eq!(
        failing(Fixture::with(CARRIER, Flaw::HangsOnFresh)).await,
        ["fresh"]
    );
}

#[tokio::test]
async fn mock_durations_name_the_broken_rule() {
    let keeps = [
        "accepted_inputs_normalise",
        "writes_return_canonical",
        "foreign_rows_read_canonical",
        "unreadable_rows_fail_by_name",
        "past_the_largest_is_refused",
        "finer_is_cut",
        "what_isnt_a_duration_is_refused",
        "null_and_empty_clear",
        "conditions_compare_lengths",
        "a_narrowed_set_takes_its_row_back",
    ];
    let vague = [
        "unreadable_rows_fail_by_name",
        "past_the_largest_is_refused",
        "negative_is_refused",
        "what_isnt_a_duration_is_refused",
    ];
    let cases: Vec<(Limits, Flaw, &[&str])> = vec![
        (TIME6, Flaw::KeepsWhatItsGiven, &keeps),
        (
            TIME6,
            Flaw::ClampsAtTheLargest,
            &["past_the_largest_is_refused"],
        ),
        (
            TIME6,
            Flaw::ClampsNegativePatches,
            &["past_the_largest_is_refused"],
        ),
        (
            TIME6,
            Flaw::SortsByClockText,
            &[
                "conditions_compare_lengths",
                "order_follows_length",
                "pages_follow_length",
            ],
        ),
        (
            CARRIER,
            Flaw::ComparesWholeSeconds,
            &["conditions_compare_lengths", "pages_follow_length"],
        ),
        (TIME6, Flaw::RoundsUp, &["finer_is_cut"]),
        (TIME6, Flaw::RefusesFiner, &["finer_is_cut"]),
        (
            CARRIER,
            Flaw::CountsNumbersAsSeconds,
            &[
                "what_isnt_a_duration_is_refused",
                "conditions_compare_lengths",
            ],
        ),
        (
            CARRIER,
            Flaw::CountsYears,
            &["what_isnt_a_duration_is_refused"],
        ),
        (
            TIME6,
            Flaw::TakesRubbishAsZero,
            &[
                "what_isnt_a_duration_is_refused",
                "conditions_compare_lengths",
            ],
        ),
        (
            CARRIER,
            Flaw::ReadsEmptyAsZero,
            &["null_and_empty_clear", "conditions_compare_lengths"],
        ),
        (CARRIER, Flaw::RefusesNull, &["null_and_empty_clear"]),
        (
            CARRIER,
            Flaw::HidesUnreadable,
            &["unreadable_rows_fail_by_name"],
        ),
        (
            CARRIER,
            Flaw::FailsToReadZero,
            &["accepted_inputs_normalise", "edges_round_trip"],
        ),
        (UNSIGNED, Flaw::DropsTheSign, &["negative_is_refused"]),
        (
            CARRIER,
            Flaw::ReturnsWhatItsGiven,
            &["writes_return_canonical"],
        ),
        (
            CARRIER,
            Flaw::ShowsRawWindows,
            &[
                "foreign_rows_read_canonical",
                "unreadable_rows_fail_by_name",
            ],
        ),
        (CARRIER, Flaw::NeverEndsACursor, &["pages_follow_length"]),
        (TIME6, Flaw::ClampsTotals, &["totals_are_exact"]),
        (CARRIER, Flaw::CountsNullsInAvg, &["totals_are_exact"]),
        (UNSIGNED, Flaw::RefusesWithoutTheColumn, &vague),
        (UNSIGNED, Flaw::RefusesWithoutTheValue, &vague),
    ];
    let mut wrong = Vec::new();
    for (limits, flaw, probes) in cases {
        let got = failing(Fixture::with(limits, flaw)).await;
        if got != probes {
            wrong.push(format!("{flaw:?} fails {got:?}, not {probes:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// The probe goes on after it, so the finding has to say which value it was.
#[tokio::test]
async fn mock_durations_show_the_value_that_fails_to_read() {
    let report = report(Fixture::with(CARRIER, Flaw::FailsToReadZero)).await;
    assert!(report.contains("0s fails to read"), "{report}");
}
