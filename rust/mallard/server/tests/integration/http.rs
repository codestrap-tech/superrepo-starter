use crate::support::{self, Lake, QueryProcess};
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn ops_recognizes_sql_size_limits() {
    let fixture = support::ReadFixture::get().await;
    for (request, prefix) in [
        (
            json!({ "sql": "SELECT * FROM range(3)", "maxRows": 2 }),
            "the result has more than 2 rows",
        ),
        (
            json!({ "sql": "SELECT repeat('x', 250001)" }),
            "the result is larger than 250000 bytes",
        ),
    ] {
        let response = fixture.query.sql(request).await;
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
        let body: Value = response.json().await.unwrap();
        assert!(
            body["error"].as_str().unwrap().starts_with(prefix),
            "{body}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn max_rows_never_caches_part_of_a_result() {
    let fixture = support::ReadFixture::get().await;
    let query = &fixture.query;
    let read = |sql: &'static str, max_rows: u32| async move {
        let response = query.sql(json!({ "sql": sql, "maxRows": max_rows })).await;
        (response.status(), response.json::<Value>().await.unwrap())
    };

    let (status, _) = read("SELECT * FROM range(5) t(i)", 2).await;
    assert_eq!(status, reqwest::StatusCode::BAD_REQUEST);
    let (_, body) = read("SELECT * FROM range(5) t(i)", 100).await;
    assert_eq!(body["rows"].as_array().unwrap().len(), 5);
    assert_eq!(body["cached"], false, "the refused read cached nothing");

    let (_, small) = read("SELECT * FROM range(3) t(i)", 10).await;
    let (_, large) = read("SELECT * FROM range(3) t(i)", 100).await;
    assert_eq!(
        (small["cached"].as_bool(), large["cached"].as_bool()),
        (Some(false), Some(true))
    );
    assert_eq!(large["rows"].as_array().unwrap().len(), 3);
    let (status, body) = read("SELECT * FROM range(3) t(i)", 2).await;
    assert_eq!(status, reqwest::StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("LIMIT 2"));
    let limited = query
        .sql(json!({"sql":"SELECT * FROM range(3) t(i)", "maxBytes":32}))
        .await;
    assert_eq!(limited.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(
        limited.json::<Value>().await.unwrap()["error"]
            .as_str()
            .unwrap()
            .starts_with("the result is larger than 32 bytes")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_are_cached_per_snapshot_and_logged() {
    let lake = Lake::create().await;
    let query = QueryProcess::start(&lake).await;
    let read = || async {
        let body: Value = query
            .sql(json!({ "label": "test.count", "sql": "SELECT count(*) AS n FROM sample_calls" }))
            .await
            .json()
            .await
            .unwrap();
        body
    };
    let first = read().await;
    let second = read().await;
    assert_eq!(
        (first["cached"].as_bool(), second["cached"].as_bool()),
        (Some(false), Some(true))
    );
    assert_eq!(first["rows"], second["rows"]);
    assert_eq!(first["columns"], second["columns"]);

    lake.set_read_only(false);
    lake.writer()
        .execute_batch("INSERT INTO lake.main.sample_calls VALUES ('c1', 'm1', 'three.jsonl')")
        .unwrap();
    let third = read().await;
    assert_eq!(third["cached"], false);
    assert_eq!(third["rows"], json!([["4"]]));

    let metrics = support::scrape(&query.metrics).await;
    assert!(
        metrics.contains("mallard_reads_total{outcome=\"ok\"} 2"),
        "{metrics}"
    );
    assert!(
        metrics.contains("mallard_reads_total{outcome=\"cached\"} 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains("mallard_read_seconds_bucket{le=\"0.005\"}"),
        "{metrics}"
    );

    let db = lake.db.clone();
    let logged: Vec<(String, Option<String>, bool)> =
        sqlx::query_as("SELECT caller, label, cached FROM query_log ORDER BY at")
            .fetch_all(&db)
            .await
            .unwrap();
    let caller = format!("tailnet:{}", support::LOGIN);
    let label = Some("test.count".to_owned());
    assert_eq!(
        logged,
        vec![
            (caller.clone(), label.clone(), false),
            (caller.clone(), label.clone(), true),
            (caller, label, false)
        ]
    );

    for sql in [
        "SELECT now()::VARCHAR AS t",
        "SELECT CAST(current_timestamp AS VARCHAR) AS t",
        "SELECT random() AS r",
        "SELECT uuid()::VARCHAR AS u",
        "WITH recent AS (SELECT * FROM sample_calls WHERE today() > DATE '2000-01-01') \
         SELECT count(*) AS n FROM recent",
        "SELECT count(*) AS n FROM sample_calls USING SAMPLE 50%",
    ] {
        for _ in 0..2 {
            let body: Value = query.sql(json!({ "sql": sql })).await.json().await.unwrap();
            assert_eq!(body["cached"], false, "{sql}: {body}");
        }
    }
    let sql = "SELECT year(TIMESTAMPTZ '2024-06-01 12:00:00+00') AS y";
    let mut cached = Vec::new();
    for _ in 0..2 {
        let body: Value = query.sql(json!({ "sql": sql })).await.json().await.unwrap();
        cached.push(body["cached"].clone());
    }
    assert_eq!(cached, [false, true]);
}

fn arrow_columns(body: &[u8]) -> (Vec<(String, String)>, usize) {
    assert!(
        body.ends_with(&[0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]),
        "no end marker"
    );
    let reader = arrow_ipc::reader::StreamReader::try_new(body, None).unwrap();
    let columns = reader
        .schema()
        .fields()
        .iter()
        .map(|f| (f.name().clone(), f.data_type().to_string()))
        .collect();
    let rows = reader.map(|b| b.unwrap().num_rows()).sum();
    (columns, rows)
}

fn header(response: &reqwest::Response, name: &str) -> String {
    response.headers()[name].to_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn sql_values_and_arrow_fields_have_one_contract() {
    let fixture = support::ReadFixture::get().await;
    let cases = [
        ("TRUE", "BOOLEAN", json!(true)),
        ("(-128)::TINYINT", "TINYINT", json!(-128)),
        ("(-32768)::SMALLINT", "SMALLINT", json!(-32768)),
        ("2147483647::INTEGER", "INTEGER", json!(2147483647)),
        ("255::UTINYINT", "UTINYINT", json!(255)),
        ("65535::USMALLINT", "USMALLINT", json!(65535)),
        ("4294967295::UINTEGER", "UINTEGER", json!(4294967295u32)),
        (
            "'-9223372036854775808'::BIGINT",
            "BIGINT",
            json!("-9223372036854775808"),
        ),
        (
            "18446744073709551615::UBIGINT",
            "UBIGINT",
            json!("18446744073709551615"),
        ),
        (
            "'-170141183460469231731687303715884105728'::HUGEINT",
            "HUGEINT",
            json!("-170141183460469231731687303715884105728"),
        ),
        (
            "'340282366920938463463374607431768211455'::UHUGEINT",
            "UHUGEINT",
            json!("340282366920938463463374607431768211455"),
        ),
        ("41.2::DECIMAL(18,6)", "DECIMAL(18,6)", json!("41.200000")),
        ("0.25::FLOAT", "FLOAT", json!(0.25)),
        ("-3.5::DOUBLE", "DOUBLE", json!(-3.5)),
        ("'NaN'::FLOAT", "FLOAT", json!("NaN")),
        ("'Infinity'::DOUBLE", "DOUBLE", json!("Infinity")),
        ("'-Infinity'::FLOAT", "FLOAT", json!("-Infinity")),
        ("'hello'", "VARCHAR", json!("hello")),
        (
            "'busy'::ENUM('calm','busy')",
            "ENUM('calm', 'busy')",
            json!("busy"),
        ),
        ("DATE '2024-02-29'", "DATE", json!("2024-02-29")),
        ("DATE 'infinity'", "DATE", json!("infinity")),
        ("DATE '400000-01-01'", "DATE", json!("+400000-01-01")),
        ("TIME '24:00:00'", "TIME", json!("24:00:00")),
        ("TIMESTAMP '-infinity'", "TIMESTAMP", json!("-infinity")),
        ("TIME '12:34:56.123456'", "TIME", json!("12:34:56.123456")),
        (
            "TIME_NS '12:34:56.123456789'",
            "TIME_NS",
            json!("12:34:56.123456789"),
        ),
        (
            "TIMETZ '12:34:56.123456-05:30'",
            "TIME WITH TIME ZONE",
            json!("12:34:56.123456-05:30"),
        ),
        (
            "TIMESTAMP '2024-02-29 03:04:05.123456'",
            "TIMESTAMP",
            json!("2024-02-29T03:04:05.123456"),
        ),
        (
            "TIMESTAMP_S '2024-02-29 03:04:05'",
            "TIMESTAMP_S",
            json!("2024-02-29T03:04:05"),
        ),
        (
            "TIMESTAMP_MS '2024-02-29 03:04:05.123'",
            "TIMESTAMP_MS",
            json!("2024-02-29T03:04:05.123"),
        ),
        (
            "TIMESTAMP_NS '2024-02-29 03:04:05.123456789'",
            "TIMESTAMP_NS",
            json!("2024-02-29T03:04:05.123456789"),
        ),
        (
            "TIMESTAMPTZ '2024-02-29 03:04:05.123456+02'",
            "TIMESTAMP WITH TIME ZONE",
            json!("2024-02-29T01:04:05.123456Z"),
        ),
        (
            "'2024-02-29 03:04:05.123456789+02'::TIMESTAMPTZ_NS",
            "TIMESTAMPTZ_NS",
            json!("2024-02-29T01:04:05.123456789Z"),
        ),
        (
            r#"'{"x":[null,1,true],"n":123456789012345678901234567890}'::JSON"#,
            "JSON",
            serde_json::from_str(r#"{"x":[null,1,true],"n":123456789012345678901234567890}"#)
                .unwrap(),
        ),
        ("[7::BIGINT,NULL]", "BIGINT[]", json!(["7", null])),
        ("[1,2]::INTEGER[2]", "INTEGER[2]", json!([1, 2])),
        (
            r#"{'n':7::BIGINT,'payload':'[1,null]'::JSON}"#,
            "STRUCT(n BIGINT, payload JSON)",
            json!({"n":"7","payload":[1,null]}),
        ),
        (
            r#"map([7::BIGINT], ['{"x":true}'::JSON])"#,
            "MAP(BIGINT, JSON)",
            json!([{"key":"7","value":{"x":true}}]),
        ),
        (r#"'\x00\xff'::BLOB"#, "BLOB", json!("AP8=")),
        (
            "'a1a2a3a4-b1b2-c1c2-d1d2-d3d4d5d6d7d8'::UUID",
            "UUID",
            json!("a1a2a3a4-b1b2-c1c2-d1d2-d3d4d5d6d7d8"),
        ),
        (
            "INTERVAL '1 month 2 days'",
            "INTERVAL",
            json!("1 mons 2 days"),
        ),
        ("NULL", "NULL", Value::Null),
        (
            r#"{'NULL': [NULL], 'null label':NULL}"#,
            r#"STRUCT("NULL" NULL[], "null label" NULL)"#,
            json!({"NULL":[null],"null label":null}),
        ),
        (
            r#"'a''"NULL"'::ENUM('a''"NULL"', 'b')"#,
            r#"ENUM('a''"NULL"', 'b')"#,
            json!("a'\"NULL\""),
        ),
        (r#"'"hello"'::JSON"#, "JSON", json!("hello")),
        ("'false'::JSON", "JSON", json!(false)),
        ("'null'::JSON", "JSON", Value::Null),
        (
            "[TIMETZ '00:01:02+05:45', NULL]",
            "TIME WITH TIME ZONE[]",
            json!(["00:01:02+05:45", null]),
        ),
        (
            "['340282366920938463463374607431768211455'::UHUGEINT]",
            "UHUGEINT[]",
            json!(["340282366920938463463374607431768211455"]),
        ),
        ("NULL::VARCHAR", "VARCHAR", Value::Null),
    ];
    let select = format!(
        "SELECT {}",
        cases
            .iter()
            .map(|(expr, _, _)| format!("{expr} AS x"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let columns: Vec<_> = cases
        .iter()
        .map(|(_, ty, _)| json!({"name":"x", "type":ty}))
        .collect();
    let values: Vec<_> = cases.iter().map(|(_, _, v)| v).collect();
    let url = &fixture.query.http;
    let journey: Value = fixture
        .query
        .client
        .post(format!("{url}/journeys"))
        .header("Tailscale-User-Login", support::LOGIN)
        .json(&json!({"question":"Which types did the fixture return?"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = journey["id"].as_str().unwrap();
    for empty in [false, true] {
        let sql = if empty {
            format!("{select} WHERE false")
        } else {
            select.clone()
        };
        let response = fixture.query.sql(json!({"sql":sql, "journeyId":id})).await;
        let status = response.status();
        let result: Value = response.json().await.unwrap();
        assert!(status.is_success(), "{result}");
        assert_eq!(result["columns"], json!(columns));
        assert_eq!(
            result["rows"],
            if empty { json!([]) } else { json!([values]) }
        );
        assert_eq!(result["truncated"], false);
        let stream = fixture
            .query
            .sql(json!({"sql":sql,"format":"arrow","journeyId":id}))
            .await
            .bytes()
            .await
            .unwrap();
        let reader = arrow_ipc::reader::StreamReader::try_new(stream.as_ref(), None).unwrap();
        let arrow: Vec<_> = reader
            .schema()
            .fields()
            .iter()
            .map(|f| {
                json!({
                    "name":f.name(), "type":f.metadata()[mallard_protocol::SQL_TYPE_KEY]
                })
            })
            .collect();
        assert_eq!(result["columns"], json!(arrow));
        assert_eq!(
            reader.map(|b| b.unwrap().num_rows()).sum::<usize>(),
            usize::from(!empty)
        );
        let detail: Value = fixture
            .query
            .client
            .get(format!("{url}/journeys/{id}"))
            .header("Tailscale-User-Login", support::LOGIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let steps = detail["steps"].as_array().unwrap();
        let preview = json!({"columns":result["columns"],"rows":result["rows"]});
        for step in &steps[steps.len() - 2..] {
            assert_eq!(step["firstRows"], preview);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn arrow_and_truncated_reads() {
    let fixture = support::ReadFixture::get().await;
    let query = &fixture.query;

    let text = query
        .sql(json!({ "sql": "SELECT 1 AS z, 2 AS a" }))
        .await
        .text()
        .await
        .unwrap();
    let snapshot = serde_json::from_str::<Value>(&text).unwrap()["snapshotId"].clone();
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({
            "snapshotId":snapshot, "columns":[{"name":"z","type":"INTEGER"},{"name":"a","type":"INTEGER"}],
            "rows":[[1,2]], "cached":false,"truncated":false
        })
    );

    let nested = query
        .sql(json!({
            "sql": "SELECT [{'z': 1, 'a': $1}] AS items",
            "params": [{"z": 2, "a": 1}],
            "truncate": true
        }))
        .await
        .text()
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&nested).unwrap()["rows"],
        json!([[[{"z":1,"a":r#"{"a":1,"z":2}"#}]]])
    );

    let response = query
        .sql(json!({ "sql": "SELECT 1 AS z, 2::HUGEINT AS a, 'x' AS z", "format": "arrow" }))
        .await;
    assert!(response.status().is_success());
    assert_eq!(
        header(&response, "content-type"),
        "application/vnd.apache.arrow.stream"
    );
    assert_eq!(
        header(&response, "mallard-snapshot-id"),
        snapshot.to_string()
    );
    assert_eq!(header(&response, "mallard-cached"), "false");
    assert_eq!(header(&response, "mallard-truncated"), "false");
    let (columns, rows) = arrow_columns(&response.bytes().await.unwrap());
    assert_eq!(
        columns,
        [
            ("z".into(), "Int32".into()),
            ("a".into(), "Decimal256(39, 0)".into()),
            ("z".into(), "Utf8".into())
        ]
    );
    assert_eq!(rows, 1);

    let many = "SELECT * FROM range(100000) t(i)";
    let response = query
        .sql(json!({ "sql": many, "maxRows": 10, "format": "arrow" }))
        .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let response = query
        .sql(json!({ "sql": many, "maxRows": 10, "format": "arrow", "truncate": true }))
        .await;
    assert_eq!(header(&response, "mallard-truncated"), "true");
    assert_eq!(arrow_columns(&response.bytes().await.unwrap()).1, 10);
    let body: Value = query
        .sql(json!({ "sql": many, "maxRows": 10, "truncate": true }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(body["truncated"], true);
    assert_eq!(
        body["rows"],
        json!((0..10).map(|i| json!([i.to_string()])).collect::<Vec<_>>())
    );
    let body: Value = query
        .sql(json!({ "sql": "SELECT * FROM range(10)", "maxRows": 10, "truncate": true }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        (body["rows"].as_array().unwrap().len(), &body["truncated"]),
        (10, &json!(false))
    );

    let wide = "SELECT i, repeat('x', 50) AS pad FROM range(10000) t(i)";
    let response = query.sql(json!({ "sql": wide, "format": "arrow" })).await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let response = query
        .sql(json!({ "sql": wide, "format": "arrow", "truncate": true }))
        .await;
    assert_eq!(header(&response, "mallard-truncated"), "true");
    let body = response.bytes().await.unwrap();
    assert!(body.len() <= 250_000, "{}", body.len());
    let rows = arrow_columns(&body).1;
    assert!(rows > 0 && rows < 10000, "{rows}");

    let sql = "SELECT count(*) AS arrow_count FROM sample_calls";
    for cached in [false, true] {
        let body: Value = query.sql(json!({ "sql": sql })).await.json().await.unwrap();
        assert_eq!(body["cached"], cached);
    }
    let response = query.sql(json!({ "sql": sql, "format": "arrow" })).await;
    assert!(response.status().is_success());
    assert_eq!(header(&response, "mallard-cached"), "false");
    let body: Value = query
        .sql(json!({ "sql": sql, "truncate": true }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(body["cached"], false);
    let fresh = "SELECT 'fresh' AS f";
    for bypass in [
        json!({ "sql": fresh, "format": "arrow" }),
        json!({ "sql": fresh, "truncate": true }),
    ] {
        assert!(query.sql(bypass).await.status().is_success());
    }
    let body: Value = query
        .sql(json!({ "sql": fresh }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(body["cached"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn syntax_errors_say_where() {
    let fixture = support::ReadFixture::get().await;
    let query = &fixture.query;
    let response = query.sql(json!({ "sql": "SELECT 1 FROM t WHER x" })).await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        (&body["error"], &body["position"]),
        (&json!("syntax error at or near \"x\""), &json!(21))
    );
    assert!(body["traceId"].is_string(), "{body}");
    let body: Value = query
        .sql(json!({ "sql": "DETACH lake" }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        body["error"],
        "The query endpoint accepts one read-only SELECT. Send each SELECT separately."
    );
    assert!(body.get("position").is_none(), "{body}");
    for format in ["json", "arrow"] {
        let response = query
            .sql(json!({ "sql": "SELECT $1::INTEGER", "format": format }))
            .await;
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
        let error: Value = response.json().await.unwrap();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("params contains 0"),
            "{error}"
        );
    }
    let sql = "SELECT missing_column";
    let native = duckdb::Connection::open_in_memory()
        .unwrap()
        .prepare(sql)
        .unwrap_err()
        .to_string();
    let response = query.sql(json!({ "sql": sql })).await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let binder: Value = response.json().await.unwrap();
    assert!(native.contains('^'));
    assert_eq!(binder["error"], native);
    assert!(binder.get("position").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn denied_default_schema_covers_tables_and_views() {
    let lake = Lake::create().await;
    lake.writer()
        .execute_batch(
            "CREATE SCHEMA lake.shared;
         CREATE TABLE lake.shared.allowed AS SELECT 1 AS n;
         CREATE VIEW lake.shared.calls AS SELECT * FROM lake.main.sample_calls;
         CREATE VIEW lake.shared.nested AS SELECT * FROM lake.shared.calls;
         CREATE VIEW lake.shared.visible AS SELECT * FROM lake.shared.allowed;
         CREATE SCHEMA lake.hidden;
         CREATE TABLE lake.hidden.secret AS SELECT 2 AS n;
         CREATE VIEW lake.shared.exposed AS SELECT * FROM lake.hidden.secret;
         USE lake.shared;
         CREATE VIEW lake.shared.relay AS SELECT * FROM exposed;
         CREATE VIEW lake.shared.sibling AS SELECT * FROM allowed;",
        )
        .unwrap();
    let query = QueryProcess::start(&lake).await;
    let read_denying = |schema: &str, sql: &str| {
        let grant = json!({"codestrap.me/cap/mallard":[{"caller":"fixture","scopes":["query"],"denySchemas":[schema]}]});
        query
            .client
            .post(format!("{}/sql", query.http))
            .header("Tailscale-App-Capabilities", grant.to_string())
            .json(&json!({"sql":sql}))
            .send()
    };
    let read = |sql: &str| read_denying("main", sql);
    for sql in [
        "SELECT * FROM sample_calls",
        "SELECT * FROM lake.sample_calls",
        "SELECT * FROM main.sample_calls",
        "SELECT * FROM shared.nested",
        "SELECT * FROM ducklake_table_insertions('lake', '', 'sample_calls', 0, 1)",
    ] {
        assert_eq!(
            query.sql(json!({"sql":sql})).await.status(),
            reqwest::StatusCode::OK,
            "{sql}"
        );
        let refused = read(sql).await.unwrap();
        assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST, "{sql}");
        let body: Value = refused.json().await.unwrap();
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("cannot read schema main"),
            "{body}"
        );
    }
    for sql in [
        "WITH sample_calls AS (FROM shared.visible) FROM sample_calls",
        "FROM shared.sibling",
    ] {
        let allowed = read(sql).await.unwrap();
        assert_eq!(
            allowed
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()["rows"],
            json!([[1]]),
            "{sql}"
        );
    }
    let relay = "FROM shared.relay";
    assert_eq!(
        query.sql(json!({"sql":relay})).await.status(),
        reqwest::StatusCode::OK
    );
    let refused = read_denying("hidden", relay).await.unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    let body: Value = refused.json().await.unwrap();
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("cannot read schema hidden"),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn granted_nodes_only_read_and_never_the_schemas_they_are_denied() {
    let fixture = support::ReadFixture::get().await;
    let query = &fixture.query;
    let grant = r#"{"codestrap.me/cap/mallard": [{"caller": "codex", "scopes": ["query"], "denySchemas": ["information_schema"]}]}"#;
    let sql = |sql: &str, capabilities: &str| {
        query
            .client
            .post(format!("{}/sql", query.http))
            .header("Tailscale-App-Capabilities", capabilities.to_owned())
            .json(&json!({ "sql": sql }))
            .send()
    };

    let read = sql("SELECT 42 AS n", grant).await.unwrap();
    assert_eq!(read.status(), reqwest::StatusCode::OK);
    let body: Value = read.json().await.unwrap();
    assert_eq!(body["rows"], json!([[42]]));

    let denied = "SELECT count(*) AS n FROM information_schema.tables";
    assert_eq!(
        query.sql(json!({ "sql": denied })).await.status(),
        reqwest::StatusCode::OK
    );
    let refused = sql(denied, grant).await.unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    let body: Value = refused.json().await.unwrap();
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|e| e.contains("information_schema")),
        "{body}"
    );

    let computed = sql(
        "SELECT * FROM ducklake_table_changes('lake', lower('main'), 'sample_calls', 1, 2)",
        grant,
    )
    .await
    .unwrap();
    assert_eq!(computed.status(), reqwest::StatusCode::BAD_REQUEST);
    let body: Value = computed.json().await.unwrap();
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("permitted schema as a string literal"),
        "{body}"
    );

    let job = query
        .client
        .post(format!("{}/transforms/test/sample/runs", query.http))
        .header("Tailscale-App-Capabilities", grant)
        .send()
        .await
        .unwrap();
    assert_eq!(job.status(), reqwest::StatusCode::FORBIDDEN);

    let broken = sql(
        "SELECT 1",
        r#"{"codestrap.me/cap/mallard": [{"caller": "codex", "scopes": ["admin"]}]}"#,
    )
    .await
    .unwrap();
    assert_eq!(broken.status(), reqwest::StatusCode::UNAUTHORIZED);
}
