//! A window-paged source that never states a total.
//!
//! Offset-paginated APIs without a count endpoint exist everywhere: they
//! serve any `[offset, limit)` you ask for and tell you nothing about how
//! many rows there are. The only honest presentation is a list that grows as
//! you scroll — a full page means "there may be more", a short page means
//! "that was the end".
//!
//! Before the horizon rule, the first full page pinned the inferred total at
//! its own size: `row_count` equalled the loaded rows, the viewport could
//! never reach past them, and no scroll could ever request more — the set
//! froze at one page.

use std::sync::Arc;

use ciborium::Value as CborValue;
use tempfile::TempDir;
use vantage_core::Result;
use vantage_diorama::{Dio, Lens, Loader, TableScenery, ViewState};
use vantage_types::Record;
use vantage_vista::mocks::MockShell;

mod support;
use support::chunk::{master as master_cols, master_over, redb_lens};

/// What the backend actually holds. Deliberately NOT a multiple of any page
/// size in play, so the exact end arrives as a short page.
const REAL_TOTAL: usize = 133;

fn rec(v: usize) -> Record<CborValue> {
    let mut r = Record::new();
    r.insert("v".to_string(), CborValue::Text(format!("v{v}")));
    r
}

fn backend_rows() -> Vec<(String, Record<CborValue>)> {
    (0..REAL_TOTAL)
        .map(|i| (format!("id{i:04}"), rec(i)))
        .collect()
}

/// A master shell holding `rows`. An empty page after a gap is counted at
/// the master, so its count must answer what the loader serves.
fn holding(rows: &[(String, Record<CborValue>)]) -> MockShell {
    rows.iter()
        .fold(MockShell::new(), |s, (id, r)| s.with_record(id, r.clone()))
}

/// Paged lens that never calls `set_total` — the source serves windows and
/// states nothing, ever.
fn total_less_lens(cache: std::path::PathBuf) -> Arc<Lens> {
    let rows = backend_rows();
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
    redb_lens(cache, loader)
}

