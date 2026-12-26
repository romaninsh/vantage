//! Durations reach the store and come back in the carrier form of
//! [`vantage_types::temporal`], whatever form they were written in and whoever wrote them, and
//! compare and order by length.

use std::future::Future;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::TimeDelta;
use tokio::time::timeout;
use vantage_core::{Result, VantageError, error};
use vantage_dataset::traits::{ReadableValueSet, WritableValueSet};
use vantage_types::Record;
use vantage_types::temporal::{
    TAG_DURATION, as_duration, duration, format_duration, format_duration_iso, parse_duration,
};

use super::Probe;
use super::temporal::{Foreign, Stored};
use super::transactions::{PROBE_DEADLINE, ensure};
use crate::{Capability, CborValue, FilterOp, SortDirection, Vista};

type Rec = Record<CborValue>;

const LEN: &str = "len";
const SECOND: i128 = 1_000_000_000;
/// The whole check's time, so its one panic lands before nextest's 5 s kill.
const CHECK_BUDGET: Duration = Duration::from_millis(4500);

#[async_trait]
pub trait DurationFixture: Send + Sync {
    /// A new, empty table with a text id and `len` (duration).
    async fn fresh(&self) -> Vista;
    /// Whether the store holds negative durations. Where it doesn't, writing one must be refused.
    fn signed(&self) -> bool {
        true
    }
    /// The store's precision. A finer value is cut to it, towards zero.
    fn smallest(&self) -> TimeDelta;
    /// The longest value the store takes, at least ten days and a whole number of
    /// [`smallest`](Self::smallest); one step more is refused. A signed store takes its negative
    /// too. `TimeDelta::MAX` for a store that goes further than the carrier.
    fn largest(&self) -> TimeDelta;
    /// `len` of row `id`, read past the vista. `Native` renders it in any form `parse_duration`
    /// reads, such as the store's own `26:00:00`. A store whose type has separate parts (Postgres
    /// keeps months, days and microseconds) must render them separately, as `1 day 02:00:00`, so
    /// that a day part can't pass as 24 hours. `Text` must be ISO 8601, `PT26H`; a store whose
    /// convention is another text form says so with `Native`.
    async fn stored(&self, vista: &Vista, id: &str) -> Result<Stored>;
    /// Writes rows straight to the store in every form it may already hold, and says what each
    /// must read as. Each row's id is its index in the returned list (`"f0"`, `"f1"`, …).
    ///
    /// A table that takes no inserts is filtered and sorted over these rows, so there they must
    /// include -10m, -5m, 45m, 2h, 2h0.5s, 10h and 100h, less the ones that
    /// [`signed`](Self::signed), [`smallest`](Self::smallest) and [`largest`](Self::largest) rule
    /// out.
    async fn seed_foreign(&self, vista: &Vista) -> Result<Vec<Foreign>>;
    /// Writes one row, `"u0"`, holding a value the store takes and no duration can stand for, such
    /// as a Postgres month, and returns that value as the read's error must show it. `None` where
    /// the store can't hold one.
    async fn seed_unreadable(&self, vista: &Vista) -> Result<Option<String>> {
        let _ = vista;
        Ok(None)
    }
    /// `sum`, `avg`, `min` or `max` of `len` over the whole table, by the path the driver gives its
    /// callers. `None` for one the driver doesn't offer: a [`Vista`] has none of them, so nothing
    /// else tells the check, and a fixture has to say so for each.
    async fn total(&self, vista: &Vista, op: &str) -> Result<Option<CborValue>>;
}

macro_rules! run_probes {
    ($checks:ident, $fx:ident: $($probe:ident),+ $(,)?) => {
        $($checks.run(stringify!($probe), $probe($fx)).await;)+
    };
}

/// Runs every duration probe on fresh tables, then panics once, listing every broken rule. A table
/// that takes no inserts gets only the probes that read rows written past it. Operator filters,
/// ordering, paging, updates and narrowed writes are probed where the vista advertises them, so a
/// driver's test also asserts what it advertises.
pub async fn check_durations(fixture: &impl DurationFixture) {
    let mut checks = Checks::new();
    let fx = fixture;
    let inserts = async { Ok(fx.fresh().await.capabilities().has(Capability::Insert)) };
    let Some(inserts) = checks.run("fresh", inserts).await else {
        return checks.probe.finish();
    };
    if inserts {
        run_probes!(checks, fx:
            canonical_round_trips,
            accepted_inputs_normalise,
            writes_return_canonical,
            storage_is_the_drivers,
        );
    }
    run_probes!(checks, fx: foreign_rows_read_canonical, unreadable_rows_fail_by_name);
    if inserts {
        run_probes!(checks, fx:
            edges_round_trip,
            past_the_largest_is_refused,
            finer_is_cut,
            negative_is_refused,
            what_isnt_a_duration_is_refused,
            null_and_empty_clear,
            totals_are_exact,
        );
    }
    run_probes!(checks, fx:
        conditions_compare_lengths,
        order_follows_length,
        pages_follow_length,
        a_narrowed_set_takes_its_row_back,
    );
    checks.probe.finish();
}

/// Runs the probes in turn, each under its own deadline cut to what is left of [`CHECK_BUDGET`].
struct Checks {
    probe: Probe,
    ends: Instant,
}

impl Checks {
    fn new() -> Self {
        Self {
            probe: Probe::default(),
            ends: Instant::now() + CHECK_BUDGET,
        }
    }

