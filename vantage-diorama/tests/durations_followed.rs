//! Durations in rows that reach a Dio from outside: pushed by its master, or settled by another
//! Dio over the table. A set narrowed by text must know its own rows, and a pushed duration is
//! cached in the carrier form or refused.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use futures::StreamExt as _;
use futures::channel::mpsc;
use indexmap::IndexMap;
use tokio::sync::broadcast;
use vantage_core::Result;
use vantage_diorama::{ChangeEvent, ChangeFlash, Dio, DioEvent};
use vantage_memory::{MemoryStore, MemoryVistaFactory};
use vantage_types::Record;
use vantage_types::temporal::duration;
use vantage_vista::{
    Capability, Column, FilterOp, TableShell, Vista, VistaCapabilities, VistaChange,
    VistaChangeStream, VistaFactory as _, VistaMetadata, mocks::MockShell,
};

mod support;

use support::flash::cached;
use support::{copy_master, eager_dio, memory_lens, text};

fn hours(n: i64) -> CborValue {
    duration(&TimeDelta::hours(n))
}

fn len(value: CborValue) -> Record<CborValue> {
    [("len".to_string(), value)].into_iter().collect()
}

/// An empty memory table `task` with a duration column.
fn memory() -> (MemoryStore, Vista) {
    let store = MemoryStore::new();
    let vista = MemoryVistaFactory::new(store.clone())
        .from_yaml(
            "name: task\nid_column: id\ncolumns:\n  id: { type: string, flags: [id] }\n  \
             len: { type: duration }\n",
        )
        .expect("the master builds");
    (store, vista)
}

fn over_two_hours(vista: Vista) -> Result<Vista> {
    vista.with_condition("len", FilterOp::Gt, text("2h"))
}

/// Wait until `dio` holds `expected` as the length of `id`.
async fn holds(dio: &Dio, id: &str, expected: Option<CborValue>) -> Result<()> {
    let mut bus = dio.subscribe_events();
    loop {
        let held = cached(dio, id).await?.and_then(|r| r.get("len").cloned());
        if held == expected {
            return Ok(());
        }
        let event = tokio::time::timeout(Duration::from_secs(2), bus.recv()).await;
        assert!(event.is_ok(), "{id} is {held:?}, not {expected:?}");
    }
}

#[tokio::test]
async fn a_live_master_narrowed_by_text_keeps_and_admits_its_rows() -> Result<()> {
    let (store, vista) = memory();
    let table = store.table("task");
    table.upsert("x", len(hours(5)));
    let lens = memory_lens(copy_master());
    let dio = lens.dio(over_two_hours(vista)?).live().build().await?;
    table.upsert("x", len(hours(7)));
    holds(&dio, "x", Some(hours(7))).await?;
    table.upsert("y", len(hours(6)));
    holds(&dio, "y", Some(hours(6))).await?;
    table.upsert("x", len(hours(1)));
    holds(&dio, "x", None).await
}

#[tokio::test]
async fn a_dio_narrowed_by_text_hears_the_other_dios_over_the_table() -> Result<()> {
    let (_store, vista) = memory();
    let lens = memory_lens(copy_master());
    let long = lens.dio(over_two_hours(vista.clone())?).build().await?;
    let all = lens.dio(vista).build().await?;
    all.flash(ChangeFlash::insert("y", len(hours(6)))).await?;
    holds(&long, "y", Some(hours(6))).await
}

#[tokio::test]
async fn a_dio_over_a_facade_narrowed_by_text_follows_it() -> Result<()> {
    let (_store, vista) = memory();
    let parent = eager_dio(vista).await;
    let lens = memory_lens(copy_master());
    let long = lens
        .dio(over_two_hours(parent.cached())?)
        .live()
        .build()
        .await?;
    parent
        .flash(ChangeFlash::insert("y", len(hours(6))))
        .await?;
    holds(&long, "y", Some(hours(6))).await
}

/// The master's stream, the rows it lists, how often it was asked to, and whether that fails.
#[derive(Clone, Default)]
struct Pushes {
    changes: Arc<Mutex<Option<mpsc::UnboundedReceiver<VistaChange>>>>,
    rows: Arc<Mutex<IndexMap<String, Record<CborValue>>>>,
    lists: Arc<AtomicUsize>,
    failing: Arc<AtomicBool>,
}

impl Pushes {
    fn lists_row(&self, id: &str, value: CborValue) {
        self.rows.lock().unwrap().insert(id.to_string(), len(value));
    }
}

/// A master that pushes what the test sends.
#[derive(Clone)]
struct Pushing {
    inner: Box<dyn TableShell>,
    pushes: Pushes,
}

