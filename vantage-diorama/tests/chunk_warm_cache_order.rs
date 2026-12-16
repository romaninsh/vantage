//! A chunk-loaded grid's row ORDER is the master's (fetched per page), not the
//! cache's id-keyed iteration order. On reopen with a WARM cache (the redb file
//! survives a restart), the grid must still show the master's order — not seed
//! itself from the cache in id order and then skip the authoritative fetch.

use std::sync::{Arc, Mutex};

use ciborium::Value as CborValue;
use tempfile::TempDir;
use vantage_core::Result;
use vantage_diorama::{Loader, TableScenery};
use vantage_types::Record;
use vantage_vista::Vista;
use vantage_vista::mocks::MockShell;

mod support;
use support::chunk::{
    Backend, col_at, master as master_cols, master_over, order as order_col,
    paged_lens as paged_lens_in_arrival_order, paged_lens_native_desc, redb_lens, settle,
    wait_for_gen,
};
use support::poll_until;

fn rec(name: &str, pos: i64) -> Record<CborValue> {
    let mut r = Record::new();
    r.insert("name".to_string(), CborValue::Text(name.to_string()));
    r.insert("pos".to_string(), CborValue::Integer(pos.into()));
    r
}

fn order(scenery: &Arc<dyn TableScenery>) -> Vec<String> {
    order_col(scenery, "name")
}

fn master() -> Vista {
    master_cols(&[("name", "String"), ("pos", "i64")])
}

/// The paged loader serves rows by `pos` DESC — the master's native order, which
/// is deliberately different from id order.
fn paged_lens(cache: std::path::PathBuf, backend: Backend) -> Arc<vantage_diorama::Lens> {
    paged_lens_native_desc(cache, backend, "pos")
}

#[tokio::test]
async fn warm_cache_reopen_shows_master_order_not_id_order() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let cache = tmp.path().join("c.redb");
    // id order is 1,2,3; master (pos desc) order is 2,3,1.
    let backend: Backend = Arc::new(Mutex::new(vec![
        ("1".into(), rec("one", 10)),
        ("2".into(), rec("two", 30)),
        ("3".into(), rec("three", 20)),
    ]));
    let lens = paged_lens(cache, backend.clone());
    let dio = lens.dio(master()).build().await?;

    // First open warms the cache via a viewport load.
    {
        let s1 = dio.table_scenery().open().await?;
        let mut rx = s1.subscribe();
        let g = u64::from(*rx.borrow_and_update());
        s1.set_viewport(0..3, 0..0);
        wait_for_gen(&mut rx, g).await;
        settle().await;
        assert_eq!(
            order(&s1),
            vec!["two", "three", "one"],
            "master order on cold open"
        );
    }

    // Reopen with the warm cache — same Dio, cache retains the 3 rows.
    let s2 = dio.table_scenery().open().await?;
    let mut rx = s2.subscribe();
    s2.set_viewport(0..3, 0..0);
    settle().await;
    let _ = wait_for_gen(&mut rx, 0).await;
    settle().await;
    assert_eq!(
        order(&s2),
        vec!["two", "three", "one"],
        "warm-cache reopen must show the master's order, not the cache's id order"
    );
    Ok(())
}

/// A warm cache can outlive rows the source has since lost (the redb file
/// survives a restart; a regenerated source does not). Once the refetch
/// states the real total, slots past it are gone: `loaded` never exceeds
/// the total.
#[tokio::test]
async fn warm_reopen_drops_cached_rows_past_the_stated_total() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let cache = tmp.path().join("c.redb");
    let backend: Backend = Arc::new(Mutex::new(vec![
        ("1".into(), rec("one", 10)),
        ("2".into(), rec("two", 30)),
        ("3".into(), rec("three", 20)),
    ]));
    let lens = paged_lens(cache, backend.clone());
    let dio = lens.dio(master()).build().await?;

    {
        let s1 = dio.table_scenery().open().await?;
        let mut rx = s1.subscribe();
        let g = u64::from(*rx.borrow_and_update());
        s1.set_viewport(0..3, 0..0);
        wait_for_gen(&mut rx, g).await;
        settle().await;
    }

    // The source loses two rows while no view is open; the cache keeps them.
    backend.lock().unwrap().retain(|(id, _)| id == "2");

    let s2 = dio.table_scenery().open().await?;
    let mut rx = s2.subscribe();
    s2.set_viewport(0..3, 0..0);
    settle().await;
    let _ = wait_for_gen(&mut rx, 0).await;
    settle().await;

    assert_eq!(s2.row_count(), 1, "the refetch states the real total");
    assert_eq!(order(&s2), vec!["two"]);
    assert_eq!(
        s2.view_stats().loaded,
        1,
        "cached slots past the stated total are not loaded rows",
    );
    Ok(())
}