    async fn run<T>(&mut self, name: &str, body: impl Future<Output = Result<T>>) -> Option<T> {
        let left = self.ends.saturating_duration_since(Instant::now());
        if left.is_zero() {
            self.probe
                .fail(format!("{name}: not run (time budget spent)"));
            return None;
        }
        let failure = match timeout(PROBE_DEADLINE.min(left), body).await {
            Ok(Ok(out)) => return Some(out),
            Ok(Err(e)) => e.to_string(),
            Err(_) if left < PROBE_DEADLINE => "time budget spent".to_string(),
            Err(_) => "hung".to_string(),
        };
        self.probe.fail(format!("{name}: {failure}"));
        None
    }
}

async fn canonical_round_trips(fx: &impl DurationFixture) -> Result<()> {
    let v = fx.fresh().await;
    let given = TimeDelta::minutes(165);
    let mut broken: Vec<String> = write(&v, "r", &duration(&given), &given)
        .await
        .into_iter()
        .collect();
    if broken.is_empty() && v.capabilities().has(Capability::Update) {
        let row = row(&v, "r").await?;
        let how = "2h45m written back as it was read";
        broken.extend(match v.replace_value("r", &row).await {
            Err(e) => Some(format!("{how} is refused: {e}")),
            Ok(_) => reads(&v, "r", how, &duration(&given)).await,
        });
    }
    all_held(broken)
}

async fn accepted_inputs_normalise(fx: &impl DurationFixture) -> Result<()> {
    let v = fx.fresh().await;
    let millis = TimeDelta::milliseconds;
    let (whole, half) = (millis(9_900_000), millis(9_900_500));
    let pair = |parts: &[i64]| {
        let parts = parts.iter().map(|n| int(*n)).collect();
        tagged(14, CborValue::Array(parts))
    };
    let mut cases = vec![
        (tagged(13, text("2h45m")), whole),
        (pair(&[]), millis(0)),
        (pair(&[9900]), whole),
        (pair(&[9900, 500_000_000]), half),
        // What serde makes of a struct's `TimeDelta` field.
        (CborValue::Array(vec![int(9900), int(500_000_000)]), half),
        (map(&[(1, 9900), (-9, 0)]), whole),
        (map(&[(-9, 500_000_000), (1, 9900)]), half),
        (map(&[(1, 9900), (-6, 500_000)]), half),
        (map(&[(1, 9900), (-3, 500)]), half),
        (text("2h45m"), whole),
        (text("2h 45m"), whole),
        (text("1.5h"), millis(5_400_000)),
        (text("1w2d"), millis(777_600_000)),
        (text("PT2H45M"), whole),
        (text("P1DT2H"), millis(93_600_000)),
        (text("02:45:00"), whole),
        (text("02:45:00.5"), half),
    ];
    if fx.signed() {
        cases.extend([
            (map(&[(1, -3), (-3, 500)]), millis(-2500)),
            (text("-5m"), millis(-300_000)),
            (text("-PT5M"), millis(-300_000)),
        ]);
    }
    let mut broken = Vec::new();
    for (i, (given, wanted)) in cases.into_iter().enumerate() {
        broken.extend(write(&v, &format!("a{i}"), &given, &cut(fx, &wanted)).await);
    }
    all_held(broken)
}

/// What a write reports back is a read too: a form shows it without reading the row again.
async fn writes_return_canonical(fx: &impl DurationFixture) -> Result<()> {
    let v = fx.fresh().await;
    let mut returned = Vec::new();
    let inserted = v.insert_value("w", &len(text("1h 1m"))).await;
    // A backend that confirms later has no record to report.
    if let Some(record) = inserted.map(|i| i.into_record()).transpose() {
        returned.push(("insert", 61, record));
    }
    if v.capabilities().has(Capability::Update) {
        let given = |minutes: i64| len(text(&format!("1h {}m", minutes - 60)));
        returned.push(("replace", 62, v.replace_value("w", &given(62)).await));
        returned.push(("patch", 63, v.patch_value("w", &given(63)).await));
        returned.push(("upsert", 64, v.upsert_value("w", &given(64)).await));
        returned.push((
            "upsert of a new row",
            65,
            v.upsert_value("w2", &given(65)).await,
        ));
    }
    let mut broken = Vec::new();
    for (how, minutes, record) in returned {
        let wanted = TimeDelta::minutes(minutes);
        match record {
            Err(e) => broken.push(format!(
                "{how} of {} as text fails: {e}",
                format_duration(&wanted)
            )),
            Ok(record) if len_of(&record) != duration(&wanted) => broken.push(format!(
                "{how} of {} as text returns {}",
                format_duration(&wanted),
                shown(&len_of(&record))
            )),
            Ok(_) => {}
        }
    }
    all_held(broken)
}

async fn storage_is_the_drivers(fx: &impl DurationFixture) -> Result<()> {
    let v = fx.fresh().await;
    // 26 hours: a Postgres driver that writes it as a day and two hours has written another
    // interval, which moves differently across a clock change.
    let mut values = vec![
        TimeDelta::minutes(165),
        TimeDelta::hours(26),
        TimeDelta::milliseconds(2500),
    ];
    if fx.signed() {
        values.push(TimeDelta::milliseconds(-2500));
    }
    let mut broken = Vec::new();
    for (i, d) in values.iter().enumerate() {
        let id = format!("s{i}");
        let given = format_duration(d);
        if let Err(e) = v.insert_value(&id, &len(duration(d))).await {
            broken.push(format!("{given} is refused: {e}"));
            continue;
        }
        let stored = match fx.stored(&v, &id).await {
            Ok(stored) => stored,
            Err(e) => {
                broken.push(format!("the fixture can't tell how {given} is stored: {e}"));
                continue;
            }
        };
        let d = cut(fx, d);
        let holds = match &stored {
            Stored::Native { canonical, .. } => parse_duration(canonical).ok() == Some(d),
            Stored::Text(t) => *t == format_duration_iso(&d),
            Stored::Carrier(c) => *c == duration(&d),
        };
        if !holds {
            broken.push(format!("{given} is stored as {stored:?}"));
        }
    }
    all_held(broken)
}

