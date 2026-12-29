//! A row the source pushes into a view that loads windows takes its slot
//! among the loaded rows, found by the view's order, without the windows
//! being read again: a log tail pushes a line at a time, and a re-read per
//! line is a query per line.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ciborium::Value as CborValue;
use tempfile::TempDir;
use vantage_core::Result;
use vantage_diorama::{ChangeEvent, Lens, Loader};
use vantage_types::Record;
use vantage_vista::mocks::MockShell;
use vantage_vista::{Capability, Column, SortDirection, Vista, VistaCapabilities, VistaMetadata};

mod support;
use support::chunk::{Backend, col_at, redb_lens, settle};
use support::poll_until;

fn rec(name: &str) -> Record<CborValue> {
    let mut r = Record::new();
    r.insert("name".to_string(), CborValue::Text(name.to_string()));
    r
}

fn orderable_master() -> Vista {
    let metadata = VistaMetadata::new()
        .with_column(Column::new("id", "String").with_flag("id"))
        .with_column(Column::new("name", "String").with_flag("orderable"))
        .with_id_column("id");
    Vista::new(
        "lines",
        MockShell::new()
            .with_metadata(metadata)
            .with_capabilities(VistaCapabilities::new().with(Capability::Order)),
    )
}

/// A paged lens that orders by name at the source, states the total, and
/// counts the windows it serves.
fn source_lens(cache: std::path::PathBuf, backend: Backend, reads: Arc<AtomicUsize>) -> Arc<Lens> {
    let loader = Loader::paged(move |_cx, range, query, sink| {
        let backend = backend.clone();
        reads.fetch_add(1, Ordering::SeqCst);
        async move {
            let mut rows = backend.lock().unwrap().clone();
            let name = |r: &Record<CborValue>| match r.get("name") {
                Some(CborValue::Text(v)) => v.clone(),
                _ => String::new(),
            };
            rows.sort_by_key(|(_, r)| name(r));
            if matches!(query.order, Some((_, SortDirection::Descending))) {
                rows.reverse();
            }
            sink.set_total(rows.len());
            for idx in range {
                if let Some((id, r)) = rows.get(idx) {
                    sink.push(idx, id.clone(), r.clone()).await?;
                }
            }
            Ok(())
        }
    });
    redb_lens(cache, loader)
}

fn thirty_lines() -> Backend {
    Arc::new(Mutex::new(
        (0..30)
            .map(|i| (format!("id{i:02}"), rec(&format!("a{i:02}"))))
            .collect(),
    ))
}

async fn push(dio: &vantage_diorama::Dio, backend: &Backend, id: &str, name: &str) -> Result<()> {
    backend.lock().unwrap().push((id.to_string(), rec(name)));
    dio.apply_change(ChangeEvent::Inserted {
        id: id.to_string(),
        new: Some(rec(name)),
    })
    .await
}

#[tokio::test]
async fn a_pushed_row_takes_its_slot_at_the_top_without_a_re_read() -> Result<()> {
    let tmp = TempDir::new().expect("tempdir");
    let backend = thirty_lines();
    let reads = Arc::new(AtomicUsize::new(0));
    let lens = source_lens(
        tmp.path().join("cache.redb"),
        backend.clone(),
        reads.clone(),
    );
    let dio = lens.dio(orderable_master()).build().await?;
    let view = dio
        .table_scenery()
        .order("name", SortDirection::Descending)
        .page_size(10)
        .open()
        .await?;
    view.set_viewport(0..10, 0..0);
    poll_until("the first window lands", || {
        col_at(&view, 0, "name").as_deref() == Some("a29")
    })
    .await;
    settle().await;
    let reads_before = reads.load(Ordering::SeqCst);

    push(&dio, &backend, "new1", "b01").await?;
    poll_until("the pushed row tops the view", || {
        col_at(&view, 0, "name").as_deref() == Some("b01")
    })
    .await;
    assert_eq!(col_at(&view, 1, "name").as_deref(), Some("a29"));
    assert_eq!(col_at(&view, 10, "name").as_deref(), Some("a20"));
    assert_eq!(view.row_count(), 31);

    // One that sorts between two loaded rows lands between them.
    push(&dio, &backend, "new2", "a255").await?;
    poll_until("the pushed row lands between its neighbours", || {
        col_at(&view, 5, "name").as_deref() == Some("a255")
    })
    .await;
    assert_eq!(col_at(&view, 4, "name").as_deref(), Some("a26"));
    assert_eq!(col_at(&view, 6, "name").as_deref(), Some("a25"));
    assert_eq!(view.row_count(), 32);

    settle().await;
    assert_eq!(
        reads.load(Ordering::SeqCst),
        reads_before,
        "no window was read again"
    );
    Ok(())
}

