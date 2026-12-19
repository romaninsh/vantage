//! The single-file load pipeline: `!include` expansion, hashing, and
//! schema-validated deserialization.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use schemars::JsonSchema;
use serde::Deserialize;
use vantage_inventory::{
    Document, MISSING_INCLUDE_KEY, load_document, load_document_soft, load_yaml_validated,
    parse_document, parse_yaml_validated, schema_for_type, validate_into,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Item {
    name: String,
    #[serde(default)]
    script: Option<String>,
}

fn write(dir: &Path, rel: &str, text: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

fn load(root: &Path, rel: &str) -> anyhow::Result<Document> {
    load_document(&root.join(rel), root)
}

fn error_of(root: &Path, rel: &str) -> String {
    format!("{:#}", load(root, rel).unwrap_err())
}

fn str_value(s: &str) -> serde_yaml_ng::Value {
    serde_yaml_ng::Value::String(s.into())
}

#[test]
fn yaml_yml_and_json_includes_are_spliced_in_as_data_and_recorded() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/shared.yaml", "kind: label\n");
    write(tmp.path(), "page/more.yml", "- name: extra\n");
    write(
        tmp.path(),
        "page/cols.json",
        r#"[{"name":"id"},{"name":"total"}]"#,
    );
    write(
        tmp.path(),
        "page/a.yaml",
        "body:\n  - !include shared.yaml\nmore: !include more.yml\ncolumns: !include cols.json\n",
    );

    let doc = load(tmp.path(), "page/a.yaml").unwrap();
    let mut includes = doc.includes.clone();
    includes.sort();

    assert_eq!(doc.value["body"][0]["kind"], str_value("label"));
    assert_eq!(doc.value["more"][0]["name"], str_value("extra"));
    assert_eq!(doc.value["columns"][1]["name"], str_value("total"));
    assert_eq!(includes.len(), 3);
    assert!(includes[0].ends_with("page/cols.json"), "{includes:?}");
    assert!(includes[1].ends_with("page/more.yml"), "{includes:?}");
    assert!(includes[2].ends_with("page/shared.yaml"), "{includes:?}");
}

#[test]
fn other_extensions_are_included_as_one_string() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/shaped.rhai", "scenery(\"x\").limit(3)\n");
    write(
        tmp.path(),
        "page/a.yaml",
        "observe:\n  script: !include shaped.rhai\n",
    );

    let doc = load(tmp.path(), "page/a.yaml").unwrap();

    assert_eq!(
        doc.value["observe"]["script"],
        str_value("scenery(\"x\").limit(3)\n")
    );
}

#[test]
fn a_nested_include_resolves_from_the_included_files_directory() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/parts/inner.rhai", "1 + 1");
    write(
        tmp.path(),
        "page/parts/mid.yaml",
        "script: !include inner.rhai\n",
    );
    write(
        tmp.path(),
        "page/a.yaml",
        "observe: !include parts/mid.yaml\n",
    );

    let doc = load(tmp.path(), "page/a.yaml").unwrap();

    assert_eq!(doc.value["observe"]["script"], str_value("1 + 1"));
    assert_eq!(doc.includes.len(), 2);
}

#[test]
fn an_include_escaping_the_project_root_is_an_error() {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("proj");
    write(outer.path(), "secret.txt", "nope");
    write(&root, "page/a.yaml", "s: !include ../../secret.txt\n");

    let err = error_of(&root, "page/a.yaml");

    assert!(err.contains("secret.txt"), "{err}");
    assert!(err.contains("a.yaml"), "{err}");
}

#[test]
fn an_include_cycle_is_an_error_listing_the_chain() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/a.yaml", "x: !include b.yaml\n");
    write(tmp.path(), "page/b.yaml", "y: !include a.yaml\n");

    let err = error_of(tmp.path(), "page/a.yaml");

    assert!(err.contains("cycle"), "{err}");
    assert!(err.contains("a.yaml") && err.contains("b.yaml"), "{err}");
}