/// One row by one, a listing and a window each read rows on their own path in most drivers.
async fn foreign_rows_read_canonical(fx: &impl DurationFixture) -> Result<()> {
    let v = fx.fresh().await;
    let seeded = fx.seed_foreign(&v).await?;
    ensure(
        !seeded.is_empty(),
        "the fixture seeds no foreign rows".to_string(),
    )?;
    let mut broken = Vec::new();
    for (i, f) in seeded.iter().enumerate() {
        let got = cell(&v, &format!("f{i}")).await;
        broken.extend(misread(f, "get", got));
    }
    match v.list_values().await {
        Err(e) => broken.push(format!("list fails over the foreign rows: {e}")),
        Ok(rows) => {
            for (i, f) in seeded.iter().enumerate() {
                let rows = rows.iter().map(|(id, r)| (id.as_str(), r));
                broken.extend(misread(f, "list", find(rows, &format!("f{i}"))));
            }
        }
    }
    match v.fetch_window(0, seeded.len()).await {
        Err(e) => broken.push(format!("fetch_window fails over the foreign rows: {e}")),
        Ok(page) => {
            for (i, f) in seeded.iter().enumerate() {
                let rows = page.rows.iter().map(|(id, r)| (id.as_str(), r));
                broken.extend(misread(f, "fetch_window", find(rows, &format!("f{i}"))));
            }
        }
    }
    all_held(broken)
}

fn misread(f: &Foreign, how: &str, got: Result<CborValue>) -> Option<String> {
    match got {
        Err(e) => Some(format!(
            "stored as {}, fails to read by {how}: {e}",
            f.written
        )),
        Ok(got) if got != f.reads_as => Some(format!(
            "stored as {}, reads {} by {how}, not {}",
            f.written,
            shown(&got),
            shown(&f.reads_as)
        )),
        Ok(_) => None,
    }
}

/// `len` of the row `id`, which a store may list under its qualified form, `task:f0`.
fn find<'a>(rows: impl IntoIterator<Item = (&'a str, &'a Rec)>, id: &str) -> Result<CborValue> {
    rows.into_iter()
        .find(|(key, _)| key.rsplit(':').next() == Some(id))
        .map(|(_, row)| len_of(row))
        .ok_or_else(|| error!(format!("{id} is not found")))
}

async fn unreadable_rows_fail_by_name(fx: &impl DurationFixture) -> Result<()> {
    let v = fx.fresh().await;
    let Some(written) = fx.seed_unreadable(&v).await? else {
        return Ok(());
    };
    let shows = |row: Option<&Rec>| match row {
        Some(row) => format!("reads {}", shown(&len_of(row))),
        None => "finds no row".to_string(),
    };
    let got = v.get_value("u0").await.map(|row| shows(row.as_ref()));
    let listed = v.list_values().await;
    let listed = listed.map(|rows| shows(rows.values().next()));
    let window = v.fetch_window(0, 1).await;
    let window = window.map(|page| shows(page.rows.first().map(|(_, row)| row)));
    let mut broken = Vec::new();
    for (how, read) in [("get", got), ("list", listed), ("fetch_window", window)] {
        match read {
            Ok(got) => broken.push(format!(
                "over a row holding `{written}`, {how} {got} instead of failing"
            )),
            Err(e) if !names_the_column(&e) || !e.to_string().contains(&written) => {
                broken.push(format!(
                    "{how} fails without naming `{LEN}` and `{written}`: {e}"
                ));
            }
            Err(_) => {}
        }
    }
    all_held(broken)
}

async fn edges_round_trip(fx: &impl DurationFixture) -> Result<()> {
    let v = fx.fresh().await;
    let (day, step, largest) = (TimeDelta::days(1), fx.smallest(), fx.largest());
    let mut values = vec![
        TimeDelta::zero(),
        step,
        day - step,
        day,
        day + step,
        largest,
    ];
    if fx.signed() {
        values.extend([-step, -(TimeDelta::seconds(2) + step), -largest]);
    }
    let mut broken = Vec::new();
    for (i, d) in values.iter().enumerate() {
        broken.extend(write(&v, &format!("e{i}"), &duration(d), d).await);
    }
    all_held(broken)
}

async fn past_the_largest_is_refused(fx: &impl DurationFixture) -> Result<()> {
    let v = fx.fresh().await;
    let past = nanos(&fx.largest()) + nanos(&fx.smallest());
    let mut broken = refusals(&v, &[carrier(past)?]).await?;
    if !fx.signed() {
        return all_held(broken);
    }
    // Two's complement goes one step further below zero, so holding it exactly is right too.
    let below = carrier(-past)?;
    broken.extend(match v.insert_value("below", &len(below.clone())).await {
        Ok(_) => reads(&v, "below", &shown(&below), &below).await,
        Err(e) => refused_insert(&v, "below", &below, &e).await,
    });
    if v.capabilities().has(Capability::Update) {
        old_row(&v, "below_old").await?;
        let patched = v.patch_value("below_old", &len(below.clone())).await;
        broken.extend(match patched {
            Ok(_) => {
                let how = format!("{} over 2h", shown(&below));
                reads(&v, "below_old", &how, &below).await
            }
            Err(e) => refused_patch(&v, "below_old", &below, &e).await,
        });
    }
    all_held(broken)
}

