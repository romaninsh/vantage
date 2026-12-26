use std::sync::Arc;

use ciborium::Value as CborValue;
use vantage_memory::{MemoryStore, MemoryVistaFactory};
use vantage_rhai::rhai::{Array, Blob, Dynamic, Map as RhaiMap};
use vantage_rhai::{Block, Dates, Env, Host, Ip, Limits};
use vantage_types::{Record, temporal};
use vantage_vista::rhai::{
    cbor_to_dynamic, dynamic_to_cbor, map_to_record, record_to_dynamic, record_to_map,
};
use vantage_vista::{VistaFactory, VistaResolver};

use super::support::{host_with, read_write_terminals, rec, run};

fn text(s: &str) -> CborValue {
    CborValue::Text(s.into())
}

#[test]
fn an_address_crosses_to_cbor_as_its_canonical_text() {
    let ip = Ip::new("::ffff:203.0.113.7".parse().unwrap(), Some("gb".into()));
    assert_eq!(
        dynamic_to_cbor(Dynamic::from(ip)).unwrap(),
        text("203.0.113.7")
    );
    let v6 = Ip::new("2001:DB8:0:0:0:0:0:1".parse().unwrap(), None);
    assert_eq!(
        dynamic_to_cbor(Dynamic::from(v6)).unwrap(),
        text("2001:db8::1")
    );
}

#[test]
fn scalars_cross_to_cbor_and_back() {
    assert_eq!(dynamic_to_cbor(Dynamic::UNIT).unwrap(), CborValue::Null);
    assert_eq!(
        dynamic_to_cbor(Dynamic::from(true)).unwrap(),
        CborValue::Bool(true)
    );
    assert_eq!(
        dynamic_to_cbor(Dynamic::from(7_i64)).unwrap(),
        CborValue::Integer(7.into())
    );
    assert_eq!(
        dynamic_to_cbor(Dynamic::from(2.5_f64)).unwrap(),
        CborValue::Float(2.5)
    );
    assert_eq!(
        dynamic_to_cbor(Dynamic::from("x".to_string())).unwrap(),
        text("x")
    );
    assert_eq!(dynamic_to_cbor(Dynamic::from('c')).unwrap(), text("c"));
    assert_eq!(
        dynamic_to_cbor(Dynamic::from_blob(vec![1, 2])).unwrap(),
        CborValue::Bytes(vec![1, 2])
    );

    assert!(cbor_to_dynamic(&CborValue::Null).is_unit());
    assert!(cbor_to_dynamic(&CborValue::Bool(true)).as_bool().unwrap());
    assert_eq!(
        cbor_to_dynamic(&CborValue::Integer(9.into()))
            .as_int()
            .unwrap(),
        9
    );
    assert_eq!(
        cbor_to_dynamic(&CborValue::Float(1.5)).as_float().unwrap(),
        1.5
    );
    assert_eq!(cbor_to_dynamic(&text("hi")).into_string().unwrap(), "hi");
    assert!(cbor_to_dynamic(&CborValue::Bytes(vec![1])).is_blob());
}

#[test]
fn a_record_id_renders_as_table_colon_id_and_a_datetime_as_its_text() {
    let thing = CborValue::Tag(8, Box::new(CborValue::Array(vec![text("user"), text("1")])));
    assert_eq!(cbor_to_dynamic(&thing).into_string().unwrap(), "user:1");
    let dt = CborValue::Tag(0, Box::new(text("2026-01-01T00:00:00Z")));
    assert_eq!(
        cbor_to_dynamic(&dt).into_string().unwrap(),
        "2026-01-01T00:00:00Z"
    );
}

#[test]
fn an_integer_beyond_i64_becomes_a_decimal_string_not_a_wraparound() {
    let n = i128::from(i64::MIN) - 1;
    let big = CborValue::Integer(n.try_into().unwrap());
    assert_eq!(cbor_to_dynamic(&big).into_string().unwrap(), n.to_string());
}

#[test]
fn arrays_and_maps_round_trip() {
    let mut map = RhaiMap::new();
    map.insert(
        "ids".into(),
        Dynamic::from(vec![Dynamic::from(1_i64), Dynamic::from("x".to_string())]),
    );
    let cbor = dynamic_to_cbor(Dynamic::from(map)).unwrap();
    let CborValue::Map(pairs) = &cbor else {
        panic!("{cbor:?}")
    };
    assert_eq!(pairs[0].0, text("ids"));
    assert!(matches!(&pairs[0].1, CborValue::Array(a) if a.len() == 2));
    let back = cbor_to_dynamic(&cbor);
    assert!(back.is_map());
    let items = back
        .cast::<RhaiMap>()
        .remove("ids")
        .unwrap()
        .into_array()
        .unwrap();
    assert_eq!(items.len(), 2);
    let _: Array = items;
}

#[test]
fn an_instant_travels_as_a_cbor_datetime() {
    let at = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert_eq!(
        dynamic_to_cbor(Dynamic::from(at)).unwrap(),
        CborValue::Tag(0, Box::new(text(&at.to_rfc3339())))
    );
}

