//! A condition on a column named after a SQL keyword. A backend's `vista`
//! module supplies `async fn reserved_words(suffix: &str) -> (DB, String)`: a
//! table with a text `id` and a boolean column `default`, holding `on` (true)
//! and `off` (false). `vista_tests!` invokes it with the dialect's YAML driver
//! key.

macro_rules! vista_reserved_word_tests {
    ($block:literal) => {
        mod reserved_word {
            use ciborium::Value as CborValue;
            use vantage_dataset::prelude::*;
            use vantage_vista::{FilterOp, VistaFactory};

            use super::{TestResult, reserved_words};

            #[tokio::test]
            async fn condition_on_reserved_word_column() -> TestResult {
                let (db, name) = reserved_words("condition").await;
                let block = $block;
                let yaml = format!(
                    r#"
name: {name}
columns:
  id: {{ type: string, flags: [id] }}
  default: {{ type: bool }}
{block}:
  table: {name}
"#
                );
                let vista = db.vista_factory().from_yaml(&yaml)?;
                for (value, expected) in [(true, "on"), (false, "off")] {
                    let mut narrowed = vista.clone();
                    narrowed.add_condition("default", FilterOp::Eq, CborValue::Bool(value))?;
                    let listed: Vec<_> = narrowed.list_values().await?.into_keys().collect();
                    assert_eq!(listed, [expected], "default = {value}");
                }
                Ok(())
            }
        }
    };
}