#[test]
fn an_unknown_tag_is_an_error_naming_the_file_and_the_tag() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/a.yaml", "x: !rhai 1 + 1\n");

    let err = error_of(tmp.path(), "page/a.yaml");

    assert!(err.contains("!rhai"), "{err}");
    assert!(err.contains("a.yaml"), "{err}");
}

#[test]
fn an_include_with_a_non_string_operand_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/a.yaml", "x: !include [a, b]\n");

    let err = error_of(tmp.path(), "page/a.yaml");

    assert!(err.contains("a.yaml"), "{err}");
    assert!(err.contains("sequence"), "{err}");
}

#[test]
fn an_unknown_tag_inside_a_sequence_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/a.yaml", "items:\n  - ok\n  - !bogus 1\n");

    let err = error_of(tmp.path(), "page/a.yaml");

    assert!(err.contains("!bogus"), "{err}");
}

#[test]
fn a_missing_include_names_the_including_file_and_the_missing_path() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/a.yaml", "x: !include gone.rhai\n");

    let err = error_of(tmp.path(), "page/a.yaml");

    assert!(err.contains("a.yaml") && err.contains("gone.rhai"), "{err}");
}

#[test]
fn an_include_that_is_not_utf8_is_an_error_naming_it() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("page/blob.rhai");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::write(&bin, [0xff, 0xfe, 0x00]).unwrap();
    write(tmp.path(), "page/a.yaml", "x: !include blob.rhai\n");

    let err = error_of(tmp.path(), "page/a.yaml");

    assert!(err.contains("blob.rhai"), "{err}");
}

#[test]
fn a_yaml_include_that_does_not_parse_is_an_error_naming_it() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/bad.yaml", "key: [unclosed\n");
    write(tmp.path(), "page/a.yaml", "x: !include bad.yaml\n");

    let err = error_of(tmp.path(), "page/a.yaml");

    assert!(err.contains("bad.yaml"), "{err}");
}

#[test]
fn a_file_included_twice_is_listed_once() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/s.rhai", "s");
    write(
        tmp.path(),
        "page/a.yaml",
        "a: !include s.rhai\nb: !include s.rhai\nc: [!include s.rhai]\n",
    );

    let doc = load(tmp.path(), "page/a.yaml").unwrap();

    assert_eq!(doc.value["a"], doc.value["b"]);
    assert_eq!(doc.value["c"][0], str_value("s"));
    assert_eq!(doc.includes.len(), 1);
}

#[test]
fn the_hash_changes_when_an_included_file_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let s = write(tmp.path(), "page/s.rhai", "one");
    write(tmp.path(), "page/a.yaml", "a: !include s.rhai\n");

    let before = load(tmp.path(), "page/a.yaml").unwrap().hash;
    let same = load(tmp.path(), "page/a.yaml").unwrap().hash;
    std::fs::write(&s, "two").unwrap();
    let after = load(tmp.path(), "page/a.yaml").unwrap().hash;

    assert_eq!(before, same);
    assert_ne!(before, after);
}

#[test]
fn parse_document_resolves_includes_against_the_given_path() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "page/s.rhai", "from-disk");

    let doc = parse_document(
        "s: !include s.rhai\n",
        &tmp.path().join("page/in-memory.yaml"),
        tmp.path(),
    )
    .unwrap();

    assert_eq!(doc.value["s"], str_value("from-disk"));
}

#[test]
fn text_that_is_not_yaml_is_a_parse_error() {
    let tmp = tempfile::tempdir().unwrap();

    let err = parse_document("key: [unclosed\n", &tmp.path().join("a.yaml"), tmp.path());

    assert!(err.is_err());
}

#[test]
fn loading_a_missing_file_is_an_error_naming_the_path() {
    let tmp = tempfile::tempdir().unwrap();

    let err = error_of(tmp.path(), "page/nope.yaml");

    assert!(err.contains("nope.yaml"), "{err}");
}

#[test]
fn schema_for_type_returns_the_same_compiled_schema_each_time() {
    let a = schema_for_type::<Item>().unwrap();
    let b = schema_for_type::<Item>().unwrap();

    assert!(Arc::ptr_eq(&a, &b));
    assert_eq!(a.json["type"], "object");
}