vantage_vista::forward_table_shell!(Pushing, inner, {
    async fn watch(&self) -> Result<VistaChangeStream> {
        let changes = self.pushes.changes.lock().unwrap().take();
        Ok(Box::pin(changes.expect("one subscription").map(Ok)))
    }
    async fn list(&self) -> Result<IndexMap<String, Record<CborValue>>> {
        self.pushes.lists.fetch_add(1, SeqCst);
        match self.pushes.failing.load(SeqCst) {
            true => Err(vantage_core::error!("a row can't be read")),
            false => Ok(self.pushes.rows.lock().unwrap().clone()),
        }
    }
});

/// A live Dio over the master `narrow` makes of the table, and where to push its changes: each
/// row is named after its id.
async fn pushed_into(
    pushes: &Pushes,
    narrow: fn(Vista) -> Result<Vista>,
) -> Result<(Dio, impl Fn(&str, CborValue) + use<>)> {
    let (sender, changes) = mpsc::unbounded();
    *pushes.changes.lock().unwrap() = Some(changes);
    let metadata = VistaMetadata::new()
        .with_column(Column::new("id", "String").with_flag("id"))
        .with_column(Column::new("name", "String"))
        .with_column(Column::new("len", "duration"))
        .with_id_column("id");
    let capabilities = VistaCapabilities::new()
        .with(Capability::Subscribe)
        .with(Capability::FilterOps)
        .with(Capability::Search);
    let shell = MockShell::new()
        .with_metadata(metadata)
        .with_capabilities(capabilities);
    let shell = Pushing {
        inner: Box::new(shell),
        pushes: pushes.clone(),
    };
    let master = narrow(Vista::new("task", shell))?;
    let lens = memory_lens(copy_master());
    let dio = lens.dio(master).live().build().await?;
    let push = move |id: &str, value| {
        let mut value = len(value);
        value.insert("name".to_string(), text(id));
        let id = id.to_string();
        sender
            .unbounded_send(VistaChange::Inserted { id, value })
            .expect("the Dio follows");
    };
    Ok((dio, push))
}

async fn pushed() -> Result<(Dio, impl Fn(&str, CborValue))> {
    pushed_into(&Pushes::default(), Ok).await
}

/// Wait for an event `wanted` picks.
async fn hears(bus: &mut broadcast::Receiver<DioEvent>, wanted: impl Fn(&DioEvent) -> bool) {
    let wait = async { while !bus.recv().await.is_ok_and(|event| wanted(&event)) {} };
    let heard = tokio::time::timeout(Duration::from_secs(2), wait).await;
    assert!(heard.is_ok(), "the event never came");
}

fn inserted(wanted: &str) -> impl Fn(&DioEvent) -> bool {
    move |event| matches!(event, DioEvent::RecordInserted { id } if id == wanted)
}

fn refresh_failed(event: &DioEvent) -> bool {
    matches!(event, DioEvent::RefreshFailed { .. })
}

/// The master can't list the row either, so waiting for a listing that works would hold every
/// later change back.
#[tokio::test(start_paused = true)]
async fn an_unreadable_row_the_master_cant_list_stalls_nothing() -> Result<()> {
    let pushes = Pushes::default();
    let (dio, push) = pushed_into(&pushes, Ok).await?;
    let mut bus = dio.subscribe_events();
    pushes.failing.store(true, SeqCst);
    let before = pushes.lists.load(SeqCst);
    push("bad", text("soon"));
    hears(&mut bus, refresh_failed).await;
    push("late", hours(6));
    hears(&mut bus, inserted("late")).await;
    assert_eq!(pushes.lists.load(SeqCst) - before, 1, "re-read once");
    Ok(())
}

/// Nothing is pushed any more: the re-read still owed is retried on a timer, which stops once it
/// lands.
#[tokio::test(start_paused = true)]
async fn an_unreadable_row_is_re_read_when_the_master_can_list_again() -> Result<()> {
    let pushes = Pushes::default();
    pushes.lists_row("y", hours(3));
    let (dio, push) = pushed_into(&pushes, Ok).await?;
    let mut bus = dio.subscribe_events();
    let recovers = async {
        pushes.failing.store(true, SeqCst);
        push("y", text("n/a"));
        hears(&mut bus, refresh_failed).await;
        hears(&mut bus, refresh_failed).await;
        pushes.lists_row("y", hours(8));
        pushes.failing.store(false, SeqCst);
        holds(&dio, "y", Some(hours(8))).await
    };
    let recovered = tokio::time::timeout(Duration::from_secs(10), recovers).await;
    recovered.expect("the row recovers")?;
    let lists = pushes.lists.load(SeqCst);
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(pushes.lists.load(SeqCst), lists, "nothing is owed");
    Ok(())
}

