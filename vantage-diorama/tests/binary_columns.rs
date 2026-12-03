//! A Dio's cache holds no binary cells: a grid lists without them, a record
//! view and a facade `get` read them from the master for their one row.

use std::sync::Arc;

use ciborium::Value as CborValue;
use vantage_core::Result;
use vantage_dataset::traits::ReadableValueSet as _;
use vantage_diorama::{Cache, CacheTable as _, Dio, Lens};
use vantage_types::Record;
use vantage_vista::{Column, Vista, VistaMetadata, mocks::MockShell};

mod support;
use support::copy_master;
use support::spy_cache::{SpyCache, SpyTable};

fn bytes() -> CborValue {
    CborValue::Bytes(vec![0, 255, 1, 2])
}

/// A master `files` holding `f1` with bytes, over a cache the test can read.
async fn files() -> Result<(Dio, Arc<SpyTable>)> {
    let table = Arc::new(SpyTable::default());
    let lens = Lens::builder()
        .cache(Cache::backend(Arc::new(SpyCache(table.clone()))))
        .loader(copy_master())
        .build()?;
    let dio = lens
        .dio(Vista::new("files", files_master()))
        .build()
        .await?;
    Ok((dio, table))
}

fn files_master() -> MockShell {
    let metadata = VistaMetadata::new()
        .with_column(Column::new("id", "String").with_flag("id"))
        .with_column(Column::new("name", "String").with_flag("title"))
        .with_column(Column::new("content", "binary"))
        .with_id_column("id");
    let row: Record<CborValue> = [
        ("id".to_string(), CborValue::Text("f1".into())),
        ("name".to_string(), CborValue::Text("a.bin".into())),
        ("content".to_string(), bytes()),
    ]
    .into_iter()
    .collect();
    MockShell::new()
        .with_metadata(metadata)
        .with_record("f1", row)
}

async fn assert_cache_binary_free(table: &SpyTable) -> Result<()> {
    let cached = table.inner.list_values().await?;
    assert!(cached.contains_key("f1"), "{cached:?}");
    for (id, row) in &cached {
        assert!(!row.contains_key("content"), "{id}: {row:?}");
    }
    Ok(())
}

/// Opening a grid, then the record: the record shows the stored bytes, and
/// the cache still holds none.
#[tokio::test]
async fn a_record_after_a_grid_reads_the_bytes_from_the_master() -> Result<()> {
    let (dio, table) = files().await?;
    let grid = dio.table_scenery().open().await?;
    let listed = (0..grid.row_count()).filter_map(|i| grid.row(i));
    for row in listed {
        assert!(!row.record.contains_key("content"), "{:?}", row.record);
    }

    let record = dio.record_scenery("f1").open().await?;
    let shown = record.record().expect("found");
    assert_eq!(shown.record.get("content"), Some(&bytes()));
    assert_cache_binary_free(&table).await
}

/// A facade `get` reads the bytes; a facade list doesn't.
#[tokio::test]
async fn a_facade_get_reads_the_bytes_and_caches_none() -> Result<()> {
    let (dio, table) = files().await?;
    let vista = dio.cached();
    let listed = vista.list_values().await?;
    assert!(!listed["f1"].contains_key("content"), "{listed:?}");
    let got = vista.get_value("f1").await?.expect("found");
    assert_eq!(got.get("content"), Some(&bytes()));
    assert_cache_binary_free(&table).await
}

/// A write narrowed by a condition on a binary column is refused: the held
/// row comes without its bytes, so `content is null` would admit `f1`, which
/// holds some.
#[tokio::test]
async fn a_write_narrowed_on_a_binary_column_is_refused() -> Result<()> {
    use vantage_dataset::traits::WritableValueSet as _;
    use vantage_vista::FilterOp;

    let (dio, _) = files().await?;
    let mut without_content = dio.cached();
    without_content.add_condition("content", FilterOp::Is, CborValue::Null)?;
    let patch: Record<CborValue> = [("name".to_string(), CborValue::Text("b.bin".into()))]
        .into_iter()
        .collect();
    let err = without_content
        .patch_value("f1", &patch)
        .await
        .expect_err("refused");
    assert!(err.to_string().contains("binary column `content`"), "{err}");
    Ok(())
}

/// A peer on the same hub writing only `f1`'s bytes refreshes an open
/// record: the cached row, held without bytes, is unchanged, so the event
/// can't wait for a difference there.
#[tokio::test]
async fn a_peer_changing_only_the_bytes_refreshes_an_open_record() -> Result<()> {
    use vantage_diorama::ChangeFlash;

    let lens = support::memory_lens(copy_master());
    let shell = files_master();
    let a = lens
        .dio(Vista::new("files", shell.clone()))
        .hub("files")
        .build()
        .await?;
    let b = lens
        .dio(Vista::new("files for b", shell))
        .hub("files")
        .build()
        .await?;
    let record = b.record_scenery("f1").open().await?;
    support::poll_until("b shows the bytes", || {
        record
            .record()
            .and_then(|r| r.record.get("content").cloned())
            == Some(bytes())
    })
    .await;

    let new_bytes = CborValue::Bytes(vec![9, 9]);
    let patch: Record<CborValue> = [("content".to_string(), new_bytes.clone())]
        .into_iter()
        .collect();
    a.flash(ChangeFlash::partial("f1", patch)).await?;

    support::poll_until("b shows the new bytes", || {
        record
            .record()
            .and_then(|r| r.record.get("content").cloned())
            == Some(new_bytes.clone())
    })
    .await;
    Ok(())
}