/// Cutting towards zero loses less than one step and never makes a value longer; rounding can
/// carry it into the next step, or past [`DurationFixture::largest`].
async fn finer_is_cut(fx: &impl DurationFixture) -> Result<()> {
    let one = TimeDelta::nanoseconds(1);
    if fx.smallest() <= one {
        return Ok(());
    }
    let v = fx.fresh().await;
    let kept = TimeDelta::hours(2) + fx.smallest();
    // As close to the next step as the carrier goes, so any rounding shows.
    let finer = kept + fx.smallest() - one;
    let mut broken = Vec::new();
    broken.extend(write(&v, "p0", &duration(&finer), &kept).await);
    if fx.signed() {
        broken.extend(write(&v, "p1", &duration(&-finer), &-kept).await);
    }
    all_held(broken)
}

async fn negative_is_refused(fx: &impl DurationFixture) -> Result<()> {
    if fx.signed() {
        return Ok(());
    }
    let v = fx.fresh().await;
    let givens = [
        duration(&TimeDelta::minutes(-5)),
        duration(&-fx.smallest()),
        text("-5m"),
    ];
    all_held(refusals(&v, &givens).await?)
}

async fn what_isnt_a_duration_is_refused(fx: &impl DurationFixture) -> Result<()> {
    let v = fx.fresh().await;
    let worded = CborValue::Map(vec![(int(1), text("x"))]);
    let givens = [
        int(90),
        CborValue::Float(1.5),
        text("90"),
        text("2:45"),
        text("soon"),
        // SurrealDB writes 365 days as `1y`, and only its reader of its own text takes that.
        text("1y"),
        text("P1M"),
        map(&[]),
        tagged(TAG_DURATION, worded),
        tagged(13, text("soon")),
    ];
    all_held(refusals(&v, &givens).await?)
}

/// A store with no way to write a null may refuse both, as `Unsupported` and naming the column.
async fn null_and_empty_clear(fx: &impl DurationFixture) -> Result<()> {
    let v = fx.fresh().await;
    let mut broken = Vec::new();
    let no_null = |e: &VantageError| e.is_unsupported() && names_the_column(e);
    let empties = [("null", CborValue::Null), ("an empty string", text(""))];

    let mut may_refuse = true;
    for (i, (name, empty)) in empties.iter().enumerate() {
        let id = format!("new{i}");
        match v.insert_value(&id, &len(empty.clone())).await {
            Ok(_) => {
                let how = format!("{name} in a new row");
                broken.extend(reads(&v, &id, &how, &CborValue::Null).await);
                may_refuse = false;
            }
            Err(e) if may_refuse && no_null(&e) => {
                broken.extend(left_behind(&v, &id, name).await);
            }
            Err(e) => {
                broken.push(format!("{name} is refused in a new row: {e}"));
                may_refuse = false;
            }
        }
    }
    if !v.capabilities().has(Capability::Update) {
        return all_held(broken);
    }
    let mut may_refuse = true;
    for (i, (name, empty)) in empties.iter().enumerate() {
        let id = format!("old{i}");
        old_row(&v, &id).await?;
        match v.patch_value(&id, &len(empty.clone())).await {
            Ok(_) => {
                let how = format!("{name} written over 2h");
                broken.extend(reads(&v, &id, &how, &CborValue::Null).await);
                may_refuse = false;
            }
            Err(e) if may_refuse && no_null(&e) => {
                let how = format!("after {name} is refused, 2h");
                let old = duration(&TimeDelta::hours(2));
                broken.extend(reads(&v, &id, &how, &old).await);
            }
            Err(e) => {
                broken.push(format!("{name} is refused over 2h: {e}"));
                may_refuse = false;
            }
        }
    }
    all_held(broken)
}

/// The first set is one MySQL's own `SUM` gets wrong without an error; the second adds up to more
/// than its `TIME` holds, though each value fits.
async fn totals_are_exact(fx: &impl DurationFixture) -> Result<()> {
    let sets = [
        vec![
            TimeDelta::milliseconds(163_800_750),
            TimeDelta::minutes(165),
            TimeDelta::minutes(-5),
            TimeDelta::minutes(45),
        ],
        vec![TimeDelta::hours(500), TimeDelta::hours(600)],
    ];
    let mut broken = Vec::new();
    for set in sets {
        let v = fx.fresh().await;
        let set: Vec<TimeDelta> = set.into_iter().filter(|d| holds(fx, d)).collect();
        if set.is_empty() {
            continue;
        }
        for (i, d) in set.iter().enumerate() {
            broken.extend(write(&v, &format!("t{i}"), &duration(d), d).await);
        }
        let mut offered = false;
        for op in ["sum", "avg", "min", "max"] {
            offered |= !matches!(fx.total(&v, op).await, Ok(None));
        }
        // A store without totals may also have no way to leave a value out.
        if !offered {
            return all_held(broken);
        }
        // Every total skips a row without a length.
        if let Err(e) = v.insert_value("none", &Rec::new()).await {
            broken.push(format!("a row without `{LEN}` is refused: {e}"));
        }
        let sum: i128 = set.iter().map(nanos).sum();
        let bound = |d: Option<&TimeDelta>| d.map(nanos).unwrap_or_default();
        let wanted = [
            ("sum", sum),
            ("avg", sum / set.len() as i128),
            ("min", bound(set.iter().min())),
            ("max", bound(set.iter().max())),
        ];
        for (op, wanted) in wanted {
            let over = || {
                let set: Vec<String> = set.iter().map(format_duration).collect();
                format!("{op} of [{}]", set.join(", "))
            };
            match fx.total(&v, op).await {
                Err(e) => broken.push(format!("{} fails: {e}", over())),
                Ok(None) => {}
                Ok(Some(got)) => {
                    // A mean may be rounded to the store's precision, either way.
                    let slack = if op == "avg" {
                        nanos(&fx.smallest())
                    } else {
                        0
                    };
                    let right = as_duration(&got).is_some_and(|d| {
                        duration(&d) == got && (nanos(&d) - wanted).abs() <= slack
                    });
                    if !right {
                        let wanted = shown(&carrier(wanted)?);
                        broken.push(format!("{} is {}, not {wanted}", over(), shown(&got)));
                    }
                }
            }
        }
    }
    all_held(broken)
}

