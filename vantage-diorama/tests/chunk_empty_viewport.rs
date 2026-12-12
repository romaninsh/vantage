//! An empty viewport asks for no rows; it is not an answer. A grid that
//! closes declares `0..0`, and so does one that mounts over a view with no
//! rows yet. Either may land while the view's first load is still owed.

use std::sync::{Arc, Mutex};

use ciborium::Value as CborValue;
use tempfile::TempDir;
use vantage_core::Result;
use vantage_diorama::LoadState;
use vantage_types::Record;

mod support;
use support::chunk::{Backend, master, order, paged_lens, settle};

fn rec(name: &str) -> Record<CborValue> {
    let mut r = Record::new();
    r.insert("name".to_string(), CborValue::Text(name.to_string()));
    r
}

fn three_rows() -> Backend {
    Arc::new(Mutex::new(vec![
        ("1".into(), rec("one")),
        ("2".into(), rec("two")),
        ("3".into(), rec("three")),
    ]))
}

/// The on-open load and an empty viewport coalesce in one debounce. The
/// view still gets its first page.
#[tokio::test]
async fn an_empty_viewport_does_not_answer_a_cold_open() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let lens = paged_lens(tmp.path().join("c.redb"), three_rows());
    let dio = lens.dio(master(&[("name", "String")])).build().await?;

    let view = dio.table_scenery().open().await?;
    assert_eq!(view.load_state(), LoadState::Loading);
    view.set_viewport(0..0, 0..0);
    settle().await;

    assert_eq!(order(&view, "name"), vec!["one", "two", "three"]);
    assert_eq!(view.load_state(), LoadState::Complete);
    Ok(())
}

/// A grid over an empty table shows no rows, so its viewport is empty. A
/// refresh still finds the rows the table gained.
#[tokio::test]
async fn a_refresh_of_an_empty_view_reads_its_first_page() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let backend: Backend = Arc::new(Mutex::new(Vec::new()));
    let lens = paged_lens(tmp.path().join("c.redb"), backend.clone());
    let dio = lens.dio(master(&[("name", "String")])).build().await?;

    let view = dio.table_scenery().open().await?;
    view.set_viewport(0..0, 0..0);
    settle().await;
    assert_eq!(view.load_state(), LoadState::Complete);
    assert_eq!(view.row_count(), 0);

    backend.lock().unwrap().push(("1".into(), rec("one")));
    dio.refresh().await?;
    settle().await;

    assert_eq!(order(&view, "name"), vec!["one"]);
    Ok(())
}

/// A page remounts: the second view opens over the first one's rows, then
/// the first closes, declaring an empty viewport on its way out.
#[tokio::test]
async fn a_closing_view_leaves_the_load_its_successor_waits_for() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let lens = paged_lens(tmp.path().join("c.redb"), three_rows());
    let dio = lens.dio(master(&[("name", "String")])).build().await?;

    let first = dio.table_scenery().open().await?;
    let second = dio.table_scenery().open().await?;
    first.set_viewport(0..0, 0..0);
    drop(first);
    settle().await;

    assert_eq!(order(&second, "name"), vec!["one", "two", "three"]);
    assert_eq!(second.load_state(), LoadState::Complete);
    Ok(())
}