async fn wait_for(what: &str, scenery: &Arc<dyn TableScenery>, mut ok: impl FnMut() -> bool) {
    let mut rx = scenery.subscribe();
    for _ in 0..100 {
        if ok() {
            return;
        }
        let _ = tokio::time::timeout(std::time::Duration::from_millis(100), rx.changed()).await;
    }
    panic!("timed out waiting for: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn full_pages_extend_the_horizon_until_a_short_page_ends_it() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let lens = total_less_lens(tmp.path().join("c.redb"));
    // A master that can't count: the set's end is found by paging.
    let shell = holding(&backend_rows());
    shell.set_fail_reads(true);
    let dio = lens
        .dio(master_over(shell, &[("v", "String")]))
        .build()
        .await?;
    // Pages the size of the scroll step, so each window starts on a loaded
    // row: an empty page after a gap would be counted, not inferred.
    let scenery = dio.table_scenery().page_size(20).open().await?;

    // The opening fetch returns a full page; the advertised set must reach
    // PAST the loaded rows, or no scroll can ever ask for more.
    wait_for("first page + horizon", &scenery, || {
        let n = scenery.row_count();
        n > 0 && scenery.row(n - 1).is_none()
    })
    .await;
    assert!(
        scenery.has_more(),
        "a total-less source with a full first page has more"
    );

    // Scroll to the horizon until the set stops growing; each round must
    // load rows the previous horizon exposed.
    let mut last = 0;
    for round in 0..64 {
        let n = scenery.row_count();
        if n == last && round > 0 {
            break;
        }
        last = n;
        scenery.set_viewport(n.saturating_sub(20)..n, 0..0);
        wait_for("horizon rows load or end", &scenery, || {
            scenery.row_count() != n || scenery.row(n.saturating_sub(1)).is_some()
        })
        .await;
        // Let a follow-up horizon extension land before sampling.
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        if scenery.row_count() == REAL_TOTAL {
            break;
        }
    }

    // The short page pinned the exact end.
    wait_for("exact total", &scenery, || {
        scenery.row_count() == REAL_TOTAL
    })
    .await;
    assert_eq!(scenery.estimated_total(), Some(REAL_TOTAL));

    // And every advertised row is real — no phantom tail left behind.
    wait_for("tail hydrated", &scenery, || {
        scenery.row(REAL_TOTAL - 1).is_some()
    })
    .await;

    Ok(())
}

type Backend = Arc<std::sync::Mutex<Vec<(String, Record<CborValue>)>>>;
type Fetches = Arc<std::sync::Mutex<Vec<std::ops::Range<usize>>>>;

/// A total-less lens over `backend` that records every range it is asked for.
fn recording_lens(cache: std::path::PathBuf, backend: Backend, fetches: Fetches) -> Arc<Lens> {
    let loader = Loader::paged(move |_cx, range, _query, sink| {
        let rows = backend.lock().unwrap().clone();
        fetches.lock().unwrap().push(range.clone());
        async move {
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

/// A short page proves where the set ends. A viewport reaching that end must
/// not probe past it, but a refresh still re-fetches, so rows added later
/// are picked up.
#[tokio::test(flavor = "multi_thread")]
async fn a_short_page_end_is_not_probed_past() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let backend: Backend = Arc::new(std::sync::Mutex::new(
        (0..6).map(|i| (format!("id{i:04}"), rec(i))).collect(),
    ));
    let fetches: Fetches = Arc::default();
    let lens = recording_lens(tmp.path().join("c.redb"), backend.clone(), fetches.clone());
    let dio = lens.dio(master_cols(&[("v", "String")])).build().await?;
    let scenery = dio.table_scenery().page_size(10).open().await?;

    wait_for("short first page", &scenery, || {
        scenery.estimated_total() == Some(6) && scenery.row(5).is_some()
    })
    .await;
    let opened = fetches.lock().unwrap().len();

    scenery.set_viewport(0..6, 0..0);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let past_end: Vec<_> = fetches.lock().unwrap()[opened..]
        .iter()
        .filter(|r| r.start >= 6)
        .cloned()
        .collect();
    assert!(
        past_end.is_empty(),
        "probed past a proven end: {past_end:?}"
    );
    assert_eq!(scenery.row_count(), 6);

    backend
        .lock()
        .unwrap()
        .extend((6..9).map(|i| (format!("id{i:04}"), rec(i))));
    // The refresh re-fetches the rows on screen; a full page reopens the
    // horizon, and scrolling into it finds the new end.
    scenery.refresh_source();
    wait_for("refresh reopens the horizon", &scenery, || {
        scenery.row_count() > 6
    })
    .await;
    scenery.set_viewport(6..scenery.row_count(), 0..0);
    wait_for("growth loaded to its new end", &scenery, || {
        scenery.row_count() == 9 && scenery.row(8).is_some()
    })
    .await;
    Ok(())
}

/// A total-less source of [`REAL_TOTAL`] rows whose master holds the same
/// rows, so a count at the master answers what the loader serves.
struct Far {
    _tmp: TempDir,
    _dio: Dio,
    shell: MockShell,
    fetches: Fetches,
    scenery: Arc<dyn TableScenery>,
}

impl Far {
    async fn open() -> Result<Self> {
        Self::open_paged(Some(10), true).await
    }

    /// [`Far::open`] over a master that can't count: the set's end stays a
    /// horizon until a page finds it.
    async fn open_uncounted() -> Result<Self> {
        Self::open_paged(Some(10), false).await
    }

    /// `page_size` `None` keeps the scenery's default page size. A master
    /// that doesn't `count` fails every read of its own.
    async fn open_paged(page_size: Option<usize>, count: bool) -> Result<Self> {
        let tmp = TempDir::new().unwrap();
        let rows = backend_rows();
        let shell = holding(&rows);
        shell.set_fail_reads(!count);
        let fetches: Fetches = Arc::default();
        let lens = recording_lens(
            tmp.path().join("c.redb"),
            Arc::new(std::sync::Mutex::new(rows)),
            fetches.clone(),
        );
        let dio = lens
            .dio(master_over(shell.clone(), &[("v", "String")]))
            .build()
            .await?;
        let mut builder = dio.table_scenery();
        if let Some(n) = page_size {
            builder = builder.page_size(n);
        }
        let scenery = builder.open().await?;
        wait_for("first page", &scenery, || scenery.row(9).is_some()).await;
        Ok(Self {
            _tmp: tmp,
            _dio: dio,
            shell,
            fetches,
            scenery,
        })
    }

    /// Jump to `range` and wait until the load that reads it has finished.
    async fn jump(&self, range: std::ops::Range<usize>) {
        let start = range.start;
        self.scenery.set_viewport(range, 0..0);
        wait_for("the jump's load finished", &self.scenery, || {
            let asked = self
                .fetches
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.contains(&start));
            asked && self.scenery.view_stats().state == ViewState::Ready
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_jump_reads_the_rows_asked_for() -> Result<()> {
    let far = Far::open().await?;
    far.scenery.set_viewport(90..100, 0..0);
    wait_for("rows 90-99", &far.scenery, || {
        (90..100).all(|i| far.scenery.row(i).is_some())
    })
    .await;
    assert!(far.scenery.row(50).is_none(), "the rows between were read");
    let between: Vec<_> = far
        .fetches
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.start > 20 && r.start < 90)
        .cloned()
        .collect();
    assert!(between.is_empty(), "paged up to the jump: {between:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn load_more_does_not_cancel_a_viewport() -> Result<()> {
    let far = Far::open().await?;
    far.scenery.set_viewport(90..100, 0..0);
    far.scenery.request_load_more();
    assert!(far.scenery.view_stats().fetching);
    wait_for("the viewport's load ends", &far.scenery, || {
        !far.scenery.view_stats().fetching
    })
    .await;
    assert!(
        (90..100).all(|i| far.scenery.row(i).is_some()),
        "fetching ended before rows 90-99 were held"
    );
    Ok(())
}

/// The count behind the first page and the one an empty page past a gap
/// takes are the same count: whichever lands, the jump ends on it.
#[tokio::test(flavor = "multi_thread")]
async fn a_jump_past_the_end_counts() -> Result<()> {
    let far = Far::open().await?;
    far.scenery.set_viewport(500..510, 0..0);
    wait_for("the count", &far.scenery, || {
        far.scenery.view_stats().total_exact
    })
    .await;
    assert_eq!(far.scenery.estimated_total(), Some(REAL_TOTAL));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_jump_past_the_end_without_a_count_keeps_the_estimate() -> Result<()> {
    let far = Far::open_uncounted().await?;
    let before = far.scenery.estimated_total();
    far.jump(500..510).await;
    assert_eq!(far.scenery.estimated_total(), before);
    assert!(!far.scenery.view_stats().total_exact);
    Ok(())
}

/// Inside the horizon, an empty page without a count ends the set where it
/// starts, as any short page does, so asking for that window again neither
/// fetches nor counts.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_page_inside_the_horizon_without_a_count_ends_the_set() -> Result<()> {
    let far = Far::open_paged(None, false).await?;
    let horizon = far.scenery.estimated_total().expect("a horizon");
    assert!(
        horizon >= 200,
        "the first page is the default size: {horizon}"
    );
    far.jump(180..200).await;

    let fetches = far.fetches.lock().unwrap().len();
    let counts = far.shell.calls().count;
    far.scenery.set_viewport(0..20, 0..0);
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    far.scenery.set_viewport(180..200, 0..0);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(far.fetches.lock().unwrap().len(), fetches, "fetched again");
    assert_eq!(far.shell.calls().count, counts, "counted again");
    assert_eq!(far.scenery.estimated_total(), Some(180));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_jump_to_the_last_rows_ends_the_set() -> Result<()> {
    let far = Far::open().await?;
    wait_for("the count behind the first page", &far.scenery, || {
        far.scenery.view_stats().total_exact
    })
    .await;
    let counts = far.shell.calls().count;
    far.jump(130..140).await;
    assert_eq!(far.scenery.estimated_total(), Some(REAL_TOTAL));
    assert!(far.scenery.view_stats().total_exact);
    assert_eq!(far.shell.calls().count, counts, "counted a proven end");
    Ok(())
}
