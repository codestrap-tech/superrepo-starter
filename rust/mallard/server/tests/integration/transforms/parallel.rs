use super::{Schedule, test_loader};
use mallard_protocol::transforms::{CreateTransform, Source, Trigger};
use mallard_server::{
    load::{scheduler, trigger},
    transforms::{Definition, catalog, queue},
};
use std::time::Duration;

fn definition(conn: &duckdb::Connection, name: &str, select: &str) -> Definition {
    Definition::build(
        conn,
        CreateTransform {
            project: "test".into(),
            name: name.into(),
            lake_schema: "main".into(),
            sql: format!("CREATE OR REPLACE TABLE {name} AS {select}"),
            source: select.contains("batch_files").then(|| Source {
                kind: mallard_protocol::transforms::SourceKind::Local,
                connection: "sample".into(),
                account_id: None,
                bucket: "sample".into(),
                prefixes: vec!["files/".into()],
                lookback_days: 1,
                batch_files: 1,
            }),
            checks: vec![],
            schedule: Schedule::Manual,
        },
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn independent_writers_overlap_within_the_limit_and_readers_wait() {
    let Some(app) = test_loader().await else {
        return;
    };
    let app = std::sync::Arc::new(app);
    let db = &app.db;
    let conn = app.lake.connection().unwrap();
    conn.execute_batch("CREATE TABLE raw AS SELECT 0 AS n")
        .unwrap();
    let mut pg = db.acquire().await.unwrap();
    for (name, select) in [
        ("raw", "SELECT count(*)::INT AS n FROM batch_files"),
        ("derived", "SELECT n FROM raw"),
        ("other", "SELECT count(*)::INT AS n FROM batch_files"),
        ("extra", "SELECT 3 AS n"),
    ] {
        let def = definition(&conn, name, select);
        catalog::save(&mut pg, &def, None, "test").await.unwrap();
        queue::enqueue(&mut pg, &def.id(), Trigger::Manual, "test", &[])
            .await
            .unwrap();
    }
    let mut barrier = db.begin().await.unwrap();
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout = '15s'")
        .execute(&mut *barrier)
        .await
        .unwrap();
    sqlx::query("LOCK TABLE transform_pending IN SHARE MODE")
        .execute(&mut *barrier)
        .await
        .unwrap();
    let observe = tokio::spawn(async move {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks WHERE relation='transform_pending'::regclass
                 AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
                 AND mode='RowExclusiveLock' AND NOT granted",
            )
            .fetch_one(&mut *pg)
            .await
            .unwrap();
            if waiting >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let running: Vec<String> = sqlx::query_scalar(
            "SELECT transform FROM transform_runs WHERE state='running' ORDER BY transform",
        )
        .fetch_all(&mut *pg)
        .await
        .unwrap();
        assert_eq!(running, ["test/other", "test/raw"]);
        barrier.commit().await.unwrap();
        while sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM transform_runs WHERE finished_at IS NULL)",
        )
        .fetch_one(&mut *pg)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    tokio::select! {
        result = scheduler::run(app.clone()) => panic!("loader stopped: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(12), observe) => result.expect("two independent writers must reach commit together").unwrap(),
    }
    let failed: Vec<String> = sqlx::query_scalar(
        "SELECT coalesce(error,state) FROM transform_runs WHERE state<>'succeeded'",
    )
    .fetch_all(db)
    .await
    .unwrap();
    assert!(failed.is_empty(), "{failed:?}");
    let ordered: bool = sqlx::query_scalar(
        "SELECT writer.finished_at <= reader.started_at AND
            (SELECT count(DISTINCT snapshot_id) FROM transform_files)=4
         FROM transform_runs writer, transform_runs reader
         WHERE writer.transform='test/raw' AND reader.transform='test/derived'",
    )
    .fetch_one(db)
    .await
    .unwrap();
    assert!(ordered);
    assert_eq!(
        conn.query_row("SELECT n FROM derived", [], |r| r.get::<_, i32>(0))
            .unwrap(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn editing_an_active_reader_does_not_release_its_ancestors() {
    let Some(app) = test_loader().await else {
        return;
    };
    let conn = app.lake.connection().unwrap();
    conn.execute_batch(
        "CREATE TABLE raw AS SELECT 1 AS n; CREATE TABLE middle AS SELECT * FROM raw",
    )
    .unwrap();
    let mut pg = app.db.acquire().await.unwrap();
    for (name, select) in [
        ("raw", "SELECT 2 AS n"),
        ("middle", "SELECT * FROM raw"),
        ("leaf", "SELECT * FROM middle"),
    ] {
        catalog::save(&mut pg, &definition(&conn, name, select), None, "test")
            .await
            .unwrap();
    }
    queue::enqueue(&mut pg, "test/leaf", Trigger::Manual, "test", &[])
        .await
        .unwrap();
    let leaf = trigger::claim(&app).await.unwrap().unwrap();
    catalog::save(
        &mut pg,
        &definition(&conn, "leaf", "SELECT 0 AS n"),
        Some(1),
        "test",
    )
    .await
    .unwrap();
    queue::enqueue(&mut pg, "test/raw", Trigger::Manual, "test", &[])
        .await
        .unwrap();
    queue::enqueue(&mut pg, "test/leaf", Trigger::Edit, "test", &[])
        .await
        .unwrap();
    assert!(trigger::claim(&app).await.unwrap().is_none());
    scheduler::finish(&app, leaf, Ok(Default::default()))
        .await
        .unwrap();
    assert_eq!(
        trigger::claim(&app).await.unwrap().unwrap().definition.id(),
        "test/raw"
    );
    assert_eq!(
        trigger::claim(&app).await.unwrap().unwrap().definition.id(),
        "test/leaf"
    );
}
