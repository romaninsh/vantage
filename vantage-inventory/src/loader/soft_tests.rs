//! `load_document_soft`: a missing `!include` under a kind's soft key marks
//! that profile instead of failing the file.

use std::path::{Path, PathBuf};

use super::{load_document, load_document_soft};
use crate::Document;
use crate::include::MISSING_INCLUDE_KEY;

fn write(dir: &Path, rel: &str, text: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

fn error_of(root: &Path, rel: &str) -> String {
    format!("{:#}", load_document(&root.join(rel), root).unwrap_err())
}

fn str_value(s: &str) -> serde_yaml_ng::Value {
    serde_yaml_ng::Value::String(s.into())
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