/// A warm reopen shows its cached rows *immediately* — settled, non-empty, no
/// loading state — so navigating back to a grid never flashes a loading
/// skeleton over data already held. A cold open (empty cache) still reports
/// loading. The authoritative order is restored silently by the on-open
/// refetch (covered by the test above).
#[tokio::test]
async fn warm_reopen_is_settled_at_once_cold_open_is_loading() -> Result<()> {
    use vantage_diorama::LoadState;

    let tmp = TempDir::new().unwrap();
    let cache = tmp.path().join("c.redb");
    let backend: Backend = Arc::new(Mutex::new(vec![
        ("1".into(), rec("one", 10)),
        ("2".into(), rec("two", 30)),
        ("3".into(), rec("three", 20)),
    ]));
    let lens = paged_lens(cache, backend.clone());
    let dio = lens.dio(master()).build().await?;

    // Cold open: nothing cached yet, so the view reports loading.
    {
        let cold = dio.table_scenery().open().await?;
        assert_eq!(
            cold.load_state(),
            LoadState::Loading,
            "a cold paged open (empty cache) reports loading",
        );
        let mut rx = cold.subscribe();
        let g = u64::from(*rx.borrow_and_update());
        cold.set_viewport(0..3, 0..0);
        wait_for_gen(&mut rx, g).await;
        settle().await;
    }

    // Warm reopen: the cache holds the rows — the view is settled with rows
    // the instant it opens, before any fetch has run.
    let warm = dio.table_scenery().open().await?;
    assert_ne!(
        warm.load_state(),
        LoadState::Loading,
        "a warm paged reopen must not report loading",
    );
    assert_eq!(
        warm.row_count(),
        3,
        "a warm paged reopen shows its cached rows at once",
    );
    assert!(
        warm.row(0).is_some(),
        "the first cached row is present immediately, so no skeleton renders",
    );
    Ok(())
}

/// The cache lists rows in the order they first arrived, so a warm reopen
/// shows the source's order before any fetch: not the ids as text (10, 2,
/// a, b) and not as numbers.
#[tokio::test]
async fn warm_reopen_seats_rows_in_the_order_they_arrived() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let cache = tmp.path().join("c.redb");
    let ids = ["b", "10", "a", "2"];
    let backend: Backend = Arc::new(Mutex::new(
        ids.iter().map(|id| (id.to_string(), rec(id, 0))).collect(),
    ));
    let lens = paged_lens_in_arrival_order(cache, backend);
    let dio = lens.dio(master()).build().await?;

    {
        let cold = dio.table_scenery().open().await?;
        cold.set_viewport(0..4, 0..0);
        settle().await;
        assert_eq!(order(&cold), ids);
    }

    let warm = dio.table_scenery().open().await?;
    assert_eq!(order(&warm), ids);
    Ok(())
}

/// A far window puts rows in the cache that don't follow the rows before
/// them, so the order they arrived in places them wrong. A warm reopen
/// seats only what its re-pull reads again: no slot keeps another row's
/// record, and the far rows load at their own places when asked for.
#[tokio::test(flavor = "multi_thread")]
async fn a_warm_reopen_after_a_far_window_shows_no_row_at_another_rows_place() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let rows: Vec<(String, Record<CborValue>)> = (0..300)
        .map(|i| (format!("id{i:04}"), rec(&format!("r{i}"), i)))
        .collect();
    let shell = rows
        .iter()
        .fold(MockShell::new(), |s, (id, r)| s.with_record(id, r.clone()));
    // Rows at their index, and no total stated: the end is found by paging
    // or counted.
    let loader = Loader::paged(move |_cx, range, _query, sink| {
        let rows = rows.clone();
        async move {
            for idx in range {
                if let Some((id, r)) = rows.get(idx) {
                    sink.push(idx, id.clone(), r.clone()).await?;
                }
            }
            Ok(())
        }
    });
    let lens = redb_lens(tmp.path().join("c.redb"), loader);
    let dio = lens
        .dio(master_over(shell, &[("name", "String"), ("pos", "i64")]))
        .build()
        .await?;
    let at = |view: &Arc<dyn TableScenery>, p: usize| col_at(view, p, "name");

    {
        let first = dio.table_scenery().page_size(10).open().await?;
        first.set_viewport(0..100, 0..0);
        poll_until("rows 0-99", || (0..100).all(|p| first.row(p).is_some())).await;
        first.set_viewport(150..160, 0..0);
        poll_until("rows 150-159", || at(&first, 159).is_some()).await;
    }
    settle().await;

    let warm = dio.table_scenery().page_size(10).open().await?;
    poll_until("the count", || warm.view_stats().total == Some(300)).await;
    settle().await;
    for p in 0..300 {
        if let Some(name) = at(&warm, p) {
            assert_eq!(name, format!("r{p}"), "slot {p} holds another row");
        }
    }
    warm.set_viewport(150..160, 0..0);
    poll_until("rows 150-159 at their places", || {
        at(&warm, 150).as_deref() == Some("r150")
    })
    .await;
    Ok(())
}
