//! Durations given as text, where diorama uses the value itself instead of handing it to a driver
//! that converts it: a staged write, a clause the master can't take, a form's setpoint. The master
//! here converts nothing, so only diorama can have made them right.

use std::ops::ControlFlow;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use indexmap::IndexMap;
use tokio::sync::Semaphore;
use vantage_core::Result;
use vantage_dataset::traits::ReadableValueSet as _;
use vantage_diorama::{
    Augmentation, Cache, ChangeFlash, Confirmation, Detail, Dio, Fetch, FlashOutcome, Lens,
    MergeRule, Source,
};
use vantage_memory::{MemoryStore, MemoryVistaFactory};
use vantage_types::Record;
use vantage_types::temporal::duration;
use vantage_vista::{
    Capability, Catalog, Column, Condition, FilterOp, TableShell, Vista, VistaCapabilities,
    VistaFactory as _, VistaMetadata, mocks::MockShell,
};

mod support;

use support::flash::{cached, staged};
use support::{MockView, copy_master, eager_dio, text};

fn hours(n: i64) -> CborValue {
    duration(&TimeDelta::hours(n))
}

fn len(value: CborValue) -> Record<CborValue> {
    [("len".to_string(), value)].into_iter().collect()
}

/// Rows `short` (2h) and `long` (10h), whose texts sort the other way round.
fn shell() -> MockShell {
    let metadata = VistaMetadata::new()
        .with_column(Column::new("id", "String").with_flag("id"))
        .with_column(Column::new("len", "duration"))
        .with_id_column("id");
    let row = |id: &str, n| {
        let mut row = len(hours(n));
        row.insert("id".into(), text(id));
        row
    };
    MockShell::new()
        .with_metadata(metadata)
        .with_record("short", row("short", 2))
        .with_record("long", row("long", 10))
}

fn only(capabilities: &[Capability]) -> Vista {
    let capabilities: VistaCapabilities = capabilities.iter().copied().collect();
    Vista::new("tasks", shell().with_capabilities(capabilities))
}

async fn cell(dio: &Dio, id: &str) -> Result<Option<CborValue>> {
    Ok(cached(dio, id).await?.and_then(|r| r.get("len").cloned()))
}

/// Views read the staged value while the write is on its way, and keep it when the write reports
/// no row back, as here.
#[tokio::test]
async fn a_flash_stages_and_writes_text_as_a_duration() -> Result<()> {
    let gate = Arc::new(Semaphore::new(0));
    let lens = Lens::builder()
        .cache(Cache::memory())
        .loader(copy_master())
        .writer({
            let gate = gate.clone();
            move |_cx, flash| {
                let gate = gate.clone();
                async move {
                    let _ = gate.acquire().await;
                    assert_eq!(flash.patch().get("len"), Some(&hours(3)));
                    Ok(FlashOutcome::applied())
                }
            }
        })
        .build()?;
    let dio = lens.dio(Vista::new("tasks", shell())).build().await?;
    let mut bus = dio.subscribe_events();
    let write = tokio::spawn({
        let dio = dio.clone();
        async move {
            dio.flash(ChangeFlash::partial("short", len(text("180m"))))
                .await
        }
    });
    staged(&mut bus, &["short"]).await;
    assert_eq!(cell(&dio, "short").await?, Some(hours(3)), "staged");
    gate.add_permits(1);
    write.await.expect("the write task ends")?;
    assert_eq!(cell(&dio, "short").await?, Some(hours(3)), "settled");
    Ok(())
}

#[tokio::test]
async fn a_flash_of_what_isnt_a_duration_is_refused_before_it_is_staged() -> Result<()> {
    let dio = eager_dio(Vista::new("tasks", shell())).await;
    let mut bus = dio.subscribe_events();
    for given in [text("soon"), CborValue::Integer(90.into())] {
        let flash = ChangeFlash::partial("short", len(given));
        let err = dio.flash(flash).await.expect_err("refused");
        assert!(err.is_invalid_value(), "{err}");
        assert!(err.to_string().contains("`len`"), "{err}");
    }
    assert!(bus.try_recv().is_err(), "nothing was announced");
    assert_eq!(cell(&dio, "short").await?, Some(hours(2)));
    Ok(())
}

/// The mock with a native import, which it only pretends to run.
#[derive(Clone)]
struct Importing {
    inner: Box<dyn TableShell>,
}