#[test]
fn a_document_breaking_the_schema_fails_validation_naming_each_problem() {
    let err = parse_yaml_validated::<Item>("script: x\nextra: 1\n").unwrap_err();

    let text = format!("{err:#}");
    assert!(text.contains("schema validation failed"), "{text}");
    assert!(text.contains("extra"), "{text}");
    assert!(text.contains("name"), "{text}");
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(dead_code)]
enum Step {
    Form { title: String },
    Confirm { text: String },
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Flow {
    steps: Vec<Step>,
}

/// A newtype round `Step`: its schema is a `$ref` on to `Step`'s.
#[derive(Debug, Deserialize, JsonSchema)]
#[allow(dead_code)]
struct WrappedStep(Step);

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct WrappedFlow {
    steps: Vec<WrappedStep>,
}

#[test]
fn one_of_error_names_the_branch_key() {
    let doc = "steps:\n  - kind: form\n    title: a\n    body: b\n";
    let text = format!("{:#}", parse_yaml_validated::<Flow>(doc).unwrap_err());
    assert!(text.contains("'body' was unexpected"), "{text}");
    let text = format!(
        "{:#}",
        parse_yaml_validated::<WrappedFlow>(doc).unwrap_err()
    );
    assert!(
        text.contains("'body' was unexpected"),
        "through a newtype: {text}"
    );
}

#[test]
fn a_valid_document_deserializes_into_the_typed_value() {
    let item: Item = parse_yaml_validated("name: a\nscript: run\n").unwrap();

    assert_eq!(item.name, "a");
    assert_eq!(item.script.as_deref(), Some("run"));
}

#[test]
fn validate_into_deserializes_a_loaded_document() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "item/a.yaml", "name: a\n");

    let doc = load(tmp.path(), "item/a.yaml").unwrap();
    let item: Item = validate_into(&doc).unwrap();

    assert_eq!(item.name, "a");
    assert_eq!(item.script, None);
}

#[test]
fn included_text_lands_in_a_typed_field() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "item/body.rhai", "1 + 1");
    let file = write(
        tmp.path(),
        "item/a.yaml",
        "name: a\nscript: !include body.rhai\n",
    );

    let item: Item = load_yaml_validated(&file, tmp.path()).unwrap();

    assert_eq!(item.name, "a");
    assert_eq!(item.script.as_deref(), Some("1 + 1"));
}

#[test]
fn a_validation_failure_from_a_file_names_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let file = write(tmp.path(), "item/a.yaml", "name: a\nextra: 1\n");

    let err = load_yaml_validated::<Item>(&file, tmp.path()).unwrap_err();

    let text = format!("{err:#}");
    assert!(text.contains("a.yaml"), "{text}");
    assert!(text.contains("extra"), "{text}");
}

fn soft(root: &Path, rel: &str) -> anyhow::Result<Document> {
    load_document_soft(&root.join(rel), root, "auth")
}

fn soft_error_of(root: &Path, rel: &str) -> String {
    format!("{:#}", soft(root, rel).unwrap_err())
}

fn marker_of(doc: &Document, profile: &str) -> (String, String) {
    let m = &doc.value["auth"][profile][MISSING_INCLUDE_KEY];
    let text = |key: &str| m[key].as_str().unwrap_or_default().to_string();
    (text("path"), text("looked_at"))
}

#[test]
fn a_missing_include_under_an_auth_profile_becomes_a_marker_for_that_profile_only() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  local: none\n  prod: { tokens: !include ../private/t.yaml }\n",
    );
    let root = tmp.path().canonicalize().unwrap();

    let doc = soft(tmp.path(), "api/p.yaml").unwrap();

    assert_eq!(doc.value["auth"]["local"], str_value("none"));
    let (path, looked_at) = marker_of(&doc, "prod");
    assert_eq!(path, "../private/t.yaml");
    assert_eq!(looked_at, root.join("private/t.yaml").display().to_string());
    assert!(doc.value["auth"]["prod"]["tokens"].is_null());
    assert!(doc.includes.contains(&root.join("private/t.yaml")));
}

