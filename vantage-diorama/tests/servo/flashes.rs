//! `flash()` freezes the error signal: a patch of only the dirty fields, an
//! insert from `servo_new`, a delete.

use std::sync::Arc;
use std::time::Duration;

use ciborium::Value as CborValue;
use tokio::sync::Semaphore;
use vantage_core::Result;
use vantage_dataset::traits::ReadableValueSet;
use vantage_diorama::{ChangeEvent, ChangeFlash, DioEvent, FlashKind, FlashOutcome, IdStrategy};

use crate::support::chunk::wait_for_gen;
use crate::support::text;
use crate::{dio_over, int, link, product_shell, rec, routed_dio};

// ---- flash: freeze the error signal ----------------------------------------

#[tokio::test]
async fn flash_patches_only_the_dirty_fields() -> Result<()> {
    let shell = product_shell();
    let dio = dio_over(&shell).await?;
    let servo = dio.servo("p1").await?;

    // The master moves on its own AFTER our cache/baseline snapshot: a
    // whole-record write would clobber this with the stale stock=10.
    shell.set_field("p1", "stock", int(77));

    servo.set("name", text("Tea"));
    let flash = servo.flash().await?.expect("dirty servo produces a flash");

    assert_eq!(flash.kind(), &FlashKind::Patch);
    assert_eq!(flash.patch().len(), 1, "only the error signal travels");
    assert_eq!(flash.patch().get("name"), Some(&text("Tea")));

    let master_row = dio.master().get_value("p1").await?.unwrap();
    assert_eq!(master_row.get("name"), Some(&text("Tea")), "patch landed");
    assert_eq!(
        master_row.get("stock"),
        Some(&int(77)),
        "untouched fields never travel — the master's own value survives"
    );
    Ok(())
}

#[tokio::test]
async fn flash_with_zero_error_is_a_no_op() -> Result<()> {
    let shell = product_shell();
    let dio = dio_over(&shell).await?;
    let servo = dio.servo("p1").await?;

    assert!(
        servo.flash().await?.is_none(),
        "nothing dirty, nothing fired"
    );
    Ok(())
}

#[tokio::test]
async fn a_fired_flash_is_frozen_against_later_edits() -> Result<()> {
    let shell = product_shell();
    let dio = dio_over(&shell).await?;
    let servo = dio.servo("p1").await?;

    servo.set("name", text("Tea"));
    let flash = servo.flash().await?.unwrap();

    // Keep editing after the shutter fired; the emitted flash must not move.
    servo.set("name", text("Espresso"));
    servo.set("price", int(9));

    assert_eq!(flash.patch().len(), 1);
    assert_eq!(flash.patch().get("name"), Some(&text("Tea")));
    assert_eq!(
        flash.before().and_then(|b| b.get("name").cloned()),
        Some(text("Coffee")),
        "the pre-image is the baseline at fire time"
    );
    Ok(())
}

/// A link picked as text comes back as a link. Were it still an edit, the
/// next save would put it back over somebody else's change.
#[tokio::test]
async fn a_link_saved_as_text_follows_upstream_again() -> Result<()> {
    for (picked, stored, taken) in [
        ("user:7", link("user", 7), true),
        ("user:ab", link("user", "ab"), true),
        ("user:007", link("user", "007"), true),
        // Another record: one the store chose, and one that only reads the same.
        ("user:7", link("user", "ab"), false),
        ("user:7", link("user", "7"), false),
    ] {
        saved_link(picked, &stored, taken, false).await?;
        saved_link(picked, &stored, taken, true).await?;
    }
    Ok(())
}

