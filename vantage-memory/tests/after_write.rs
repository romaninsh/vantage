//! After-write hooks: fire once per write, follow forks, can be cleared, and
//! can write back without firing themselves.

use std::sync::Arc;

use ciborium::Value as CborValue;
use parking_lot::Mutex;
use vantage_dataset::traits::WritableValueSet;
use vantage_memory::{AfterWrite, MemoryStore, MemoryVistaFactory};
use vantage_types::Record;
use vantage_vista::{Transaction, VistaFactory};

fn row(pairs: &[(&str, &str)]) -> Record<CborValue> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), CborValue::Text(v.to_string())))
        .collect()
}

type Seen = Arc<Mutex<Vec<String>>>;

/// A hook that logs `table/id` plus the row's `n`, or `deleted` for a delete.
fn recorder() -> (Seen, AfterWrite) {
    let seen = Seen::default();
    let log = seen.clone();
    let hook: AfterWrite = Arc::new(move |_, table, id, row| {
        let what = match row.and_then(|r| r.get("n")) {
            Some(CborValue::Text(n)) => n.clone(),
            Some(_) => "?".into(),
            None => "deleted".into(),
        };
        log.lock().push(format!("{table}/{id}/{what}"));
        Ok(())
    });
    (seen, hook)
}

#[test]
fn hook_sees_insert_patch_delete() {
    let store = MemoryStore::new();
    let t = store.table("loan");
    let (seen, hook) = recorder();
    store.set_after_write(vec![hook]);

    t.insert_as("a", row(&[("n", "one")])).unwrap();
    t.patch("a", &row(&[("n", "two")]));
    t.replace("a", row(&[("n", "three")]));
    t.delete("a");
    t.delete("a");

    assert_eq!(
        *seen.lock(),
        ["loan/a/one", "loan/a/two", "loan/a/three", "loan/a/deleted"]
    );
}

/// From the store, and through a Vista, where the row is already stored when
/// the hook fails: the hook's error comes back, not `Existed`, even one of
/// conflict kind (a hook passing on its own write's refusal).
#[tokio::test]
async fn hook_error_comes_back_from_insert() {
    let store = MemoryStore::new();
    let t = store.table("loan");
    store.set_after_write(vec![Arc::new(|_, _, _, _| {
        Err(vantage_core::error!("ensure failed").mark_conflict())
    })]);
    let e = t.insert(row(&[("n", "x")])).unwrap_err();
    assert!(e.to_string().contains("ensure failed"), "{e}");

    let loan = MemoryVistaFactory::new(store.clone())
        .from_yaml(LOAN)
        .unwrap();
    let e = loan
        .insert_value("v", &row(&[("n", "y")]))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("ensure failed"), "{e}");
}

#[test]
fn forked_store_keeps_the_hooks() {
    let store = MemoryStore::new();
    store.table("loan");
    let (seen, hook) = recorder();
    store.set_after_write(vec![hook]);

    let fork = store.fork();
    fork.table("loan")
        .insert_as("f", row(&[("n", "fork")]))
        .unwrap();
    assert_eq!(*seen.lock(), ["loan/f/fork"]);

    fork.clear_after_write();
    fork.table("loan")
        .insert_as("g", row(&[("n", "quiet")]))
        .unwrap();
    store
        .table("loan")
        .insert_as("s", row(&[("n", "src")]))
        .unwrap();
    assert_eq!(*seen.lock(), ["loan/f/fork", "loan/s/src"]);
}

#[test]
fn cleared_hooks_do_not_fire() {
    let store = MemoryStore::new();
    let t = store.table("loan");
    let (seen, hook) = recorder();
    store.set_after_write(vec![hook]);
    store.clear_after_write();
    t.insert(row(&[("n", "x")])).unwrap();
    assert!(seen.lock().is_empty());
}

#[test]
fn hook_failing_on_patch_and_delete_is_taken() {
    let store = MemoryStore::new();
    let t = store.table("loan");
    t.insert_as("a", row(&[("n", "one")])).unwrap();
    store.set_after_write(vec![Arc::new(|_, _, id, row| match row {
        Some(_) => Err(vantage_core::error!(format!("patched {id}"))),
        None => Err(vantage_core::error!(format!("deleted {id}"))),
    })]);

    assert!(store.take_after_write_error().is_none());
    assert!(t.patch("a", &row(&[("n", "two")])));
    let first = store.take_after_write_error().unwrap().to_string();
    assert!(first.contains("patched a"), "{first}");
    assert!(store.take_after_write_error().is_none(), "take clears");

    assert!(t.delete("a"));
    let second = store.take_after_write_error().unwrap().to_string();
    assert!(second.contains("deleted a"), "{second}");

    t.insert_as("b", row(&[])).unwrap_err();
    assert!(store.take_after_write_error().is_some());
}

const LOAN: &str = r#"
name: loan
id_column: id
columns:
  id: { type: string, flags: [id] }
  n: { type: string }
"#;

#[tokio::test]
async fn hook_fires_for_transaction_writes_at_commit() {
    let store = MemoryStore::new();
    store
        .table("loan")
        .insert_as("y", row(&[("n", "start")]))
        .unwrap();
    let loan = MemoryVistaFactory::new(store.clone())
        .from_yaml(LOAN)
        .unwrap();
    let (seen, hook) = recorder();
    store.set_after_write(vec![hook]);

    let tx = Transaction::new();
    let wrapped = tx.wrap(&loan);
    wrapped
        .insert_value("x", &row(&[("n", "one")]))
        .await
        .unwrap();
    wrapped
        .patch_value("y", &row(&[("n", "two")]))
        .await
        .unwrap();
    wrapped.delete("y").await.unwrap();
    assert!(seen.lock().is_empty(), "nothing fires before the commit");

    tx.commit().await.unwrap();
    assert_eq!(*seen.lock(), ["loan/x/one", "loan/y/two", "loan/y/deleted"]);
}

#[test]
fn hook_writes_back_without_firing_hooks() {
    let store = MemoryStore::new();
    let loans = store.table("loan");
    let audit = store.table("audit");
    let (seen, recording) = recorder();
    let writing = audit_writer();
    store.set_after_write(vec![writing, recording]);

    loans.insert_as("a", row(&[("n", "one")])).unwrap();

    assert_eq!(audit.ids(), ["loan-a"]);
    assert_eq!(*seen.lock(), ["loan/a/one"]);
}

/// A hook that writes `audit/<table>-<id>` through the store it is handed.
fn audit_writer() -> AfterWrite {
    Arc::new(|store, table, id, _| {
        store.without_hooks(|| {
            store
                .table("audit")
                .insert_as(&format!("{table}-{id}"), row(&[("n", "audited")]))
        })?;
        Ok(())
    })
}

#[test]
fn forked_hook_writes_to_the_fork() {
    let store = MemoryStore::new();
    store.table("loan");
    let audit = store.table("audit");
    store.set_after_write(vec![audit_writer()]);

    let fork = store.fork();
    fork.table("loan")
        .insert_as("f", row(&[("n", "fork")]))
        .unwrap();

    assert_eq!(fork.table("audit").ids(), ["loan-f"]);
    assert!(audit.is_empty(), "the parent was written to");
    assert!(store.table("loan").is_empty());
}
