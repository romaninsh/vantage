//! A refresh that finds the same rows repaints nothing. A page that polls
//! its source re-pulls the loaded block on every tick; the generation, which
//! is what a grid repaints on, moves only when a row or the total did.

use std::sync::{Arc, Mutex};

use ciborium::Value as CborValue;
use tempfile::TempDir;
use vantage_core::Result;
use vantage_types::Record;

mod support;
use support::chunk::{Backend, master, order, paged_lens, settle};

fn rec(name: &str) -> Record<CborValue> {
    let mut r = Record::new();
    r.insert("name".to_string(), CborValue::Text(name.to_string()));
    r
}

#[tokio::test]
async fn a_refresh_moves_the_generation_only_when_a_row_changed() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let backend: Backend = Arc::new(Mutex::new(vec![
        ("1".into(), rec("one")),
        ("2".into(), rec("two")),
    ]));
    let lens = paged_lens(tmp.path().join("c.redb"), backend.clone());
    let dio = lens.dio(master(&[("name", "String")])).build().await?;
    let view = dio.table_scenery().open().await?;
    view.set_viewport(0..2, 0..0);
    settle().await;
    let loaded = u64::from(*view.subscribe().borrow());

    dio.refresh().await?;
    settle().await;
    assert_eq!(u64::from(*view.subscribe().borrow()), loaded);

    backend.lock().unwrap()[0].1 = rec("uno");
    dio.refresh().await?;
    settle().await;
    assert_ne!(u64::from(*view.subscribe().borrow()), loaded);
    assert_eq!(order(&view, "name"), vec!["uno", "two"]);
    Ok(())
}
