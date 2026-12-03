//! `type: binary` columns: bytes in, the same bytes out, NULL as NULL, text
//! refused, and lists that don't read them. A backend's `vista` module
//! supplies `async fn binary_files(suffix: &str) -> (DB, String)`: an empty
//! table with a text `id`, a text `name` and a nullable `content` of the
//! dialect's byte type, returning its name. `vista_tests!` invokes it with
//! the dialect's YAML driver key.

macro_rules! vista_binary_tests {
    ($block:literal) => {
        mod binary {
            use ciborium::Value as CborValue;
            use vantage_dataset::prelude::*;
            use vantage_types::Record;
            use vantage_vista::{Vista, VistaFactory};

            use super::{TestResult, binary_files};

            async fn files(suffix: &str) -> Vista {
                let (db, name) = binary_files(suffix).await;
                db.vista_factory()
                    .from_yaml(&yaml(&name))
                    .expect("binary vista loads")
            }

            fn yaml(name: &str) -> String {
                let block = $block;
                format!(
                    "name: {name}\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  \
                     name: {{ type: string }}\n  content: {{ type: binary }}\n\
                     {block}:\n  table: {name}\n"
                )
            }

            fn row(name: &str, content: CborValue) -> Record<CborValue> {
                [
                    ("name".to_string(), CborValue::Text(name.into())),
                    ("content".to_string(), content),
                ]
                .into_iter()
                .collect()
            }

            /// What goes into a binary column comes back as it went in: bytes
            /// with a zero and a 0xFF among them, NULL as NULL (not as empty
            /// bytes), empty bytes as empty bytes. Through a script, bytes
            /// just under its array limit (1,000,000) read into a `Blob` and
            /// written back arrive byte for byte, and bytes just over it fail
            /// with the size-limit error rather than arrive cut short. (Each
            /// backend's capability test says whether it advertises `Binary`;
            /// MySQL doesn't yet.)
            #[tokio::test(flavor = "multi_thread")]
            async fn binary_column_keeps_its_bytes() -> TestResult {
                let (db, name) = binary_files("bytes").await;
                let vista = db.vista_factory().from_yaml(&yaml(&name))?;

                let bytes = CborValue::Bytes(vec![0, 255, 1, 2]);
                vista.insert_value("f1", &row("a.bin", bytes.clone())).await?;
                vista.insert_value("n", &row("none", CborValue::Null)).await?;
                vista
                    .insert_value("e", &row("empty", CborValue::Bytes(vec![])))
                    .await?;
                assert_eq!(vista.get_value("f1").await?.expect("inserted")["content"], bytes);
                assert_eq!(
                    vista.get_value("n").await?.expect("inserted")["content"],
                    CborValue::Null
                );
                assert_eq!(
                    vista.get_value("e").await?.expect("inserted")["content"],
                    CborValue::Bytes(vec![])
                );

                #[cfg(feature = "rhai")]
                {
                    use std::sync::Arc;
                    use vantage_rhai::{Block, Env, Host, Limits};
                    use vantage_vista::VistaResolver;
                    use vantage_vista::rhai::{DataVocab, Terminals, Writes};

                    let bytes =
                        |len: usize| -> Vec<u8> { (0..len).map(|i| (i % 251) as u8).collect() };
                    let under = bytes(900_000);
                    let over = bytes(1_000_001);
                    vista
                        .insert_value("src", &row("under.bin", CborValue::Bytes(under.clone())))
                        .await?;
                    vista
                        .insert_value("big", &row("over.bin", CborValue::Bytes(over)))
                        .await?;

                    let resolver: Arc<dyn VistaResolver> = {
                        let (db, yaml) = (db.clone(), yaml(&name));
                        Arc::new(move |_: &str| db.vista_factory().from_yaml(&yaml))
                    };
                    let (len, refused) = tokio::task::spawn_blocking(move || {
                        let host = Host::builder(Limits::background())
                            .vocab(
                                DataVocab::new(Terminals::ReadWrite {
                                    limit: None,
                                    writes: Writes::Allowed,
                                })
                                .with_resolver(resolver),
                            )
                            .build();
                        let run = |script: &str| {
                            host.compile_uncached(&Block::from(script))
                                .and_then(|s| s.eval(&Env::new()))
                                .map_err(|e| e.to_string())
                        };
                        let len = run(
                            r#"
                            let content = table("files").get("src").content;
                            table("files").insert(#{ id: "copy", name: "copy.bin", content: content });
                            content.len()
                        "#,
                        )
                        .map(|d| d.as_int().unwrap());
                        let refused = run(r#"table("files").get("big").content.len()"#);
                        (len, refused)
                    })
                    .await?;
                    assert_eq!(len? as usize, under.len());
                    let copy = vista.get_value("copy").await?.expect("written");
                    assert!(copy["content"] == CborValue::Bytes(under), "bytes differ");
                    let err = refused.expect_err("over the limit");
                    assert!(err.contains("size limit"), "{err}");
                }
                Ok(())
            }

            /// Text is not taken for bytes, on insert or patch: it is refused
            /// as an invalid value naming the column, and nothing is stored.
            #[tokio::test]
            async fn text_into_binary_is_refused() -> TestResult {
                let vista = files("text").await;
                let err = vista
                    .insert_value("t", &row("t.txt", CborValue::Text("hello".into())))
                    .await
                    .expect_err("refused");
                assert!(err.is_invalid_value(), "{err:?}");
                assert!(err.to_string().contains("expected bytes"), "{err}");
                assert!(err.to_string().contains("content"), "{err}");
                assert!(vista.get_value("t").await?.is_none());

                // A long refused value is cut in the message.
                let long = CborValue::Text("x".repeat(10_000));
                let err = vista
                    .insert_value("t", &row("t.txt", long))
                    .await
                    .expect_err("refused")
                    .to_string();
                assert!(err.contains("expected bytes") && err.contains('…'), "{err}");
                assert!(err.len() < 1_000, "{} bytes", err.len());

                vista.insert_value("t", &row("t.txt", CborValue::Null)).await?;
                let partial: Record<CborValue> =
                    [("content".to_string(), CborValue::Text("hello".into()))]
                        .into_iter()
                        .collect();
                let err = vista
                    .patch_value("t".to_string(), &partial)
                    .await
                    .expect_err("refused");
                assert!(err.to_string().contains("expected bytes"), "{err}");
                Ok(())
            }

            /// A list, a window and the previewed SELECT leave the binary
            /// column out; a get of one row reads it.
            #[tokio::test]
            async fn binary_column_is_not_in_a_list_query() -> TestResult {
                let vista = files("list").await;
                let bytes = CborValue::Bytes(vec![7; 16]);
                vista.insert_value("f1", &row("a.bin", bytes.clone())).await?;

                let sql = vista.preview().query.expect("a SELECT");
                assert!(!sql.contains("content"), "{sql}");
                assert!(sql.contains("name"), "{sql}");

                let listed = vista.list_values().await?;
                assert!(!listed["f1"].contains_key("content"), "{listed:?}");
                assert_eq!(listed["f1"]["name"], CborValue::Text("a.bin".into()));
                let window = vista.fetch_window(0, 10).await?;
                let (_, windowed) = &window.rows[0];
                assert!(!windowed.contains_key("content"), "{windowed:?}");

                let one = vista.get_value("f1").await?.expect("inserted");
                assert_eq!(one["content"], bytes);
                Ok(())
            }

        }
    };
}