vantage_vista::forward_table_shell!(Importing, inner, {
    async fn import(&self, rows: &IndexMap<String, Record<CborValue>>) -> Result<usize> {
        Ok(rows.len())
    }
});

/// The driver's own batch reports no rows, so the cache takes the ones given.
#[tokio::test]
async fn a_native_import_caches_text_as_a_duration() -> Result<()> {
    let capabilities = VistaCapabilities::new().with(Capability::Import);
    let shell = Importing {
        inner: Box::new(shell().with_capabilities(capabilities)),
    };
    let dio = eager_dio(Vista::new("tasks", shell)).await;
    let records = IndexMap::from([("new".to_string(), len(text("PT5H")))]);
    dio.import_values(records, |_, _| ControlFlow::Continue(()))
        .await?;
    assert_eq!(cell(&dio, "new").await?, Some(hours(5)));
    let records = IndexMap::from([("odd".to_string(), len(text("soon")))]);
    let refused = dio.import_values(records, |_, _| ControlFlow::Continue(()));
    let err = refused.await.expect_err("refused").to_string();
    assert!(err.contains("`len`") && err.contains("odd"), "{err}");
    Ok(())
}

/// A Lens writer bypasses the master, so diorama holds the write to the set itself: by length, and
/// filling the set's own value in as a duration.
#[tokio::test]
async fn a_writer_keeps_to_a_set_narrowed_by_text() -> Result<()> {
    let lens = Lens::builder()
        .cache(Cache::memory())
        .loader(copy_master())
        .writer(|_cx, _flash| async move { Ok(FlashOutcome::applied()) })
        .build()?;
    let store = MemoryStore::new();
    store.table("task").upsert("a", len(hours(2)));
    let master = MemoryVistaFactory::new(store)
        .from_yaml(
            "name: task\nid_column: id\ncolumns:\n  id: { type: string, flags: [id] }\n  \
             name: { type: string }\n  len: { type: duration }\n",
        )?
        .with_condition("len", FilterOp::Eq, text("120m"))?;
    let dio = lens.dio(master).build().await?;
    let named = |name| Record::from_iter([("name".to_string(), text(name))]);
    dio.flash(ChangeFlash::partial("a", named("x"))).await?;
    dio.flash(ChangeFlash::insert("b", named("y"))).await?;
    let row = dio.cached().get_value("b").await?.expect("b is cached");
    assert_eq!(row.get("len"), Some(&hours(2)));
    let out = dio.flash(ChangeFlash::partial("a", len(hours(3)))).await;
    assert!(out.expect_err("outside the set").is_conflict());
    Ok(())
}

/// A writer may report the stored row with its lengths as text, or with one that doesn't read. The
/// write has landed, so that cell can't refuse it: the value written stands.
#[tokio::test]
async fn a_writers_reported_row_is_cached_with_durations() -> Result<()> {
    let lens = Lens::builder()
        .cache(Cache::memory())
        .loader(copy_master())
        .writer(|_cx, flash| async move {
            let reported = match flash.id() {
                Some("short") => text("PT3H"),
                _ => text("soon"),
            };
            Ok(FlashOutcome::applied().with_record(len(reported)))
        })
        .build()?;
    let dio = lens.dio(Vista::new("tasks", shell())).build().await?;
    let outcome = dio
        .flash(ChangeFlash::partial("short", len(hours(1))))
        .await?;
    assert_eq!(outcome.record.expect("a row").get("len"), Some(&hours(3)));
    assert_eq!(cell(&dio, "short").await?, Some(hours(3)));
    let servo = dio.servo("short").await?;
    assert!(servo.flash().await?.is_none(), "nothing was edited");
    dio.flash(ChangeFlash::partial("long", len(hours(4))))
        .await?;
    assert_eq!(cell(&dio, "long").await?, Some(hours(4)));
    Ok(())
}

