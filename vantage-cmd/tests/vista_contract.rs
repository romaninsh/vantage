//! `vantage_vista::contract` over a local shell-script fixture. The backend
//! is read-only, so there are no write probes.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use serde_json::json;
use vantage_cmd::Cmd;
use vantage_core::{Result, error};
use vantage_dataset::traits::ReadableValueSet;
use vantage_table::table::Table;
use vantage_types::EmptyEntity;
use vantage_types::temporal::duration;
use vantage_vista::contract::{DurationFixture, Foreign, Stored, TxFixture, TxTables};
use vantage_vista::{Capability, FilterOp, Vista, VistaFactory, contract};

/// Rows `alpha` and `beta`, keyed by `name`.
fn items() -> Vista {
    let script = r#"
        let out = run([]);
        if out.exit_code != 0 { throw out.stderr; }
        parse_json(out.stdout).items
    "#;
    let fixture = format!("{}/tests/fixtures/echo_json.sh", env!("CARGO_MANIFEST_DIR"));
    let cmd = Cmd::new(fixture).with_script("items", script);
    let table = Table::<Cmd, EmptyEntity>::new("items", cmd.clone())
        .with_id_column("name")
        .with_column_of::<i64>("size");
    cmd.vista_factory().from_table(table).unwrap()
}

#[tokio::test]
async fn cmd_contract_advertised() {
    contract::check_advertised(&items()).await;
}

#[tokio::test]
async fn cmd_contract_clone() {
    contract::check_clone(&items(), "name", CborValue::Text("beta".into())).await;
}

/// Tasks a script reads from a JSON file. The script ignores its conditions,
/// after checking that a length among them is ISO 8601.
struct Durations(PathBuf);

impl Durations {
    fn write(&self, rows: &[serde_json::Value]) -> Result<()> {
        std::fs::write(&self.0, json!(rows).to_string()).map_err(|e| error!(e.to_string()))
    }
}

#[async_trait]
impl DurationFixture for Durations {
    async fn fresh(&self) -> Vista {
        self.write(&[]).unwrap();
        let yaml = format!(
            r#"
name: tasks
columns:
  id: {{ type: string, flags: [id] }}
  len: {{ type: duration }}
cmd:
  rhai: |
    for c in conditions {{
        if c.field == "len" && c.value != () {{
            let iso = c.value.starts_with("PT") || c.value.starts_with("-PT");
            if !iso {{ throw c.value; }}
        }}
    }}
    parse_json(run(["{}"]).stdout)
"#,
            self.0.display()
        );
        Cmd::new("/bin/cat")
            .vista_factory()
            .from_yaml(&yaml)
            .unwrap()
    }

    fn smallest(&self) -> TimeDelta {
        TimeDelta::nanoseconds(1)
    }

    fn largest(&self) -> TimeDelta {
        TimeDelta::MAX
    }

    async fn stored(&self, _vista: &Vista, _id: &str) -> Result<Stored> {
        Err(error!("a command takes no writes"))
    }

    async fn seed_foreign(&self, _vista: &Vista) -> Result<Vec<Foreign>> {
        let of = |ms: i64| duration(&TimeDelta::milliseconds(ms));
        let cells = [
            (json!("02:00:00.5"), of(7_200_500)),
            (json!("4d 4h"), of(360_000_000)),
            (json!("-00:05:00"), of(-300_000)),
            (json!("45m"), of(2_700_000)),
            (json!("PT2H"), of(7_200_000)),
            (json!("-PT10M"), of(-600_000)),
            (json!("10:00:00"), of(36_000_000)),
            (json!(null), CborValue::Null),
            (json!(""), CborValue::Null),
        ];
        let rows: Vec<_> = cells
            .iter()
            .enumerate()
            .map(|(i, (cell, _))| json!({ "id": format!("f{i}"), "len": cell }))
            .collect();
        self.write(&rows)?;
        Ok(cells
            .into_iter()
            .map(|(cell, reads_as)| Foreign::new("len", cell.to_string(), reads_as))
            .collect())
    }

    async fn seed_unreadable(&self, _vista: &Vista) -> Result<Option<String>> {
        self.write(&[json!({ "id": "u0", "len": 5400 })])?;
        Ok(Some("5400".to_string()))
    }

    /// The driver refuses every aggregate.
    async fn total(&self, _vista: &Vista, _op: &str) -> Result<Option<CborValue>> {
        Ok(None)
    }
}

#[tokio::test]
async fn cmd_durations_contract() {
    let tasks = Durations(Path::new(env!("CARGO_TARGET_TMPDIR")).join("cmd_durations.json"));
    let vista = tasks.fresh().await;
    assert!(vista.capabilities().has(Capability::Window));
    assert!(!vista.capabilities().has(Capability::Order));
    contract::check_durations(&tasks).await;

    let vista = tasks.fresh().await;
    tasks.seed_foreign(&vista).await.unwrap();
    for (given, received, found) in [
        (CborValue::from("-5m"), json!("-PT5M"), &["f2"][..]),
        (CborValue::from(""), json!(null), &["f7", "f8"]),
        (CborValue::Null, json!(null), &["f7", "f8"]),
    ] {
        let equal = vista.clone().with_condition("len", FilterOp::Eq, given);
        let equal = equal.unwrap();
        let preview = equal.preview().query.unwrap();
        let preview: serde_json::Value = serde_json::from_str(&preview).unwrap();
        assert_eq!(preview["scope"]["conditions"][0]["value"], received);
        let rows = equal.list_values().await.unwrap();
        assert_eq!(rows.keys().collect::<Vec<_>>(), found);
    }
}

/// A command has no transactions, and the backend takes no writes. Both
/// tables are the items: the probe reads only the first.
struct Script;

#[async_trait]
impl TxFixture for Script {
    async fn fresh(&self) -> TxTables {
        TxTables::new(items(), items())
    }

    async fn fresh_pool_of_one(&self) -> TxTables {
        self.fresh().await
    }

    fn detects_deadlocks(&self) -> bool {
        false
    }

    fn supports_transactions(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn cmd_transactions_hold_the_contract() {
    contract::check_transactions(&Script).await
}