/// A table of durations, for the probes that compare them.
struct Measured {
    v: Vista,
    /// Shortest first.
    lengths: Vec<TimeDelta>,
    /// Rows without a length, which only a read-only source may have.
    nulls: usize,
    broken: Vec<String>,
}

/// Neither text form of these sorts by length, and clock text doesn't either: `100:00:00` comes
/// before `10:00:00`, and `-00:05:00` before `-00:10:00`. 2h and 2h0.5s are the same to a store
/// that compares whole seconds, which then leaves them as they were written: longest first, so
/// ascending order and every way to page show it. The rows as a whole are in neither direction.
async fn measured(fx: &impl DurationFixture) -> Result<Measured> {
    let v = fx.fresh().await;
    let values: Vec<TimeDelta> = [
        half_past_two(),
        TimeDelta::hours(100),
        TimeDelta::minutes(-5),
        TimeDelta::minutes(45),
        TimeDelta::hours(2),
        TimeDelta::minutes(-10),
        TimeDelta::hours(10),
    ]
    .into_iter()
    .filter(|d| holds(fx, d))
    .collect();
    let mut out = Measured {
        v,
        lengths: Vec::new(),
        nulls: 0,
        broken: Vec::new(),
    };
    if out.v.capabilities().has(Capability::Insert) {
        for (i, d) in values.into_iter().enumerate() {
            match out
                .v
                .insert_value(format!("c{i}"), &len(duration(&d)))
                .await
            {
                Ok(_) => out.lengths.push(d),
                Err(e) => out
                    .broken
                    .push(format!("{} is refused: {e}", format_duration(&d))),
            }
        }
    } else {
        for f in fx.seed_foreign(&out.v).await? {
            if f.reads_as == CborValue::Null {
                out.nulls += 1;
                continue;
            }
            out.lengths.push(as_duration(&f.reads_as).ok_or_else(|| {
                error!(format!(
                    "the fixture's {} reads as {:?}, which isn't a duration",
                    f.written, f.reads_as
                ))
            })?);
        }
        let missing: Vec<String> = values
            .iter()
            .filter(|d| !out.lengths.contains(d))
            .map(format_duration)
            .collect();
        ensure(
            missing.is_empty(),
            format!("a read-only fixture must seed {} too", missing.join(", ")),
        )?;
    }
    out.lengths.sort();
    Ok(out)
}

/// 2h and half a second.
fn half_past_two() -> TimeDelta {
    TimeDelta::milliseconds(7_200_500)
}

async fn conditions_compare_lengths(fx: &impl DurationFixture) -> Result<()> {
    let Measured {
        v,
        lengths,
        mut broken,
        ..
    } = measured(fx).await?;
    let (short, two, half, ten) = (
        TimeDelta::minutes(45),
        TimeDelta::hours(2),
        half_past_two(),
        TimeDelta::hours(10),
    );
    let selected = |by: &dyn Fn(TimeDelta) -> bool| -> Vec<TimeDelta> {
        lengths.iter().copied().filter(|d| by(*d)).collect()
    };
    // Text too, as a filter typed by a person would be.
    let mut cases = vec![
        (
            vec![(FilterOp::Eq, duration(&two))],
            selected(&|d| d == two),
        ),
        (vec![(FilterOp::Eq, text("120m"))], selected(&|d| d == two)),
    ];
    if holds(fx, &half) {
        cases.push((
            vec![(FilterOp::Eq, duration(&half))],
            selected(&|d| d == half),
        ));
    }
    if v.capabilities().has(Capability::FilterOps) {
        cases.extend([
            (
                vec![(FilterOp::Gt, duration(&short))],
                selected(&|d| d > short),
            ),
            (vec![(FilterOp::Gt, text("2h"))], selected(&|d| d > two)),
            (vec![(FilterOp::Lt, duration(&ten))], selected(&|d| d < ten)),
            (
                vec![
                    (FilterOp::Gte, duration(&short)),
                    (FilterOp::Lte, text("2h")),
                ],
                selected(&|d| d >= short && d <= two),
            ),
            (
                vec![(
                    FilterOp::InSet,
                    CborValue::Array(vec![duration(&short), text("10h")]),
                )],
                selected(&|d| d == short || d == ten),
            ),
        ]);
        if holds(fx, &half) {
            cases.push((
                vec![(FilterOp::Lt, text("PT2H0.5S"))],
                selected(&|d| d < half),
            ));
        }
    }
    for (conditions, wanted) in cases {
        let label = conditions
            .iter()
            .map(|(op, value)| format!("{LEN} {op:?} {}", shown(value)))
            .collect::<Vec<_>>()
            .join(" and ");
        let in_set = conditions.iter().any(|(op, _)| *op == FilterOp::InSet);
        match selects(&v, conditions).await {
            Ok(mut got) => {
                got.sort_by_key(as_duration);
                broken.extend(differ(&format!("{label} selects"), &got, &wanted));
            }
            // A store that compares may still have no `in`; the caller then evaluates it.
            Err(e) if in_set && e.is_unsupported() => {}
            Err(e) => broken.push(format!("{label} fails: {e}")),
        }
    }
    // A cleared filter. A store that orders every duration after null and text would match them all.
    if v.capabilities().has(Capability::FilterOps) {
        for (op, blank) in [
            (FilterOp::Gt, CborValue::Null),
            (FilterOp::Gte, CborValue::Null),
            (FilterOp::Lt, CborValue::Null),
            (FilterOp::Lte, CborValue::Null),
            (FilterOp::Gt, text("")),
            (FilterOp::Lt, text("")),
        ] {
            let label = format!("{LEN} {op:?} {}", shown(&blank));
            let Ok(narrowed) = v.clone().with_condition(LEN, op, blank) else {
                continue;
            };
            if let Ok(rows) = narrowed.list_values().await
                && !rows.is_empty()
            {
                let got: Vec<String> = rows.values().map(|row| shown(&len_of(row))).collect();
                broken.push(format!("{label} selects [{}], not []", got.join(", ")));
            }
        }
    }
    for value in [int(90), text("soon")] {
        let label = format!("{LEN} Eq {}", shown(&value));
        if let Ok(got) = selects(&v, vec![(FilterOp::Eq, value)]).await {
            let got: Vec<String> = got.iter().map(shown).collect();
            broken.push(format!(
                "{label} isn't refused, and selects [{}]",
                got.join(", ")
            ));
        }
    }
    all_held(broken)
}