/// Also when the backend keeps the row under an id of its own. A patch that didn't write the
/// length leaves the staged row's.
#[tokio::test]
async fn an_unreadable_reported_length_is_replaced_by_the_known_one() -> Result<()> {
    let named = Record::from_iter([("name".to_string(), text("x"))]);
    for reported_id in [None, Some("real")] {
        for (flash, expected) in [
            (ChangeFlash::insert("tmp", len(hours(3))), 3),
            (ChangeFlash::insert_new(len(hours(3))), 3),
            (ChangeFlash::partial("short", len(hours(3))), 3),
            (ChangeFlash::partial("short", named.clone()), 2),
        ] {
            let id = match (reported_id, flash.id()) {
                (Some(id), _) => id.to_string(),
                (None, Some(id)) => id.to_string(),
                (None, None) => "made".to_string(),
            };
            let outcome = FlashOutcome::applied()
                .with_id(id.clone())
                .with_record(len(text("n/a")));
            let lens = Lens::builder()
                .cache(Cache::memory())
                .loader(copy_master())
                .writer(move |_cx, _flash| {
                    let outcome = outcome.clone();
                    async move { Ok(outcome) }
                })
                .build()?;
            let dio = lens.dio(Vista::new("tasks", shell())).build().await?;
            let kind = format!("{:?} as {id}", flash.kind());
            let told = dio.flash(flash).await?.record.expect("a row");
            assert_eq!(told.get("len"), Some(&hours(expected)), "{kind}");
            assert_eq!(cell(&dio, &id).await?, Some(hours(expected)), "{kind}");
        }
    }
    Ok(())
}

/// The insert found another row under its id and wrote nothing, so its length isn't that row's.
#[tokio::test]
async fn an_unreadable_length_of_a_row_that_existed_is_left_out() -> Result<()> {
    let lens = Lens::builder()
        .cache(Cache::memory())
        .loader(copy_master())
        .writer(|_cx, _flash| async {
            Ok(FlashOutcome::applied()
                .with_confirmation(Confirmation::Existed)
                .with_record(len(text("n/a"))))
        })
        .build()?;
    let dio = lens.dio(Vista::new("tasks", shell())).build().await?;
    let told = dio.flash(ChangeFlash::insert("n", len(hours(3)))).await?;
    assert_eq!(told.record.expect("a row").get("len"), None);
    assert_eq!(cell(&dio, "n").await?, None);
    Ok(())
}

/// Rows `short` and `long` take their `len` (2h and 10h) from a detail vista only.
async fn augmented(detail: Detail) -> Dio {
    let master = ["short", "long"].into_iter().fold(
        MockShell::new().with_metadata(support::meta(&["id"])),
        |shell, id| shell.with_record(id, support::record(&[("id", id)])),
    );
    let lift = Augmentation::new(detail, Source::Id, Fetch::PerRow, MergeRule::lift(["len"]));
    let dio = support::augmented_dio(
        &support::quick_lens(Cache::memory()),
        Vista::new("listed", master),
        vec![lift],
    )
    .await;
    let rows = dio.master().list_values().await.expect("the master lists");
    dio.reconcile(rows).await.expect("the rows are cached");
    dio
}

#[tokio::test]
async fn text_on_an_augmented_duration_compares_by_length() -> Result<()> {
    let detail = Arc::new(Vista::new("detail", shell()));
    let dio = augmented(Detail::Fixed(detail)).await;
    let narrowed = dio.cached().with_condition("len", FilterOp::Gt, text("3h"));
    let rows = narrowed?.list_values().await?;
    assert_eq!(rows.keys().collect::<Vec<_>>(), ["long"]);
    let derived = dio
        .derive()
        .with_condition(Condition::new("len", FilterOp::Eq, text("120m")));
    let derived = derived.build().await?;
    assert_eq!(
        derived.residual().conditions[0].value,
        hours(2),
        "the residual"
    );
    let soon = dio
        .cached()
        .with_condition("len", FilterOp::Gt, text("soon"));
    let err = soon.expect_err("refused").to_string();
    assert!(err.contains("`len`"), "{err}");
    Ok(())
}

/// The master declares `name` a text and applies the clause itself; a detail lifted whole calls
/// it a duration.
#[tokio::test]
async fn text_on_a_masters_column_keeps_the_masters_type() -> Result<()> {
    let master = MockShell::new()
        .with_metadata(support::meta(&["id", "name"]))
        .with_record("a", support::record(&[("id", "a"), ("name", "x")]));
    let detail = VistaMetadata::new()
        .with_column(Column::new("id", "String").with_flag("id"))
        .with_column(Column::new("name", "duration"))
        .with_id_column("id");
    let detail = Vista::new("detail", MockShell::new().with_metadata(detail));
    let dio = support::augmented_dio(
        &support::quick_lens(Cache::memory()),
        Vista::new("listed", master),
        vec![support::fixed_augmentation(detail, &[])],
    )
    .await;
    dio.cached()
        .with_condition("name", FilterOp::Eq, text("x"))?;
    Ok(())
}

