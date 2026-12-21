use serde_json::json;
use std::{fs, path::Path, process::Command};

fn write(root: &Path, file: &str, contents: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn run(root: &Path, args: &[&str], ok: bool) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_mallard"))
        .env_clear()
        .env("MALLARD_LOCAL_INPUT_BUCKET", "example")
        .env("MALLARD_LOCAL_INPUT_PATH", root)
        .current_dir(root)
        .arg("validate")
        .args(args)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.status.success(), ok, "{text}");
    text
}

fn load(root: &Path) -> serde_json::Value {
    let spec = json!({"lakeSchema":"demo","source":{"kind":"local","connection":"input","bucket":"example","prefixes":["observations/"],"lookbackDays":1,"batchFiles":1},"checks":[{"name":"keys","severity":"error"}],"schedule":{"mode":"manual"}});
    write(root, "mallard/demo/load/transform.json", &spec.to_string());
    write(
        root,
        "mallard/demo/load/transform.sql",
        "create or replace table birds as select id from read_json_auto(getvariable('batch_paths'));",
    );
    write(
        root,
        "mallard/demo/load/checks/keys.sql",
        "select id from birds group by id having count(*) > 1",
    );
    write(root, "mallard/demo/load/samples/a.jsonl", "{\"id\":1}\n");
    spec
}

#[test]
fn orders_dependencies_replays_and_checks_live_access_only_on_request() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    load(root);
    write(
        root,
        "mallard/demo/count/transform.json",
        r#"{"lakeSchema":"demo","checks":[{"name":"total","severity":"error"}],"schedule":{"mode":"after"}}"#,
    );
    write(
        root,
        "mallard/demo/count/transform.sql",
        "create or replace table totals as select count(*) as n from birds;",
    );
    write(
        root,
        "mallard/demo/count/checks/total.sql",
        "select * from totals where n <> 1",
    );
    let result = run(root, &["--repeat"], true);
    assert!(
        result.contains("demo/count pass 2") && result.contains("Live access not tested"),
        "{result}"
    );
    assert!(run(root, &["--sources"], false).contains("observations/"));
    write(
        root,
        "observations/live.jsonl",
        "this object must never run as SQL input",
    );
    assert!(run(root, &["--sources"], true).contains("listed and read"));
    write(
        root,
        "mallard/demo/load/transform.sql",
        "create table if not exists birds(id int); insert into birds select id from read_json_auto(getvariable('batch_paths'));",
    );
    let failure = run(root, &["--repeat"], false);
    assert!(
        failure.contains("demo/load pass 2") && failure.contains("keys"),
        "{failure}"
    );
}

#[test]
fn r2_requires_an_explicit_account() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut spec = load(root);
    spec["source"]["kind"] = json!("r2");
    let file = "mallard/demo/load/transform.json";
    write(root, file, &spec.to_string());
    assert!(run(root, &[], false).contains("accountId"));
    spec["source"]["accountId"] = json!("0".repeat(32));
    write(root, file, &spec.to_string());
    run(root, &[], true);
    let failure = run(root, &["--sources"], false);
    assert!(failure.contains("local source"), "{failure}");
}

#[test]
fn rejects_unlisted_checks_missing_samples_and_unbound_columns() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    load(root);
    let path = root.join("mallard/demo/load");
    write(&path, "checks/extra.sql", "select 1");
    assert!(run(root, &[], false).contains("Unlisted"));
    fs::remove_file(path.join("checks/extra.sql")).unwrap();
    write(&path, "samples/a.jsonl", "{\"different\":1}\n");
    assert!(run(root, &[], false).contains("id"));
    fs::remove_file(path.join("samples/a.jsonl")).unwrap();
    assert!(run(root, &[], false).contains("samples/"));
}

#[test]
fn reports_sql_with_a_missing_manifest_even_when_other_transforms_validate() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    load(root);
    write(root, "mallard/demo/other/transform.sql", "select 1;");
    let failure = run(root, &[], false);
    assert!(failure.contains("other/transform.json"), "{failure}");
}

#[test]
fn nested_samples_keep_their_partition_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    load(root);
    let path = root.join("mallard/demo/load");
    fs::remove_file(path.join("samples/a.jsonl")).unwrap();
    write(
        &path,
        "samples/observations/2026/12/19/a.jsonl",
        "{\"id\":1}\n",
    );
    write(
        &path,
        "checks/keys.sql",
        "select source_uri from batch_files where not ends_with(source_uri, '/observations/2026/12/19/a.jsonl')",
    );
    run(root, &["--repeat"], true);
}

#[test]
fn installed_schema_matches_the_editor_schema() {
    let result = Command::new(env!("CARGO_BIN_EXE_mallard"))
        .env_clear()
        .arg("schema")
        .output()
        .unwrap();
    assert!(result.status.success());
    let generated: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let published: serde_json::Value =
        serde_json::from_str(include_str!("../../transform.schema.json")).unwrap();
    assert_eq!(
        generated, published,
        "Regenerate transform.schema.json with mallard schema"
    );
}