/// Save `picked`, which the backend stores as `stored`, and let somebody else
/// save another owner: after it, or `queued` behind it. The servo has `taken`
/// the stored link for its own, or still holds an edit.
async fn saved_link(picked: &str, stored: &CborValue, taken: bool, queued: bool) -> Result<()> {
    let case = format!("{picked} as {stored:?}, queued: {queued}");
    let shell = product_shell();
    // Reads as `user:7` and leads nowhere: picking 7 again repairs it.
    shell.set_field("p1", "owner", link("user", "7"));
    let (sent, saved) = (text(picked), stored.clone());
    let writes = Arc::new(Semaphore::new(0));
    let gate = writes.clone();
    let dio = routed_dio(&shell, move |_cx, flash| {
        let mut row = flash.before().cloned().unwrap_or_default();
        row.extend(flash.patch().clone());
        match flash.patch().get("owner") {
            Some(owner) if *owner == sent => row.insert("owner".into(), saved.clone()),
            Some(_) => row.insert("owner".into(), link("user", "else")),
            None => None,
        };
        let gate = gate.clone();
        async move {
            gate.acquire().await.expect("open").forget();
            Ok(FlashOutcome::applied().with_record(row))
        }
    })
    .await?;
    let servo = Arc::new(dio.servo("p1").await?);
    let mut bus = dio.subscribe_events();
    let mut staged = async || {
        let pending =
            async { while !matches!(bus.recv().await, Ok(DioEvent::WritePending { .. })) {} };
        let waited = tokio::time::timeout(Duration::from_secs(5), pending).await;
        waited.expect("the flash was never staged");
    };
    let measured = async |owner: CborValue| {
        let mut generation = servo.subscribe();
        loop {
            let seen = u64::from(*generation.borrow_and_update());
            if servo.baseline().unwrap().get("owner") == Some(&owner) {
                return;
            }
            wait_for_gen(&mut generation, seen).await;
        }
    };
    let save_other = || {
        let dio = dio.clone();
        let other = ChangeFlash::partial("p1", rec(&[("owner", text("user:else"))]));
        tokio::spawn(async move { dio.flash(other).await })
    };

    servo.set("owner", text(picked));
    let saving = {
        let servo = servo.clone();
        tokio::spawn(async move { servo.flash().await })
    };
    staged().await;
    let mut other = None;
    if queued {
        other = Some(save_other());
        staged().await;
    }
    writes.add_permits(1);
    let flash = saving.await.expect("join")?.expect("a pick is sent");
    assert_eq!(flash.patch().get("owner"), Some(&text(picked)));
    if queued {
        // The cache shows the other write. A live master reports the row
        // this one stored.
        assert_eq!(servo.get("owner"), Some(text(picked)), "{case}");
        let mut row = dio.cached().get_value("p1").await?.unwrap();
        row.insert("owner".into(), stored.clone());
        dio.apply_change(ChangeEvent::Updated {
            id: "p1".into(),
            new: Some(row),
        })
        .await?;
        measured(stored.clone()).await;
    }
    let shown = if taken { stored.clone() } else { text(picked) };
    assert_eq!(servo.get("owner"), Some(shown), "{case}");
    if !taken {
        return Ok(());
    }

    writes.add_permits(2);
    let other = other.unwrap_or_else(save_other);
    other.await.expect("join")?;
    measured(link("user", "else")).await;
    servo.set("name", text("Tea"));
    let flash = servo.flash().await?.expect("the name is sent");
    assert_eq!(flash.patch(), &rec(&[("name", text("Tea"))]), "{case}");
    Ok(())
}

// ---- insert / delete --------------------------------------------------------

#[tokio::test]
async fn servo_new_flashes_an_insert() -> Result<()> {
    let shell = product_shell();
    let dio = dio_over(&shell).await?;
    let servo = dio.servo_new(IdStrategy::FromRecord);

    servo.set("id", text("p2"));
    servo.set("name", text("Croissant"));
    servo.set("price", int(2));
    let flash = servo.flash().await?.expect("new record produces a flash");

    assert_eq!(flash.kind(), &FlashKind::Insert);
    assert_eq!(flash.id(), Some("p2"));

    let master_row = dio.master().get_value("p2").await?.unwrap();
    assert_eq!(master_row.get("name"), Some(&text("Croissant")));
    assert!(!servo.is_dirty(), "insert settles the servo clean");
    Ok(())
}

#[tokio::test]
async fn servo_delete_flashes_a_delete() -> Result<()> {
    let shell = product_shell();
    let dio = dio_over(&shell).await?;
    let servo = dio.servo("p1").await?;

    let flash = servo.delete().await?;

    assert_eq!(flash.kind(), &FlashKind::Delete);
    assert!(
        dio.master().get_value("p1").await?.is_none(),
        "master row gone"
    );
    assert!(
        dio.cached().get_value("p1").await?.is_none(),
        "cache row gone"
    );
    Ok(())
}