/// A tail read at the top pushes the loaded rows down past the screen. Those
/// more than a page past every viewport leave memory, and come back with a
/// read when a view scrolls to them.
#[tokio::test]
async fn rows_pushed_far_past_the_viewport_leave_memory() -> Result<()> {
    let tmp = TempDir::new().expect("tempdir");
    let backend = thirty_lines();
    let reads = Arc::new(AtomicUsize::new(0));
    let lens = source_lens(
        tmp.path().join("cache.redb"),
        backend.clone(),
        reads.clone(),
    );
    let dio = lens.dio(orderable_master()).build().await?;
    let view = dio
        .table_scenery()
        .order("name", SortDirection::Descending)
        .page_size(10)
        .open()
        .await?;
    view.set_viewport(0..10, 0..0);
    poll_until("the first window lands", || {
        col_at(&view, 0, "name").as_deref() == Some("a29")
    })
    .await;
    settle().await;

    for i in 0..15 {
        push(&dio, &backend, &format!("new{i:02}"), &format!("b{i:02}")).await?;
    }
    poll_until("the last pushed row tops the view", || {
        col_at(&view, 0, "name").as_deref() == Some("b14")
    })
    .await;
    assert_eq!(view.row_count(), 45);
    let loaded: Vec<usize> = (0..view.row_count())
        .filter(|i| view.row(*i).is_some())
        .collect();
    assert_eq!(loaded, (0..20).collect::<Vec<_>>());

    view.set_viewport(20..30, 0..0);
    poll_until("the dropped rows are read again", || {
        col_at(&view, 25, "name").as_deref() == Some("a19")
    })
    .await;
    Ok(())
}

/// Scrolled away from the top, the rows above the viewport aren't loaded, so
/// a row that sorts above them has no known place: the windows are read
/// again. One of them may have been read after the source had the row (a
/// log line is read at once but pushed seconds later), and moving it down a
/// place would put its rows one off.
#[tokio::test]
async fn a_row_pushed_above_a_scrolled_window_reads_the_windows_again() -> Result<()> {
    let tmp = TempDir::new().expect("tempdir");
    let backend = thirty_lines();
    let reads = Arc::new(AtomicUsize::new(0));
    let lens = source_lens(
        tmp.path().join("cache.redb"),
        backend.clone(),
        reads.clone(),
    );
    let dio = lens.dio(orderable_master()).build().await?;
    let view = dio
        .table_scenery()
        .order("name", SortDirection::Descending)
        .page_size(10)
        .open()
        .await?;
    view.set_viewport(20..30, 0..0);
    poll_until("the scrolled window lands", || {
        col_at(&view, 20, "name").as_deref() == Some("a09")
    })
    .await;
    settle().await;

    // The source has the row before it is pushed; a window read meanwhile
    // holds the rows where they now are.
    backend
        .lock()
        .unwrap()
        .push(("new1".to_string(), rec("b01")));
    view.set_viewport(10..30, 0..0);
    poll_until("the window read after the row lands", || {
        col_at(&view, 11, "name").as_deref() == Some("a19")
    })
    .await;
    settle().await;
    let reads_before = reads.load(Ordering::SeqCst);

    dio.apply_change(ChangeEvent::Inserted {
        id: "new1".to_string(),
        new: Some(rec("b01")),
    })
    .await?;
    poll_until("the windows are read again", || {
        reads.load(Ordering::SeqCst) > reads_before
            && col_at(&view, 21, "name").as_deref() == Some("a09")
    })
    .await;
    settle().await;
    assert_eq!(col_at(&view, 11, "name").as_deref(), Some("a19"));
    assert_eq!(view.row_count(), 31);
    Ok(())
}