#[test]
fn a_script_date_travels_as_a_midnight_cbor_datetime() {
    let host = Host::builder(Limits::background()).vocab(Dates).build();
    let due: Dynamic = host
        .engine()
        .eval(r#"date("2026-01-31").add_months(1)"#)
        .unwrap();
    assert_eq!(
        dynamic_to_cbor(due).unwrap(),
        CborValue::Tag(0, Box::new(text("2026-02-28T00:00:00+00:00")))
    );
}

#[test]
fn a_duration_crosses_as_its_carrier_at_any_depth() {
    let length = temporal::duration(&chrono::TimeDelta::milliseconds(9_900_500));
    let row = CborValue::Map(vec![
        (text("len"), length.clone()),
        (text("splits"), CborValue::Array(vec![length.clone()])),
        (text("info"), CborValue::Map(vec![(text("len"), length)])),
    ]);
    let CborValue::Map(mut sorted) = row.clone() else {
        unreachable!()
    };
    // A script's map is sorted by key.
    sorted.sort_by_key(|(k, _)| k.as_text().unwrap().to_string());

    let read = cbor_to_dynamic(&row);
    assert_eq!(
        dynamic_to_cbor(read.clone()).unwrap(),
        CborValue::Map(sorted)
    );

    let host = Host::builder(Limits::background()).vocab(Dates).build();
    let script = host
        .compile(&Block::from(
            r#"row.len > "2h" && row.splits[0] + row.info.len == duration("5h30m1s")"#,
        ))
        .unwrap();
    let longer = script.eval(&Env::new().var("row", read)).unwrap();
    assert!(longer.as_bool().unwrap());
}

/// SurrealDB's own tags 13 and 14, as a rule hook sees them.
#[test]
fn a_drivers_own_duration_is_a_duration_too() {
    let pair = CborValue::Array(vec![CborValue::Integer(9900.into())]);
    let carrier = temporal::duration(&chrono::TimeDelta::minutes(165));
    for native in [
        CborValue::Tag(13, Box::new(text("2h45m"))),
        CborValue::Tag(14, Box::new(pair)),
    ] {
        assert_eq!(dynamic_to_cbor(cbor_to_dynamic(&native)).unwrap(), carrier);
    }
}

/// Nothing readable to hand over, but a NULL would look like an empty cell.
#[test]
fn a_malformed_duration_stays_visible() {
    for payload in [
        CborValue::Null,
        CborValue::Integer(90.into()),
        CborValue::Map(vec![(CborValue::Integer(2.into()), text("soon"))]),
    ] {
        let broken = CborValue::Tag(temporal::TAG_DURATION, Box::new(payload));
        let read = cbor_to_dynamic(&broken).into_string().unwrap();
        assert!(read.starts_with("unreadable duration"), "{read}");
        assert!(temporal::parse_duration(&read).is_err());
    }
}

#[test]
fn a_value_with_no_cbor_story_is_an_error_naming_its_type() {
    #[derive(Clone)]
    struct Opaque;
    let err = dynamic_to_cbor(Dynamic::from(Opaque)).unwrap_err();
    assert!(err.to_string().contains("Opaque"), "{err}");

    let nested = Dynamic::from(vec![Dynamic::from(Opaque)]);
    assert!(dynamic_to_cbor(nested).is_err());
}

/// A memory table `files` with a `binary` column `content`: `b` holds
/// [0, 255, 1, 2], `n` holds NULL.
fn files() -> (MemoryStore, vantage_rhai::Host) {
    let store = MemoryStore::new();
    let factory = MemoryVistaFactory::new(store.clone());
    let resolver: Arc<dyn VistaResolver> = Arc::new(move |_: &str| {
        factory.from_yaml(
            "name: files\nid_column: id\ncolumns:\n  id: { type: string, flags: [id] }\n  \
             content: { type: binary }\n",
        )
    });
    let files = store.table("files");
    let row = |content: CborValue| -> Record<CborValue> {
        [("content".to_string(), content)].into_iter().collect()
    };
    files
        .insert_as("b", row(CborValue::Bytes(vec![0, 255, 1, 2])))
        .unwrap();
    files.insert_as("n", row(CborValue::Null)).unwrap();
    (store, host_with(resolver, read_write_terminals()))
}

#[test]
fn bytes_become_a_blob() {
    let (_store, host) = files();
    let content = run(&host, r#"table("files").get("b").content"#).unwrap();
    assert!(content.is_blob(), "{}", content.type_name());
    assert_eq!(content.cast::<Blob>(), vec![0, 255, 1, 2]);
    let len = run(&host, r#"table("files").get("b").content.len()"#).unwrap();
    assert_eq!(len.as_int().unwrap(), 4);
    // NULL is a missing value, not an empty blob.
    assert!(
        run(&host, r#"table("files").get("n").content"#)
            .unwrap()
            .is_unit()
    );
}

#[test]
fn blob_writes_as_bytes() {
    let (store, host) = files();
    let patched = run(
        &host,
        r#"let b = blob(3, 0x41); b[0] = 0; table("files").patch("n", #{ content: b })"#,
    )
    .unwrap();
    assert!(patched.as_bool().unwrap());
    let stored = store.table("files").get("n").unwrap();
    assert_eq!(
        stored.get("content"),
        Some(&CborValue::Bytes(vec![0, 0x41, 0x41]))
    );
}

#[test]
fn records_convert_to_rhai_maps_and_back() {
    let record = rec(&[("a", 1), ("b", 2)]);
    let map = record_to_map(&record);
    assert_eq!(map.len(), 2);
    assert_eq!(map["a"].as_int().unwrap(), 1);
    assert!(record_to_dynamic(&record).is_map());
    assert_eq!(map_to_record(map).unwrap(), record);

    let mut bad = RhaiMap::new();
    #[derive(Clone)]
    struct Opaque;
    bad.insert("x".into(), Dynamic::from(Opaque));
    assert!(map_to_record(bad).is_err());
}