async fn selects(v: &Vista, conditions: Vec<(FilterOp, CborValue)>) -> Result<Vec<CborValue>> {
    let mut v = v.clone();
    for (op, value) in conditions {
        v.add_condition(LEN, op, value)?;
    }
    Ok(lengths_of(v.list_values().await?.values()))
}

async fn order_follows_length(fx: &impl DurationFixture) -> Result<()> {
    let Measured {
        v,
        mut lengths,
        mut broken,
        ..
    } = measured(fx).await?;
    if !v.capabilities().has(Capability::Order) {
        return all_held(broken);
    }
    for direction in [SortDirection::Ascending, SortDirection::Descending] {
        match v.clone().with_order(LEN, direction)?.list_values().await {
            Ok(rows) => {
                let what = format!("{direction:?} order reads");
                broken.extend(differ(&what, &lengths_of(rows.values()), &lengths));
            }
            Err(e) => broken.push(format!("{direction:?} order fails: {e}")),
        }
        lengths.reverse();
    }
    all_held(broken)
}

/// Three ways to page: after the last value read, by offset, and by the driver's own cursor.
async fn pages_follow_length(fx: &impl DurationFixture) -> Result<()> {
    let Measured {
        v,
        lengths,
        nulls,
        mut broken,
    } = measured(fx).await?;
    let can = |c: Capability| v.capabilities().has(c);
    if !can(Capability::Order) {
        return all_held(broken);
    }
    let ordered = v.clone().with_order(LEN, SortDirection::Ascending)?;
    let mut distinct = lengths.clone();
    distinct.dedup();
    let rows = lengths.len() + nulls;
    let mut pages = Vec::new();
    if can(Capability::FilterOps) {
        let got = pages_after_the_last(&ordered, distinct.len(), nulls).await;
        pages.push(("pages after the last length", got, &distinct));
    }
    if can(Capability::Window) {
        let got = pages_by_offset(&ordered, rows).await;
        pages.push(("pages by offset", got, &lengths));
    }
    if can(Capability::Cursor) {
        let got = pages_by_cursor(&ordered, rows).await;
        pages.push(("pages by cursor", got, &lengths));
    }
    for (what, got, wanted) in pages {
        match got {
            Ok(got) => broken.extend(differ(&format!("{what} read"), &got, wanted)),
            Err(e) => broken.push(format!("{what} fail: {e}")),
        }
    }
    all_held(broken)
}

/// Pages of one row, each asked for as `len > last`.
async fn pages_after_the_last(
    ordered: &Vista,
    lengths: usize,
    nulls: usize,
) -> Result<Vec<CborValue>> {
    // Some stores order nulls first.
    let first = ordered.fetch_window(0, nulls + 1).await?;
    let mut got = lengths_of(first.rows.iter().map(|(_, r)| r));
    got.truncate(1);
    // One more than there are, so a store that never moves on shows.
    while let Some(last) = got.last().filter(|_| got.len() <= lengths) {
        let rest = ordered
            .clone()
            .with_condition(LEN, FilterOp::Gt, last.clone())?;
        let page = rest.fetch_window(0, 1).await?;
        let Some((_, row)) = page.rows.first() else {
            break;
        };
        got.push(len_of(row));
    }
    Ok(got)
}

async fn pages_by_offset(ordered: &Vista, rows: usize) -> Result<Vec<CborValue>> {
    let mut read = Vec::new();
    while read.len() <= rows {
        let page = ordered.fetch_window(read.len(), 2).await?;
        if page.rows.is_empty() {
            break;
        }
        read.extend(page.rows.into_iter().map(|(_, r)| r));
    }
    Ok(lengths_of(&read))
}

async fn pages_by_cursor(ordered: &Vista, rows: usize) -> Result<Vec<CborValue>> {
    // An empty last page is fine.
    let most = rows.div_ceil(2) + 1;
    let mut read = Vec::new();
    let mut token = None;
    for _ in 0..most {
        let (page, next) = ordered.fetch_cursor(token, 2).await?;
        read.extend(page.rows.into_iter().map(|(_, r)| r));
        if next.is_none() {
            return Ok(lengths_of(&read));
        }
        token = next;
    }
    Err(error!(format!(
        "there is still a next page after {most} pages of 2 over {rows} rows"
    )))
}