/// A resolver may narrow the Dio's own facade to find the detail.
#[test]
fn a_resolver_may_use_the_dio_it_resolves_for() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        runtime.block_on(async {
            let own: Arc<OnceLock<Dio>> = Arc::default();
            let resolver = {
                let own = own.clone();
                move |_: &str| {
                    if let Some(dio) = own.get() {
                        dio.cached()
                            .with_condition("id", FilterOp::Eq, text("short"))?;
                    }
                    Ok(Vista::new("detail", shell()))
                }
            };
            let dio = augmented(Detail::Resolved {
                resolver: Arc::new(resolver),
                name: "detail".into(),
            })
            .await;
            let _ = own.set(dio.clone());
            let narrowed = dio.cached().with_condition("len", FilterOp::Eq, text("2h"));
            let _ = tx.send(narrowed.is_ok());
        });
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)), Ok(true));
}

/// Nothing says whether `len` is a length or a text, so either reading may be wrong.
#[tokio::test]
async fn text_on_an_augmented_column_of_unknown_type_is_refused() {
    let detail = Detail::Resolved {
        resolver: Arc::new(Catalog::new()),
        name: "gone".into(),
    };
    let dio = augmented(detail).await;
    let narrowed = dio.cached().with_condition("len", FilterOp::Gt, text("3h"));
    let err = narrowed.expect_err("refused").to_string();
    assert!(err.contains("`len`"), "{err}");
}

/// The master compares nothing but equality, so the view evaluates the filter over the cache.
#[tokio::test]
async fn a_view_filters_by_text_as_a_length() {
    let dio = eager_dio(only(&[Capability::Window])).await;
    let view = MockView::open_with(&dio, 10, |b| {
        b.filter(Condition::new("len", FilterOp::Gt, text("2h")))
    })
    .await;
    view.settle_until("only the longer row", |v| v.row_count() == 1)
        .await;
    assert_eq!(view.col_at(0, "id").as_deref(), Some("long"));
    for (limit, expected) in [("PT11H", 1), ("PT9H", 0)] {
        let shorter = vec![Condition::new("len", FilterOp::Lt, text(limit))];
        let count = view.scenery().count_where(shorter).await.unwrap();
        assert_eq!(count, Some(expected), "of the view, under {limit}");
    }
}

#[tokio::test]
async fn a_derived_dio_is_narrowed_by_text_as_a_length() -> Result<()> {
    let dio = eager_dio(only(&[Capability::Window])).await;
    let narrowed = |given: &str| {
        dio.derive()
            .with_condition(Condition::new("len", FilterOp::Gt, text(given)))
            .build()
    };
    let rows = narrowed("2h").await?.cached().list_values().await?;
    assert_eq!(rows.keys().collect::<Vec<_>>(), ["long"]);
    let err = narrowed("soon").await.err().expect("refused").to_string();
    assert!(err.contains("`len`") && err.contains("soon"), "{err}");
    Ok(())
}

/// Even over a stored row whose length came as text.
#[tokio::test]
async fn an_untouched_servo_writes_nothing() -> Result<()> {
    let shell = shell().with_record("raw", len(text("PT3H")));
    let dio = eager_dio(Vista::new("tasks", shell)).await;
    let servo = dio.servo("raw").await?;
    assert!(servo.flash().await?.is_none());
    Ok(())
}

/// A setpoint left as text would differ from the stored duration for good, so the saved form would
/// stay dirty and write again.
#[tokio::test]
async fn a_servo_converges_on_a_duration_given_as_text() -> Result<()> {
    let dio = eager_dio(Vista::new("tasks", shell())).await;
    let servo = dio.servo("short").await?;
    servo.set("len", text("3h"));
    servo.flash().await?.expect("a write");
    assert!(!servo.is_dirty(), "{:?}", servo.error());
    servo.set("len", text("180m"));
    let mut told = servo.subscribe();
    told.borrow_and_update();
    assert!(servo.flash().await?.is_none(), "the same length");
    assert_eq!(servo.get("len"), Some(hours(3)));
    assert!(told.has_changed().unwrap(), "the form shows another value");
    Ok(())
}