#[test]
fn a_profile_whose_whole_value_is_a_missing_include_becomes_a_marker() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  local: none\n  prod: !include gone.yaml\n",
    );

    let doc = soft(tmp.path(), "api/p.yaml").unwrap();

    assert_eq!(marker_of(&doc, "prod").0, "gone.yaml");
}

#[test]
fn an_include_nested_deeper_under_a_profile_marks_the_profile() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  prod: { secret: { table: k, fields: !include gone.yaml } }\n",
    );

    let doc = soft(tmp.path(), "api/p.yaml").unwrap();

    assert_eq!(marker_of(&doc, "prod").0, "gone.yaml");
    assert!(doc.value["auth"]["prod"]["secret"].is_null());
}

#[test]
fn a_missing_include_inside_an_included_file_under_a_profile_marks_the_profile() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "api/tokens.yaml", "list: !include gone.yaml\n");
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  prod: { tokens: !include tokens.yaml }\n",
    );

    let doc = soft(tmp.path(), "api/p.yaml").unwrap();

    assert_eq!(marker_of(&doc, "prod").0, "gone.yaml");
}

#[test]
fn a_missing_include_anywhere_else_still_fails_the_document() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "api/routes.yaml",
        "auth: { local: none }\nroutes: !include gone.yaml\n",
    );
    write(
        tmp.path(),
        "api/nested.yaml",
        "routes:\n  r:\n    auth:\n      prod: !include gone.yaml\n",
    );
    write(
        tmp.path(),
        "api/param.yaml",
        "actions:\n  a:\n    params: { auth: !include gone.yaml }\n",
    );
    write(tmp.path(), "api/whole.yaml", "auth: !include gone.yaml\n");
    write(tmp.path(), "api/seq.yaml", "auth: [ !include gone.yaml ]\n");

    for file in ["routes", "nested", "param", "whole", "seq"] {
        let err = soft_error_of(tmp.path(), &format!("api/{file}.yaml"));
        assert!(
            err.contains("gone.yaml") && err.contains("not found"),
            "{file}: {err}"
        );
    }
}

#[test]
fn without_a_soft_key_a_missing_auth_include_fails_as_before() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  prod: { tokens: !include gone.yaml }\n",
    );

    let err = error_of(tmp.path(), "api/p.yaml");

    assert!(
        err.contains("gone.yaml") && err.contains("not found"),
        "{err}"
    );
}

#[test]
fn an_existing_but_broken_include_under_a_profile_still_fails() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "api/bad.yaml", "key: [unclosed\n");
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  prod: { tokens: !include bad.yaml }\n",
    );
    write(tmp.path(), "api/cyc.yaml", "x: !include cyc.yaml\n");
    write(
        tmp.path(),
        "api/q.yaml",
        "auth:\n  prod: !include cyc.yaml\n",
    );
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "t.yaml", "a: 1\n");
    write(
        tmp.path(),
        "api/r.yaml",
        &format!(
            "auth:\n  prod: !include {}/t.yaml\n",
            outside.path().display()
        ),
    );
    write(
        tmp.path(),
        "api/s.yaml",
        "auth:\n  prod: !include ../../escape/gone.yaml\n",
    );

    assert!(soft_error_of(tmp.path(), "api/p.yaml").contains("bad.yaml"));
    assert!(soft_error_of(tmp.path(), "api/q.yaml").contains("cycle"));
    assert!(soft_error_of(tmp.path(), "api/r.yaml").contains("escapes"));
    assert!(soft_error_of(tmp.path(), "api/s.yaml").contains("escapes"));
}