async fn a_narrowed_set_takes_its_row_back(fx: &impl DurationFixture) -> Result<()> {
    let needed = [
        Capability::Insert,
        Capability::Update,
        Capability::ConfineWrites,
    ];
    let v = fx.fresh().await;
    if !needed.iter().all(|c| v.capabilities().has(*c)) {
        return Ok(());
    }
    old_row(&v, "n").await?;
    let mut cases = vec![
        (FilterOp::Eq, duration(&TimeDelta::hours(2))),
        (FilterOp::Eq, text("120m")),
    ];
    if v.capabilities().has(Capability::FilterOps) {
        cases.push((FilterOp::Gt, text("1h")));
    }
    let mut broken = Vec::new();
    for (op, value) in cases {
        let label = format!("{LEN} {op:?} {}", shown(&value));
        let narrowed = match v.clone().with_condition(LEN, op, value) {
            Ok(narrowed) => narrowed,
            Err(e) => {
                broken.push(format!("{label} fails: {e}"));
                continue;
            }
        };
        let rows = match narrowed.list_values().await {
            Ok(rows) => rows,
            Err(e) => {
                broken.push(format!("{label} fails to list: {e}"));
                continue;
            }
        };
        if rows.is_empty() {
            broken.push(format!("{label} returns no row to write back"));
        }
        for (id, row) in &rows {
            let held = shown(&len_of(row));
            if let Err(e) = narrowed.replace_value(id, row).await {
                broken.push(format!("{label} refuses its own row of {held}: {e}"));
            }
            if let Err(e) = narrowed.patch_value(id, &len(len_of(row))).await {
                broken.push(format!("{label} refuses its own {held} as a patch: {e}"));
            }
            let how = format!("{label}: {held} written back");
            broken.extend(reads(&v, id, &how, &len_of(row)).await);
        }
    }
    all_held(broken)
}

/// What is wrong when `given`, written as a new row `id`, doesn't read as `wanted`.
async fn write(v: &Vista, id: &str, given: &CborValue, wanted: &TimeDelta) -> Option<String> {
    match v.insert_value(id, &len(given.clone())).await {
        Err(e) => Some(format!("{} is refused: {e}", shown(given))),
        Ok(_) => reads(v, id, &shown(given), &duration(wanted)).await,
    }
}

/// What is wrong when row `id`, which holds what `given` describes, doesn't read as `wanted`.
async fn reads(v: &Vista, id: &str, given: &str, wanted: &CborValue) -> Option<String> {
    match cell(v, id).await {
        Err(e) => Some(format!("{given} fails to read: {e}")),
        Ok(got) if got != *wanted => Some(format!(
            "{given} reads {}, not {}",
            shown(&got),
            shown(wanted)
        )),
        Ok(_) => None,
    }
}

/// A row holding 2 hours, for a write over it.
async fn old_row(v: &Vista, id: &str) -> Result<()> {
    match v
        .insert_value(id, &len(duration(&TimeDelta::hours(2))))
        .await
    {
        Ok(_) => Ok(()),
        Err(e) => Err(error!(format!("2h is refused: {e}"))),
    }
}

/// What is wrong when one of `givens` isn't refused by name, or its refusal left something behind:
/// as a new row, then over a row holding 2 hours.
async fn refusals(v: &Vista, givens: &[CborValue]) -> Result<Vec<String>> {
    let mut broken = Vec::new();
    for (i, given) in givens.iter().enumerate() {
        let id = format!("r{i}");
        broken.extend(match v.insert_value(&id, &len(given.clone())).await {
            Err(e) => refused_insert(v, &id, given, &e).await,
            Ok(_) => Some(format!(
                "{} is accepted, and reads {}",
                shown(given),
                read(v, &id).await
            )),
        });
    }
    if !v.capabilities().has(Capability::Update) {
        return Ok(broken);
    }
    old_row(v, "old").await?;
    for given in givens {
        match v.patch_value("old", &len(given.clone())).await {
            Err(e) => broken.extend(refused_patch(v, "old", given, &e).await),
            Ok(_) => {
                broken.push(format!(
                    "{} is accepted over 2h, and reads {}",
                    shown(given),
                    read(v, "old").await
                ));
                let old = len(duration(&TimeDelta::hours(2)));
                if let Err(e) = v.patch_value("old", &old).await {
                    broken.push(format!("2h is refused over {}: {e}", shown(given)));
                    break;
                }
            }
        }
    }
    Ok(broken)
}

async fn refused_insert(
    v: &Vista,
    id: &str,
    given: &CborValue,
    e: &VantageError,
) -> Option<String> {
    match unnamed(given, e) {
        Some(broken) => Some(broken),
        None => left_behind(v, id, &shown(given)).await,
    }
}

async fn refused_patch(v: &Vista, id: &str, given: &CborValue, e: &VantageError) -> Option<String> {
    if let Some(broken) = unnamed(given, e) {
        return Some(broken);
    }
    let how = format!("after {} is refused, 2h", shown(given));
    reads(v, id, &how, &duration(&TimeDelta::hours(2))).await
}

/// A refused insert that still wrote its row.
async fn left_behind(v: &Vista, id: &str, given: &str) -> Option<String> {
    match v.get_value(id).await {
        Ok(None) => None,
        Ok(Some(row)) => Some(format!(
            "{given} is refused, and yet a row reads {}",
            shown(&len_of(&row))
        )),
        Err(e) => Some(format!(
            "after {given} is refused, its id fails to read: {e}"
        )),
    }
}

/// A refusal that doesn't name both the column and the value.
fn unnamed(given: &CborValue, e: &VantageError) -> Option<String> {
    let (given, spellings) = (shown(given), spellings(given));
    if !names_the_column(e) {
        return Some(format!("{given} is refused without naming `{LEN}`: {e}"));
    }
    let message = e.to_string();
    (!spellings.iter().any(|s| message.contains(s))).then(|| {
        format!(
            "{given} is refused without the value, as one of `{}`: {e}",
            spellings.join("`, `")
        )
    })
}

/// As a word: `length` and `silent` don't count.
fn names_the_column(e: &VantageError) -> bool {
    e.to_string()
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| word == LEN)
}

