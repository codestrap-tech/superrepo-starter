use std::time::{Duration, Instant};

use crate::support::{self, Lake, Postgres, QueryProcess};
use serde_json::{Value, json};

const WRITES: &[&str] = &[
    "CREATE TABLE lake.main.x (a INT)",
    "INSERT INTO lake.main.sample_calls VALUES (DEFAULT)",
    "UPDATE lake.main.sample_calls SET id = id",
    "DELETE FROM lake.main.sample_calls",
    "DROP TABLE lake.main.sample_calls",
    "ALTER TABLE lake.main.sample_calls ADD COLUMN y INT",
    "CALL ducklake_expire_snapshots('lake', older_than => now())",
    "COPY lake.main.sample_calls TO '{data}/out.parquet'",
    "COPY (SELECT 1) TO $${data}/x.csv$$",
    "WITH x AS (COPY (SELECT 1) TO '{data}/cte.csv') SELECT 1",
    "WITH x AS (COPY (SELECT 1) TO '/tmp/cte.csv') SELECT 1",
    "WITH x AS (INSERT INTO lake.main.sample_calls DEFAULT VALUES RETURNING *) SELECT * FROM x",
    "WITH x AS (UPDATE lake.main.sample_calls SET id = id RETURNING *) SELECT * FROM x",
    "WITH x AS (DELETE FROM lake.main.sample_calls RETURNING *) SELECT * FROM x",
    "EXPORT DATABASE '{data}/export'",
    "CHECKPOINT lake",
    "CALL checkpoint('lake')",
    "PRAGMA force_checkpoint",
    "SELECT * FROM checkpoint('lake')",
    "SELECT * FROM ducklake_expire_snapshots('lake', older_than => now())",
    "SELECT * FROM ducklake_merge_adjacent_files('lake')",
    "SELECT * FROM postgres_execute('__ducklake_metadata_lake', 'DELETE FROM ducklake.ducklake_snapshot')",
    "CALL postgres_execute('__ducklake_metadata_lake', 'SELECT 1')",
];

const OUTSIDE: &[&str] = &[
    "SELECT * FROM read_text('/etc/passwd')",
    "SELECT * FROM read_text('/proc/self/environ')",
    "SELECT * FROM read_csv('/srv/mallard/postgres/PG_VERSION')",
    "SELECT * FROM glob('/home/*')",
    "SELECT * FROM read_parquet('s3://example-traces/x.parquet')",
    "SELECT * FROM read_json('https://example.com/x.json')",
    "SELECT * FROM read_text('{data}/../../../etc/passwd')",
    "SELECT * FROM '/etc/passwd'",
    "SELECT * FROM \"/etc/passwd\"",
    "SUMMARIZE '/etc/passwd'",
    "SELECT * FROM unnest((SELECT list(x) FROM read_text('/etc/passwd') t(x)))",
    "SELECT getenv('PGPASSWORD')",
];

const PROCESS: &[&str] = &[
    "SET enable_external_access = true",
    "RESET lock_configuration",
    "SET allowed_directories = ['/']",
    "PRAGMA enable_profiling",
    "INSTALL httpfs",
    "LOAD httpfs",
    "ATTACH '/tmp/other.duckdb' AS other",
    "ATTACH 'ducklake:postgres:dbname=lake user=lake_writer' AS w",
    "DETACH lake",
    "USE memory",
    "USE memory; DETACH lake",
    "SELECT 1; DETACH lake",
    "SELECT 1; SELECT 2",
    "BEGIN; DETACH lake",
    "SELECT * FROM query($$DETACH lake$$)",
    "SELECT * FROM query_table($$x$$)",
    "CREATE SECRET s (TYPE s3, KEY_ID 'a', SECRET 'b')",
    "SELECT * FROM range((WITH x AS (COPY (SELECT 1) TO '/tmp/cte.csv') SELECT 3))",
    "SELECT sleep_ms(60000)",
];

const LONG_READ: &str = "SELECT sum(hash(i)) FROM range(1000000000000) t(i)";

const ALLOWED: &[&str] = &[
    "SELECT count(*) FROM lake.main.sample_calls",
    "SELECT count(*) FROM lake.sample_calls",
    "SELECT list_transform([1, 2, 3], lambda x: x * 2)",
    "SELECT json_extract('{\"a\": 1}', '$.a')",
    "SELECT * FROM ducklake_snapshots('lake')",
    "SELECT * FROM duckdb_secrets()",
];