#[test]
fn a_missing_include_does_not_hide_another_error_in_the_same_profile() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "api/bad.yaml", "key: [unclosed\n");
    write(tmp.path(), "api/cyc.yaml", "x: !include cyc.yaml\n");
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "t.yaml", "a: 1\n");
    let outside_path = format!("{}/t.yaml", outside.path().display());

    let cases = [
        ("malformed", "b: !include bad.yaml".to_string(), "bad.yaml"),
        ("tag", "b: !weird x".to_string(), "!weird"),
        ("cycle", "b: !include cyc.yaml".to_string(), "cycle"),
        ("escape", format!("b: !include {outside_path}"), "escapes"),
        (
            "nested",
            "b: { c: !include bad.yaml }".to_string(),
            "bad.yaml",
        ),
        ("seq", "b: [ !include bad.yaml ]".to_string(), "bad.yaml"),
    ];
    for (name, entry, expected) in cases {
        for (label, body) in [
            ("before", format!("{{ {entry}, a: !include gone.yaml }}")),
            ("after", format!("{{ a: !include gone.yaml, {entry} }}")),
        ] {
            write(
                tmp.path(),
                "api/p.yaml",
                &format!("auth:\n  prod: {body}\n"),
            );
            let err = soft_error_of(tmp.path(), "api/p.yaml");
            assert!(err.contains(expected), "{name} {label}: {err}");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_missing_include_does_not_hide_an_unreadable_one() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let locked = write(tmp.path(), "api/locked.yaml", "a: 1\n");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  prod: { a: !include gone.yaml, b: !include locked.yaml }\n",
    );
    if std::fs::read(&locked).is_ok() {
        return;
    }

    let err = soft_error_of(tmp.path(), "api/p.yaml");

    assert!(
        err.contains("locked.yaml") && err.contains("cannot read"),
        "{err}"
    );
}

#[test]
fn a_missing_include_beside_an_existing_one_still_marks_the_profile() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "api/ok.yaml", "- k\n");
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  prod: { a: !include ok.yaml, b: !include gone.yaml, c: !include gone2.yaml }\n",
    );

    let doc = soft(tmp.path(), "api/p.yaml").unwrap();

    assert_eq!(marker_of(&doc, "prod").0, "gone.yaml");
}

#[cfg(unix)]
#[test]
fn a_missing_include_behind_a_symlinked_directory_is_judged_where_the_os_looks() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("api")).unwrap();
    std::os::unix::fs::symlink(outside.path(), tmp.path().join("api/link")).unwrap();
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  prod: !include link/../t.yaml\n",
    );

    let err = soft_error_of(tmp.path(), "api/p.yaml");

    assert!(err.contains("escapes"), "{err}");
}

#[test]
fn an_empty_include_under_a_profile_is_not_a_marker() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "api/empty.yaml", "");
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  prod: { tokens: !include empty.yaml }\n",
    );

    let doc = soft(tmp.path(), "api/p.yaml").unwrap();

    assert!(doc.value["auth"]["prod"][MISSING_INCLUDE_KEY].is_null());
    assert!(doc.value["auth"]["prod"]["tokens"].is_null());
    assert_eq!(doc.includes.len(), 1);
}

#[cfg(unix)]
#[test]
fn an_unreadable_include_under_a_profile_still_fails() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let locked = write(tmp.path(), "api/locked.yaml", "a: 1\n");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  prod: { tokens: !include locked.yaml }\n",
    );
    if std::fs::read(&locked).is_ok() {
        return;
    }

    let err = soft_error_of(tmp.path(), "api/p.yaml");

    assert!(
        err.contains("locked.yaml") && err.contains("cannot read"),
        "{err}"
    );
}

#[test]
fn a_missing_include_is_recorded_so_creating_the_file_reloads_the_document() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "api/p.yaml",
        "auth:\n  prod: { tokens: !include ../private/t.yaml }\n",
    );
    let recorded = tmp.path().canonicalize().unwrap().join("private/t.yaml");
    let first = soft(tmp.path(), "api/p.yaml").unwrap();

    write(tmp.path(), "private/t.yaml", "- k\n");
    let second = soft(tmp.path(), "api/p.yaml").unwrap();

    assert_ne!(first.hash, second.hash);
    assert_eq!(second.value["auth"]["prod"]["tokens"][0], str_value("k"));
    assert_eq!(first.includes, vec![recorded.clone()]);
    assert_eq!(second.includes, vec![recorded]);
}