/// The ways a message may spell `value`: as given, as any text form of its length, `chrono`'s own
/// among them, or as a count of microseconds, which is what some stores hold. One that can't be
/// read has no length, so its tag number or its seconds will do.
fn spellings(value: &CborValue) -> Vec<String> {
    let mut out = vec![format!("{value:?}")];
    if let Some(d) = as_duration(value) {
        out.extend([
            format_duration(&d),
            format_duration_iso(&d),
            clock(&d),
            d.to_string(),
        ]);
        let micros = nanos(&d) / 1000;
        // A zero is in too many messages to say anything.
        if micros != 0 {
            out.push(micros.to_string());
        }
    } else if let CborValue::Tag(tag, inner) = value {
        out.push(tag.to_string());
        if let CborValue::Map(entries) = &**inner {
            out.extend(entries.iter().filter_map(|(_, v)| plain(v)));
        }
    }
    out.extend(plain(match value {
        CborValue::Tag(_, inner) => inner,
        other => other,
    }));
    out
}

fn plain(value: &CborValue) -> Option<String> {
    match value {
        CborValue::Text(s) => Some(s.clone()),
        CborValue::Integer(n) => Some(i128::from(*n).to_string()),
        CborValue::Float(f) => Some(f.to_string()),
        _ => None,
    }
}

/// `-838:59:59.000001`, as MySQL and Postgres write a length.
fn clock(d: &TimeDelta) -> String {
    let nanos = nanos(d);
    let sign = if nanos < 0 { "-" } else { "" };
    let (seconds, fraction) = (nanos.abs() / SECOND, nanos.abs() % SECOND);
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    let mut out = format!("{sign}{hours:02}:{minutes:02}:{:02}", seconds % 60);
    if fraction != 0 {
        out.push('.');
        out.push_str(format!("{fraction:09}").trim_end_matches('0'));
    }
    out
}

/// What is wrong when `got` isn't `wanted`, in the same order.
fn differ(what: &str, got: &[CborValue], wanted: &[TimeDelta]) -> Option<String> {
    let same = got.len() == wanted.len() && got.iter().zip(wanted).all(|(g, w)| *g == duration(w));
    (!same).then(|| {
        let got: Vec<String> = got.iter().map(shown).collect();
        let wanted: Vec<String> = wanted.iter().map(format_duration).collect();
        format!("{what} [{}], not [{}]", got.join(", "), wanted.join(", "))
    })
}

/// A canonical duration as `2h45m`; anything else as it is, so that text which merely spells one
/// doesn't look right in a failure.
fn shown(value: &CborValue) -> String {
    match as_duration(value) {
        Some(d) if duration(&d) == *value => format_duration(&d),
        _ => format!("{value:?}"),
    }
}

/// `len` of row `id`, or why it can't be read, for a failure message.
async fn read(v: &Vista, id: &str) -> String {
    match cell(v, id).await {
        Ok(got) => shown(&got),
        Err(e) => format!("an error: {e}"),
    }
}

async fn row(v: &Vista, id: &str) -> Result<Rec> {
    v.get_value(id)
        .await?
        .ok_or_else(|| error!(format!("{id} is not found")))
}

async fn cell(v: &Vista, id: &str) -> Result<CborValue> {
    Ok(len_of(&row(v, id).await?))
}

fn len_of(row: &Rec) -> CborValue {
    row.get(LEN).cloned().unwrap_or(CborValue::Null)
}

/// The lengths of `rows`, in their order. Where a store puts its nulls is not a duration's
/// business.
fn lengths_of<'a>(rows: impl IntoIterator<Item = &'a Rec>) -> Vec<CborValue> {
    rows.into_iter()
        .map(len_of)
        .filter(|v| *v != CborValue::Null)
        .collect()
}

fn len(value: CborValue) -> Rec {
    [(LEN.to_string(), value)].into_iter().collect()
}

fn all_held(broken: Vec<String>) -> Result<()> {
    ensure(broken.is_empty(), broken.join("; "))
}

fn nanos(d: &TimeDelta) -> i128 {
    i128::from(d.num_seconds()) * SECOND + i128::from(d.subsec_nanos())
}

/// The canonical form of a length that may be too long for a `TimeDelta`.
fn carrier(nanos: i128) -> Result<CborValue> {
    let part = |n: i128| i64::try_from(n).map_err(|_| error!("the fixture's largest is too long"));
    let seconds = part(nanos.div_euclid(SECOND))?;
    Ok(match part(nanos.rem_euclid(SECOND))? {
        0 => map(&[(1, seconds)]),
        fraction => map(&[(1, seconds), (-9, fraction)]),
    })
}

/// `d` cut to the store's precision, towards zero.
fn cut(fx: &impl DurationFixture, d: &TimeDelta) -> TimeDelta {
    let finer = nanos(d) % nanos(&fx.smallest());
    *d - TimeDelta::nanoseconds(finer as i64)
}

/// Whether the store takes `d` as it is.
fn holds(fx: &impl DurationFixture, d: &TimeDelta) -> bool {
    let zero = TimeDelta::zero();
    (*d >= zero || fx.signed()) && d.abs() <= fx.largest() && cut(fx, d) == *d
}

fn int(n: i64) -> CborValue {
    CborValue::Integer(n.into())
}

fn text(s: &str) -> CborValue {
    CborValue::Text(s.to_string())
}

fn tagged(tag: u64, value: CborValue) -> CborValue {
    CborValue::Tag(tag, Box::new(value))
}

fn map(entries: &[(i64, i64)]) -> CborValue {
    let entries = entries.iter().map(|(k, v)| (int(*k), int(*v))).collect();
    tagged(TAG_DURATION, CborValue::Map(entries))
}