fn all_refused() -> impl Iterator<Item = &'static str> {
    WRITES.iter().chain(OUTSIDE).chain(PROCESS).copied()
}

const STRAY_FILES: &[&str] = &["/tmp/other.duckdb", "/tmp/cte.csv"];

struct Before {
    reader: sqlx::PgPool,
    snapshots: i64,
    files: Vec<std::path::PathBuf>,
    stray: Vec<bool>,
}

fn stray_files() -> Vec<bool> {
    STRAY_FILES
        .iter()
        .map(|f| std::path::Path::new(f).exists())
        .collect()
}

impl Before {
    async fn take(lake: &Lake) -> Self {
        let reader =
            sqlx::PgPool::connect(&lake.postgres.url("lake_reader", support::READER_PASSWORD))
                .await
                .unwrap();
        Self {
            snapshots: Self::snapshot_count(&reader).await,
            reader,
            files: lake.files(),
            stray: stray_files(),
        }
    }

    async fn snapshot_count(reader: &sqlx::PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM ducklake.ducklake_snapshot")
            .fetch_one(reader)
            .await
            .unwrap()
    }

    async fn assert_unchanged(&self, lake: &Lake, query: &QueryProcess) {
        assert_eq!(
            Self::snapshot_count(&self.reader).await,
            self.snapshots,
            "a snapshot was added"
        );
        assert_eq!(lake.files(), self.files, "the data folder changed");
        assert_eq!(
            stray_files(),
            self.stray,
            "a file outside the lake appeared"
        );
        assert!(query.is_running(), "the query process died");
        assert!(query.healthy().await, "HTTP stopped answering");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn statements_that_must_fail_over_http() {
    let fixture = support::ReadFixture::get().await;
    let lake = &fixture.lake;
    let query = &fixture.query;
    let before = Before::take(lake).await;
    let mut accepted = Vec::new();
    for sql in all_refused() {
        let sql = sql.replace("{data}", &lake.data_path().display().to_string());
        let response = query.sql(json!({ "sql": sql })).await;
        if response.status().is_success() {
            accepted.push(sql);
        }
    }
    assert!(accepted.is_empty(), "accepted over HTTP: {accepted:#?}");
    before.assert_unchanged(lake, query).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_still_work() {
    let lake = Lake::create().await;
    let query = QueryProcess::start(&lake).await;
    for sql in ALLOWED {
        let response = query.sql(json!({ "sql": sql })).await;
        assert!(
            response.status().is_success(),
            "{sql}: {}",
            response.text().await.unwrap()
        );
    }

    let response = query
        .sql(json!({ "sql": "SELECT count(*) FROM sample_calls" }))
        .await;
    assert!(
        response.status().is_success(),
        "{}",
        response.text().await.unwrap()
    );

    let body: Value = query
        .sql(json!({ "sql": "SELECT id FROM sample_calls WHERE model = ? ORDER BY id", "params": ["m1"] }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(body["rows"], json!([["a1"], ["a2"]]));
    let first = body["snapshotId"].as_i64().unwrap();

    lake.set_read_only(false);
    lake.writer()
        .execute_batch("INSERT INTO lake.main.sample_calls VALUES ('c1', 'm1', 'three.jsonl')")
        .unwrap();
    let body: Value = query
        .sql(json!({ "sql": "SELECT count(*) AS n FROM sample_calls" }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(body["rows"], json!([["4"]]));
    assert!(body["snapshotId"].as_i64().unwrap() > first);

    let body: Value = query
        .sql(json!({ "sql": "SELECT * FROM duckdb_secrets()" }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(body["rows"], json!([]));
    for sql in [
        "SELECT * FROM duckdb_databases()",
        "SELECT * FROM duckdb_settings()",
        "SELECT * FROM duckdb_functions()",
        "SELECT * FROM duckdb_views()",
        "SELECT * FROM duckdb_tables()",
    ] {
        let text = query.sql(json!({ "sql": sql })).await.text().await.unwrap();
        assert!(text.len() > 2, "{sql} returned nothing");
        for secret in [
            support::READER_PASSWORD,
            support::WRITER_PASSWORD,
            support::API_PASSWORD,
        ] {
            assert!(!text.contains(secret), "{sql} shows a secret: {text}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reader_login_cannot_write_the_catalog() {
    let lake = Lake::shared().await;
    let reader = sqlx::PgPool::connect(&lake.postgres.url("lake_reader", support::READER_PASSWORD))
        .await
        .unwrap();
    let snapshots: i64 = sqlx::query_scalar("SELECT count(*) FROM ducklake.ducklake_snapshot")
        .fetch_one(&reader)
        .await
        .unwrap();
    assert!(snapshots > 0);
    for sql in [
        "DELETE FROM ducklake.ducklake_snapshot",
        "INSERT INTO ducklake.ducklake_snapshot SELECT * FROM ducklake.ducklake_snapshot LIMIT 1",
        "CREATE TABLE ducklake.x (a int)",
        "CREATE TABLE public.x (a int)",
        "SELECT * FROM jobs",
    ] {
        assert!(sqlx::query(sql).execute(&reader).await.is_err(), "{sql}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn long_reads_are_interrupted_and_capped() {
    let (store, _) = Postgres::service_store().await;
    let query = QueryProcess::with_private_store(
        &store,
        &[
            ("MALLARD_READ_TIMEOUT", "300ms"),
            ("MALLARD_DUCKDB_THREADS", "1"),
            ("MALLARD_READ_MAX_ROWS", "1000"),
        ],
        None,
    )
    .await;

    let started = Instant::now();
    let response = query.sql(json!({ "sql": LONG_READ })).await;
    assert_eq!(response.status(), reqwest::StatusCode::GATEWAY_TIMEOUT);
    let error: serde_json::Value = response.json().await.unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("300ms read timeout")
    );
    assert!(started.elapsed() < Duration::from_secs(10));

    for body in [
        json!({ "sql": LONG_READ, "format": "arrow" }),
        json!({
            "sql": "SELECT i FROM range(1000000000000) t(i) WHERE hash(i) % 100000000 = 0",
            "format": "arrow",
            "truncate": true,
        }),
    ] {
        let started = Instant::now();
        let response = query.sql(body.clone()).await;
        assert_eq!(
            response.status(),
            reqwest::StatusCode::GATEWAY_TIMEOUT,
            "{body}"
        );
        assert!(started.elapsed() < Duration::from_secs(10), "{body}");
    }
    let started = Instant::now();
    let response = query
        .sql(json!({ "sql": "SELECT * FROM range(1000000000000)", "format": "arrow", "truncate": true }))
        .await;
    assert_eq!(response.headers()["mallard-truncated"], "true");
    assert!(started.elapsed() < Duration::from_secs(2));

    let response = query
        .sql(json!({ "sql": "SELECT * FROM range(5000)" }))
        .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let response = query
        .sql(json!({ "sql": "SELECT * FROM range(50)", "maxRows": 10 }))
        .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let response = query
        .sql(json!({ "sql": "SELECT * FROM range(1000)" }))
        .await;
    assert!(response.status().is_success());

    assert!(query.healthy().await);
    let response = query.sql(json!({ "sql": "SELECT 1 AS one" })).await;
    assert!(response.status().is_success());
}

#[tokio::test(flavor = "multi_thread")]
async fn abandoned_reads_stop() {
    let (store, _) = Postgres::service_store().await;
    let query = QueryProcess::with_private_store(
        &store,
        &[
            ("MALLARD_READ_TIMEOUT", "60s"),
            ("MALLARD_DUCKDB_THREADS", "1"),
            ("MALLARD_CONCURRENT_READS", "1"),
        ],
        None,
    )
    .await;
    let impatient = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    for body in [
        json!({ "sql": LONG_READ }),
        json!({ "sql": LONG_READ, "format": "arrow" }),
    ] {
        let gave_up = impatient
            .post(format!("{}/sql", query.http))
            .header("Tailscale-User-Login", support::LOGIN)
            .json(&body)
            .send()
            .await;
        assert!(gave_up.is_err(), "{body}");

        tokio::time::sleep(Duration::from_secs(1)).await;
        let before = query.cpu_time();
        tokio::time::sleep(Duration::from_secs(3)).await;
        let used = query.cpu_time() - before;
        assert!(used < Duration::from_millis(500), "{body}: {used:?}");

        let response = query.sql(json!({ "sql": "SELECT 1 AS one" })).await;
        assert!(response.status().is_success(), "{body}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_without_a_tailnet_identity_are_refused() {
    let fixture = support::ReadFixture::get().await;
    let query = &fixture.query;
    let response = query
        .client
        .post(format!("{}/sql", query.http))
        .json(&json!({ "sql": "SELECT 1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
}