/// The search may match by the length that can't be read, as it does for the master.
#[tokio::test]
async fn an_unreadable_row_under_a_search_is_re_read() -> Result<()> {
    let pushes = Pushes::default();
    pushes.lists_row("x", hours(2));
    let (dio, push) = pushed_into(&pushes, |vista| vista.with_search("2h")).await?;
    let mut bus = dio.subscribe_events();
    push("x", text("n/a"));
    hears(&mut bus, |e| {
        matches!(e, DioEvent::DatasetChanged | DioEvent::RecordRemoved { .. })
    })
    .await;
    holds(&dio, "x", Some(hours(2))).await
}

#[tokio::test]
async fn an_unreadable_row_outside_the_set_costs_no_re_read() -> Result<()> {
    let pushes = Pushes::default();
    let named = |vista: Vista| vista.with_condition("name", FilterOp::Eq, text("mine"));
    let (dio, push) = pushed_into(&pushes, named).await?;
    let mut bus = dio.subscribe_events();
    let before = pushes.lists.load(SeqCst);
    push("other", text("soon"));
    push("mine", hours(6));
    hears(&mut bus, inserted("mine")).await;
    push("other", text("soon"));
    push("mine", hours(7));
    hears(&mut bus, inserted("mine")).await;
    assert_eq!(pushes.lists.load(SeqCst), before);
    Ok(())
}

/// The clause that would judge the row names the cell that can't be read.
#[tokio::test]
async fn an_unreadable_row_its_set_cant_judge_is_re_read() -> Result<()> {
    let pushes = Pushes::default();
    let five = |vista: Vista| vista.with_condition("len", FilterOp::Eq, hours(5));
    let (dio, push) = pushed_into(&pushes, five).await?;
    let mut bus = dio.subscribe_events();
    let before = pushes.lists.load(SeqCst);
    push("bad", text("soon"));
    hears(&mut bus, |e| matches!(e, DioEvent::DatasetChanged)).await;
    assert_eq!(pushes.lists.load(SeqCst) - before, 1);
    Ok(())
}

/// The master narrows by its own `len`, which the detail calls a text.
#[tokio::test]
async fn a_masters_clause_is_judged_by_the_masters_type() -> Result<()> {
    let (store, vista) = memory();
    let table = store.table("task");
    table.upsert("x", len(hours(5)));
    let detail = MockShell::new().with_metadata(support::meta(&["id", "len"]));
    let detail = Vista::new("detail", detail);
    let lens = memory_lens(copy_master());
    let dio = lens
        .dio(over_two_hours(vista)?)
        .augment(vec![support::fixed_augmentation(detail, &[])])
        .live()
        .build()
        .await?;
    table.upsert("x", len(hours(7)));
    holds(&dio, "x", Some(hours(7))).await
}

#[tokio::test]
async fn a_pushed_duration_is_cached_in_the_carrier_form() -> Result<()> {
    let under_eight = |vista: Vista| vista.with_condition("len", FilterOp::Lt, text("8h"));
    let (dio, push) = pushed_into(&Pushes::default(), under_eight).await?;
    push("a", text("PT5H"));
    holds(&dio, "a", Some(hours(5))).await?;
    // A row without a length isn't under eight hours, so it leaves the set.
    push("a", CborValue::Null);
    push("b", text("PT6H"));
    holds(&dio, "b", Some(hours(6))).await?;
    assert!(cached(&dio, "a").await?.is_none());
    Ok(())
}

/// The good rows waiting beside it land, it never does, and the follow goes on after it.
#[tokio::test]
async fn a_pushed_row_that_cant_be_read_stops_no_other() -> Result<()> {
    let (dio, push) = pushed().await?;
    let mut bus = dio.subscribe_events();
    let mut inserted = async |last: &str| {
        let mut ids = Vec::new();
        let wait = async {
            while ids.last().is_none_or(|id| id != last) {
                if let Ok(DioEvent::RecordInserted { id }) = bus.recv().await {
                    ids.push(id);
                }
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(2), wait).await;
        assert!(waited.is_ok(), "{last} never came");
        ids
    };
    push("a", hours(4));
    push("bad", text("soon"));
    push("b", hours(6));
    assert_eq!(inserted("b").await, ["a", "b"]);
    push("c", hours(1));
    assert_eq!(inserted("c").await, ["c"]);
    assert!(cached(&dio, "bad").await?.is_none());
    Ok(())
}

#[tokio::test]
async fn an_applied_change_is_converted_or_refused_by_name() -> Result<()> {
    let (_store, vista) = memory();
    let dio = eager_dio(vista).await;
    let change = |id: &str, given| ChangeEvent::Inserted {
        id: id.into(),
        new: Some(len(given)),
    };
    dio.apply_change(change("a", text("PT5H"))).await?;
    holds(&dio, "a", Some(hours(5))).await?;
    let refused = dio.apply_change(change("bad", text("soon"))).await;
    let err = refused.expect_err("refused").to_string();
    assert!(err.contains("`len`") && err.contains("bad"), "{err}");
    holds(&dio, "bad", None).await
}
