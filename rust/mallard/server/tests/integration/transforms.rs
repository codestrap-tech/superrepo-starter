mod deploy;
mod parallel;
mod scheduler;

use super::support::sample;
use mallard_protocol::transforms::{Schedule, Severity, SourceKind, Storage};
use mallard_server::transforms::Definition;

fn paired() -> Definition {
    let (spec, _) = mallard_transforms::validate::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../test-support/mallard/test/sample"),
    )
    .unwrap();
    let conn = duckdb::Connection::open_in_memory().unwrap();
    Definition::build(&conn, spec).unwrap()
}

async fn seed(db: &sqlx::PgPool) {
    let mut conn = db.acquire().await.unwrap();
    mallard_server::transforms::catalog::save(&mut conn, &paired(), None, "fixture")
        .await
        .unwrap();
    let copy = serde_json::json!({
        "schema":"main",
        "target":{"to":"glue","database":"sandbox","tables":["sample_calls","receipts"]},
        "keys":{"sample_calls":["source_uri"],"receipts":["uri"]}
    });
    sqlx::query("INSERT INTO transform_copies(id,config,members) VALUES('test/sample:glue:sandbox',$1,ARRAY['test/sample'])")
        .bind(copy).execute(&mut *conn).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn severity_applies_per_batch() {
    use mallard_server::{
        load::execute,
        transforms::{
            catalog,
            copies::{CopyGroup, CopyTarget},
        },
    };
    let Some(app) = test_loader().await else {
        return;
    };
    let db = &app.db;
    let mut conn = db.acquire().await.unwrap();
    let mut def = paired();
    def.spec.source.as_mut().unwrap().batch_files = 1;
    def.spec.checks.push(mallard_protocol::transforms::Check {
        name: "review".into(),
        sql: "SELECT id FROM sample_calls".into(),
        severity: Severity::Warn,
    });
    for version in 1..=2 {
        if version == 2 {
            def.spec.checks[0].severity = Severity::Warn;
        }
        catalog::save(
            &mut conn,
            &def,
            (version > 1).then_some(version - 1),
            "fixture",
        )
        .await
        .unwrap();
        let run=sqlx::query_scalar("INSERT INTO transform_runs(transform,version,state,trigger,requested_by) VALUES($1,$2,'running','manual','fixture') RETURNING id")
        .bind(def.id()).bind(version).fetch_one(db).await.unwrap();
        let result = execute::execute(&app, run, &def).await;
        if version == 1 {
            assert!(result.unwrap_err().to_string().contains("batch 1"));
            let progress: (i64, bool, bool) = sqlx::query_as(
                "SELECT r.files_loaded,r.warning,t.warning FROM transform_runs r
                 JOIN transforms t ON t.id=r.transform WHERE r.id=$1",
            )
            .bind(run)
            .fetch_one(db)
            .await
            .unwrap();
            assert_eq!(progress, (1, true, true));
            assert!(execute::recover(&app, run).await.unwrap().is_none());
            def.spec.checks.pop();
        } else {
            let out = result.unwrap();
            assert!(out.warning && out.snapshot.is_some());
            assert_eq!(out.files, Some(1));
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM transform_files")
                .fetch_one(db)
                .await
                .unwrap(),
            version
        );
        assert_eq!(
            app.lake
                .connection()
                .unwrap()
                .query_row("SELECT count(*) FROM lake.main.sample_calls", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            version
        );
        let receipts: i64 = app
            .lake
            .connection()
            .unwrap()
            .query_row("SELECT count(*) FROM lake.main.receipts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(receipts, version);
        sqlx::query("UPDATE transform_runs SET state=$2 WHERE id=$1")
            .bind(run)
            .bind(if version == 1 { "failed" } else { "succeeded" })
            .execute(db)
            .await
            .unwrap();
    }
    let first: i64 = sqlx::query_scalar("SELECT min(snapshot_id) FROM transform_files")
        .fetch_one(db)
        .await
        .unwrap();
    let table = "sample_calls".to_owned();
    let group = CopyGroup {
        schema: "main".into(),
        target: CopyTarget::Glue {
            database: "example".into(),
            tables: vec![table.clone()],
        },
        keys: [(table, vec!["id".into()])].into(),
        location: None,
    };
    let pinned = group.at_snapshot(&app.config, first).unwrap();
    let count: i64 = pinned
        .query_row("SELECT count(*) FROM lake.main.sample_calls", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
}

async fn test_loader() -> Option<mallard_server::load::Loader> {
    use super::support::{Lake, WRITER_PASSWORD};
    use mallard_server::{config::Config, load::Loader, store};
    if std::env::var_os("MALLARD_BATCH_TEST").is_none() {
        let lake = Lake::empty().await;
        let source = tempfile::tempdir().unwrap();
        std::fs::create_dir(source.path().join("files")).unwrap();
        for name in ["one", "two"] {
            std::fs::write(
                source.path().join(format!("files/{name}")),
                r#"{"id":"one","model":"m"}"#,
            )
            .unwrap();
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env_clear()
            .env("MALLARD_BATCH_TEST", "1")
            .env("HOME", std::env::var("HOME").unwrap())
            .env("TZ", "UTC")
            .env(
                "MALLARD_DATABASE_URL",
                lake.postgres.url("lake_writer", WRITER_PASSWORD),
            )
            .env("MALLARD_CATALOG", lake.postgres.catalog("lake_writer"))
            .env("PGPASSWORD", WRITER_PASSWORD)
            .env("MALLARD_DATA_PATH", lake.data_path())
            .env("MALLARD_LOCAL_SAMPLE_BUCKET", "sample")
            .env("MALLARD_LOCAL_SAMPLE_PATH", source.path())
            .status()
            .unwrap();
        assert!(status.success());
        return None;
    }
    let config = Config::from_env().unwrap();
    let db = store::connect(&config.database_url).await.unwrap();
    let app = Loader::open(config, db).unwrap();
    Some(app)
}

#[tokio::test(flavor = "multi_thread")]
async fn either_input_triggers_and_failure_blocks_descendants_until_recovery() {
    use mallard_protocol::transforms::CreateTransform;
    use mallard_server::{
        load::{execute, scheduler, trigger},
        transforms::{Definition, catalog},
    };
    let Some(app) = test_loader().await else {
        return;
    };
    let conn = app.lake.connection().unwrap();
    conn.execute_batch("CREATE TABLE a AS SELECT 1 AS id; CREATE TABLE b AS SELECT 1 AS id;")
        .unwrap();
    let mut pg = app.db.acquire().await.unwrap();
    for (name, select) in [
        ("joined", "SELECT * FROM a JOIN b USING(id)"),
        ("detail", "SELECT * FROM mirror"),
    ] {
        let spec = CreateTransform {
            project: "test".into(),
            name: name.into(),
            lake_schema: "main".into(),
            sql: if name == "joined" {
                format!(
                    "CREATE OR REPLACE TABLE joined AS {select}; CREATE OR REPLACE TABLE mirror AS SELECT * FROM joined"
                )
            } else {
                format!("CREATE OR REPLACE TABLE {name} AS {select}")
            },
            source: None,
            checks: vec![],
            schedule: Schedule::After,
        };
        let def = Definition::build(&conn, spec).unwrap();
        catalog::save(&mut pg, &def, None, "test").await.unwrap();
    }
    for name in ["test/joined", "test/detail"] {
        let claim = trigger::claim(&app).await.unwrap().unwrap();
        assert_eq!(claim.definition.id(), name);
        let outcome = execute::execute(&app, claim.id, &claim.definition)
            .await
            .unwrap();
        scheduler::finish(&app, claim, Ok(outcome)).await.unwrap();
    }
    assert!(trigger::claim(&app).await.unwrap().is_none());
    conn.execute_batch("INSERT INTO a VALUES(2)").unwrap();
    let claim = trigger::claim(&app).await.unwrap().unwrap();
    assert_eq!(claim.definition.id(), "test/joined");
    scheduler::finish(&app, claim, Err(anyhow::anyhow!("bad data")))
        .await
        .unwrap();
    assert!(trigger::claim(&app).await.unwrap().is_none());
    assert!(
        trigger::blocked(&app)
            .await
            .unwrap()
            .contains("test/detail")
    );
    conn.execute_batch("INSERT INTO b VALUES(2)").unwrap();
    let claim = trigger::claim(&app).await.unwrap().unwrap();
    let outcome = execute::execute(&app, claim.id, &claim.definition)
        .await
        .unwrap();
    scheduler::finish(&app, claim, Ok(outcome)).await.unwrap();
    assert!(trigger::blocked(&app).await.unwrap().is_empty());
    assert_eq!(
        trigger::claim(&app).await.unwrap().unwrap().definition.id(),
        "test/detail"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn severity_edit_and_run_use_the_saved_version() {
    use super::support::{LOGIN, Lake, QueryProcess};
    use mallard_protocol::transforms::{Run, Transform};
    use serde_json::json;
    let lake = Lake::empty().await;
    lake.writer()
        .execute_batch("CREATE TABLE lake.main.daily AS SELECT * FROM range(120)")
        .unwrap();
    let query = QueryProcess::start_with(&lake, &[("MALLARD_ADMINS", LOGIN)]).await;
    let url = format!("{}/transforms", query.http);
    let request = |req: reqwest::RequestBuilder| req.header("Tailscale-User-Login", LOGIN);
    let def=request(query.client.post(&url)).json(&json!({
        "project":"demo","name":"daily","lakeSchema":"main","sql":"CREATE OR REPLACE TABLE daily AS SELECT * FROM range(120); CREATE OR REPLACE TABLE counters AS SELECT count(*) AS n FROM daily",
        "schedule":{"mode":"manual"},"checks":[{"name":"count","severity":"error","sql":"SELECT 1 FROM daily"}]
    })).send().await.unwrap();
    assert_eq!(def.status(), 201, "{}", def.text().await.unwrap());
    let url = format!("{url}/demo/daily");
    let update = || {
        request(query.client.put(format!("{url}/checks/count/severity")))
            .json(&json!({"version":1,"severity":"warn"}))
    };
    let saved: Transform = update()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved.summary.outputs, ["main.counters", "main.daily"]);
    assert_eq!(saved.checks[0].severity, Severity::Warn);
    assert_eq!(update().send().await.unwrap().status(), 409);
    let queued = || request(query.client.post(format!("{url}/runs")));
    let run: Run = queued()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(run.version, saved.summary.version);
    assert_eq!(
        queued()
            .send()
            .await
            .unwrap()
            .json::<Run>()
            .await
            .unwrap()
            .id,
        run.id
    );
    let read = |path: &str| {
        query.client.get(path).header(
            "Tailscale-App-Capabilities",
            r#"{"codestrap.me/cap/mallard":[{"caller":"fixture","scopes":["query"]}]}"#,
        )
    };
    for path in [format!("{url}/runs"), format!("{url}/runs/{}", run.id)] {
        assert_eq!(read(&path).send().await.unwrap().status(), 403);
    }
    let visible: Transform = read(&url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(visible.summary.active_run.is_none());
    let preview: mallard_protocol::SqlResponse =
        request(query.client.get(format!("{url}/preview?output=main.daily")))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(preview.rows.len(), 100);
}

#[tokio::test(flavor = "multi_thread")]
async fn scheduled_and_manual_runs_reach_the_lake() {
    use super::support::{LOGIN, Lake, LoaderProcess, QueryProcess};
    use mallard_protocol::transforms::{Graph, Run, RunDetail, RunState};
    use std::time::Duration;
    let lake = Lake::empty().await;
    seed(&lake.db).await;
    sqlx::query("UPDATE transform_versions SET definition = definition #- '{spec,source,kind}' #- '{spec,source,connection}'")
        .execute(&lake.db).await.unwrap();
    sqlx::query("INSERT INTO transform_sources VALUES ('retired', 'local', 'retired', NULL)")
        .execute(&lake.db)
        .await
        .unwrap();
    let loader = LoaderProcess::start(&lake, &sample());
    tokio::time::timeout(Duration::from_secs(20), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM transform_runs WHERE state='succeeded' AND files_loaded=2)",
        )
        .fetch_one(&lake.db)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let api = QueryProcess::start(&lake).await;
    lake.set_read_only(false);
    let graph: Graph = api
        .client
        .get(format!("{}/transforms", api.http))
        .header("Tailscale-User-Login", LOGIN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        graph.transforms[0].outputs,
        ["main.receipts", "main.sample_calls"]
    );
    let source = graph.transforms[0].source.as_ref().unwrap();
    assert_eq!(source.kind, SourceKind::Local);
    assert_eq!(source.connection, "sample");
    assert!(source.account_id.is_none());
    let buckets: Vec<String> = sqlx::query_scalar("SELECT bucket FROM transform_sources")
        .fetch_all(&lake.db)
        .await
        .unwrap();
    assert_eq!(buckets, ["sample"]);
    assert_eq!(source.bucket, "sample");
    assert_eq!(source.prefixes, ["files/"]);
    assert_eq!(graph.copies.len(), 1);
    assert_eq!(
        graph.copies[0].destination,
        Storage::Glue {
            database: "sandbox".into()
        }
    );
    assert_eq!(
        graph.copies[0].tables,
        ["main.sample_calls", "main.receipts"]
    );
    let path = format!("{}/transforms/test/sample", api.http);
    let run: Run = api
        .client
        .post(format!("{path}/runs"))
        .header("Tailscale-User-Login", LOGIN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let detail: RunDetail = api
                .client
                .get(format!("{path}/runs/{}", run.id))
                .header("Tailscale-User-Login", LOGIN)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            if detail.run.finished_at.is_some() {
                assert_eq!(
                    detail.run.state,
                    RunState::Succeeded,
                    "{:?}",
                    detail.run.error
                );
                assert_eq!(detail.run.files_loaded, Some(0));
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let preview: mallard_protocol::SqlResponse = api
        .client
        .get(format!("{path}/preview?output=main.receipts"))
        .header("Tailscale-User-Login", LOGIN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(preview.rows.len(), 3);
    assert!(
        super::support::scrape(&loader.metrics)
            .await
            .contains("mallard_transform_runs_total")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn graph_omits_hidden_copy_tables_and_empty_targets() {
    use super::support::{Lake, QueryProcess};
    use mallard_protocol::transforms::{CreateTransform, Graph};
    use mallard_server::transforms::{Definition, catalog};
    use serde_json::json;

    let lake = Lake::empty().await;
    let mut conn = lake.db.acquire().await.unwrap();
    let db = lake.writer();
    for (name, input) in [
        ("orders", "batch_files"),
        ("addresses", "private.customers"),
    ] {
        let definition = Definition::build(
            &db,
            CreateTransform {
                project: "shop".into(),
                name: name.into(),
                lake_schema: "main".into(),
                sql: format!("CREATE OR REPLACE TABLE {name} AS SELECT * FROM {input}"),
                source: (name == "orders").then(|| mallard_protocol::transforms::Source {
                    kind: SourceKind::R2,
                    connection: "shop".into(),
                    account_id: Some("0".repeat(32)),
                    bucket: "shop-import".into(),
                    prefixes: vec!["orders/".into()],
                    lookback_days: 3,
                    batch_files: 10,
                }),
                checks: vec![],
                schedule: Schedule::Manual,
            },
        )
        .unwrap();
        catalog::save(&mut conn, &definition, None, "fixture")
            .await
            .unwrap();
    }
    for (namespace, tables, members) in [
        (
            "reports",
            vec!["orders", "addresses"],
            vec!["shop/orders", "shop/addresses"],
        ),
        ("shipping", vec!["addresses"], vec!["shop/addresses"]),
    ] {
        let config = json!({"schema":"main", "keys":{}, "target":{
            "to":"basin", "target":"east", "namespace":namespace, "tables":tables
        }});
        sqlx::query("INSERT INTO transform_copies(id,config,members) VALUES($1,$2,$3)")
            .bind(format!("basin:east:{namespace}"))
            .bind(config)
            .bind(members)
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    let api = QueryProcess::start(&lake).await;
    let grant = json!({"codestrap.me/cap/mallard":[{"caller":"fixture","scopes":["query"],"denySchemas":["private"]}]});
    let read = || async {
        api.client
            .get(format!("{}/transforms", api.http))
            .header("Tailscale-App-Capabilities", grant.to_string())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Graph>()
            .await
            .unwrap()
    };
    let graph = read().await;
    assert_eq!(graph.transforms.len(), 1);
    assert_eq!(
        graph.transforms[0].source.as_ref().unwrap().bucket,
        "shop-import"
    );
    assert_eq!(graph.copies.len(), 1);
    assert_eq!(
        graph.transforms[0].source.as_ref().unwrap().kind,
        SourceKind::R2
    );
    assert_eq!(
        graph.copies[0].destination,
        Storage::R2DataCatalog {
            target: Some("east".into()),
            namespace: "reports".into()
        }
    );
    assert_eq!(graph.copies[0].tables, ["main.orders"]);
}
