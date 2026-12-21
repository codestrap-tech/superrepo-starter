use std::time::Duration;

use reqwest::{
    Client, RequestBuilder, Response, StatusCode,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde_json::{Value, json};

use crate::support::{self, Postgres, QueryProcess};

#[derive(Clone)]
struct Api {
    base: String,
    client: Client,
    headers: HeaderMap,
}

impl Api {
    fn new(base: &str, client: &Client) -> Self {
        Self {
            base: base.into(),
            client: client.clone(),
            headers: HeaderMap::new(),
        }
    }

    fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_str(value).unwrap(),
        );
        self
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.base))
            .headers(self.headers.clone())
    }

    fn grant(&self, name: &str, denied: &[&str]) -> Self {
        let capability = json!({"codestrap.me/cap/mallard":[{
            "caller": name, "scopes": ["query"], "denySchemas": denied,
        }]});
        self.clone()
            .header("tailscale-app-capabilities", &capability.to_string())
    }

    fn post(&self, path: &str, body: Value) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.base))
            .headers(self.headers.clone())
            .json(&body)
    }

    fn answer(&self, id: &str, answer: &str, steps: Value) -> RequestBuilder {
        self.client
            .put(format!("{}/journeys/{id}/answer", self.base))
            .headers(self.headers.clone())
            .json(&json!({"answer":answer,"stepIds":steps}))
    }

    async fn start(&self, question: &str) -> String {
        body(self.post(
            "/journeys",
            json!({"question":question,"agent":"test agent"}),
        ))
        .await["id"]
            .as_str()
            .unwrap()
            .into()
    }

    async fn watch(&self) -> Watcher {
        let response = self
            .get("/journeys/events")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        Watcher {
            response,
            buffer: Vec::new(),
        }
    }
}

async fn body(request: RequestBuilder) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    serde_json::from_str(&body).unwrap()
}

async fn status(request: RequestBuilder, expected: StatusCode) {
    let response = request.send().await.unwrap();
    assert_eq!(
        response.status(),
        expected,
        "{}",
        response.text().await.unwrap()
    );
}

struct Watcher {
    response: Response,
    buffer: Vec<u8>,
}

impl Watcher {
    async fn next(&mut self, expected: &str) -> Value {
        serde_json::from_str(&self.data(expected).await).unwrap()
    }

    async fn data(&mut self, expected: &str) -> String {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut scanned = 0;
            loop {
                if let Some(i) = self.buffer[scanned..].windows(2).position(|b| b == b"\n\n") {
                    let end = scanned + i + 2;
                    let frame = String::from_utf8(self.buffer.drain(..end).collect()).unwrap();
                    if frame.starts_with(':') {
                        scanned = 0;
                        continue;
                    }
                    let name = frame
                        .lines()
                        .find_map(|s| s.strip_prefix("event: "))
                        .unwrap();
                    assert_eq!(name, expected, "{frame}");
                    return frame
                        .lines()
                        .filter_map(|s| s.strip_prefix("data: "))
                        .collect::<Vec<_>>()
                        .join("\n");
                }
                scanned = self.buffer.len().saturating_sub(1);
                self.buffer.extend(
                    self.response
                        .chunk()
                        .await
                        .unwrap()
                        .expect("event stream closed"),
                );
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {expected}"))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn json_numbers_survive_reads_cache_and_journey_previews() {
    use mallard_protocol::{ResultRow, ResultRows, SqlResponse};
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Preview {
        first_rows: ResultRows,
    }
    #[derive(Deserialize)]
    struct History {
        steps: Vec<Preview>,
    }

    let doc = concat!(
        r#"{"n":123456789012345678901234567890,"fraction":0.12345678901234567890123456789,"#,
        "\r\n",
        r#""n":-123456789012345678901234567890,"exp":1e400,"text":"a\n\"b"}"#
    );
    let sql = "SELECT doc, [doc], {'inner': doc}, map(['k'], [doc]) FROM (SELECT $1::JSON AS doc)";
    let check = |rows: &[ResultRow], doc: &str| {
        assert_eq!(rows.len(), 1);
        let cells: Vec<_> = rows[0].iter().map(|v| v.get()).collect();
        assert_eq!(
            cells,
            [
                doc.to_owned(),
                format!("[{doc}]"),
                format!(r#"{{"inner":{doc}}}"#),
                format!(r#"[{{"key":"k","value":{doc}}}]"#)
            ]
        );
    };
    let query = support::ReadFixture::get().await.query;
    let api = Api::new(&query.http, &query.client).grant("json-precision", &[]);
    let id = api.start("Are all the digits preserved?").await;
    let mut events = api.watch().await;
    for (format, cached) in [("json", false), ("json", true), ("arrow", false)] {
        let reply = api
            .post(
                "/sql",
                json!({"sql":sql,"params":[doc],"format":format,"journeyId":id}),
            )
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        if format == "json" {
            let read: SqlResponse = reply.json().await.unwrap();
            assert_eq!(read.cached, cached);
            check(&read.rows, doc);
        } else {
            assert_eq!(
                reply.headers()["content-type"],
                mallard_protocol::ARROW_STREAM
            );
            let bytes = reply.bytes().await.unwrap();
            let batch = arrow_ipc::reader::StreamReader::try_new(bytes.as_ref(), None)
                .unwrap()
                .next()
                .unwrap()
                .unwrap();
            assert_eq!(
                batch
                    .column(0)
                    .as_any()
                    .downcast_ref::<arrow_array::StringArray>()
                    .unwrap()
                    .value(0),
                doc
            );
        }
        events.next("step-started").await;
        let preview: Preview = serde_json::from_str(&events.data("step-finished").await).unwrap();
        check(&preview.first_rows.rows, &doc.replace(['\r', '\n'], ""));
    }
    let history: History = api
        .get(&format!("/journeys/{id}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(history.steps.len(), 3);
    for step in history.steps {
        check(&step.first_rows.rows, doc);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn parallel_steps_keep_their_numbers_previews_and_citations() {
    let (store, db) = Postgres::service_store().await;
    let query = QueryProcess::with_private_store(&store, &[], None).await;
    let api =
        Api::new(&query.http, &query.client).header("tailscale-user-login", "reader@example.test");
    let mut events = api.watch().await;
    let id = api.start("Which readings explain the total?").await;
    assert_eq!(events.next("journey-started").await["id"], id);

    sqlx::raw_sql("CREATE FUNCTION pause_first() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN IF NEW.label = 'first' THEN PERFORM pg_advisory_xact_lock(59107); END IF; RETURN NEW; END $$;
        CREATE TRIGGER pause_first BEFORE INSERT ON query_log FOR EACH ROW EXECUTE FUNCTION pause_first();")
        .execute(&db).await.unwrap();
    let mut hold = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(59107)")
        .execute(&mut *hold)
        .await
        .unwrap();
    let first = tokio::spawn(body(api.post(
        "/sql",
        json!({"journeyId":id, "label":"first",
        "sql":"SELECT i + $1::BIGINT AS n FROM range(15) t(i) ORDER BY i", "params":[7]}),
    )));
    let started = events.next("step-started").await;
    assert_eq!(started["journeyId"], id);
    assert_eq!(started["step"], 1);
    assert_eq!(started["params"], json!([7]));

    let arrow = api
        .post(
            "/sql",
            json!({"journeyId":id,"sql":"SELECT i FROM range(5) t(i) ORDER BY i",
        "format":"arrow","maxRows":3,"truncate":true}),
        )
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let second_id = arrow.headers()["mallard-step-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(arrow.headers()["mallard-step"], "2");
    assert_eq!(arrow.headers()["mallard-truncated"], "true");
    let ipc = arrow.bytes().await.unwrap();
    let batches = arrow_ipc::reader::StreamReader::try_new(ipc.as_ref(), None).unwrap();
    assert_eq!(
        batches
            .map(|batch| batch.unwrap().num_rows())
            .sum::<usize>(),
        3
    );
    assert_eq!(events.next("step-started").await["id"], second_id);
    let finished = events.next("step-finished").await;
    assert_eq!(finished["id"], second_id);
    assert_eq!(finished["rowCount"], 3);
    assert_eq!(
        finished["firstRows"],
        json!({"columns":[{"name":"i","type":"BIGINT"}],"rows":[["0"],["1"],["2"]]})
    );
    let path = format!("/journeys/{id}");
    let pending = body(api.get(&path)).await;
    assert!(pending["steps"][0]["finishedAt"].is_null());
    assert_eq!(pending["steps"][1]["firstRows"], finished["firstRows"]);
    status(
        api.answer(&id, "Too soon", json!([started["id"]])),
        StatusCode::BAD_REQUEST,
    )
    .await;
    hold.commit().await.unwrap();
    let result = first.await.unwrap();
    assert_eq!(result["stepId"], started["id"]);
    assert_eq!(result["step"], 1);
    let finished = events.next("step-finished").await;
    assert_eq!(finished["id"], result["stepId"]);
    assert_eq!(finished["rowCount"], 15);
    assert_eq!(
        finished["firstRows"]["rows"].as_array().unwrap().as_slice(),
        &result["rows"].as_array().unwrap()[..10]
    );

    let failed = api.post(
        "/sql",
        json!({"journeyId":id,"sql":"SELECT no_such_column"}),
    );
    status(failed, StatusCode::BAD_REQUEST).await;
    let failed_id = events.next("step-started").await["id"].clone();
    let failure = events.next("step-finished").await;
    assert!(
        failure["error"]
            .as_str()
            .unwrap()
            .contains("no_such_column")
    );
    status(
        api.answer(&id, "Failed step", json!([failed_id])),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let other = api.start("Another question").await;
    events.next("journey-started").await;
    status(
        api.answer(&other, "Wrong journey", json!([second_id])),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let ids = json!([second_id, result["stepId"]]);
    let answer = body(api.answer(&id, "The readings explain it.", ids.clone())).await;
    assert_eq!(answer["stepIds"], ids);
    assert_eq!(events.next("answer-recorded").await, answer);
    assert_eq!(
        body(api.answer(&id, "The readings explain it.", ids.clone())).await,
        answer
    );
    status(
        api.answer(&id, "A different answer", ids),
        StatusCode::CONFLICT,
    )
    .await;
    status(
        api.post("/sql", json!({"journeyId":id,"sql":"SELECT 1"})),
        StatusCode::CONFLICT,
    )
    .await;
    let detail = body(api.get(&path)).await;
    assert_eq!(detail["steps"].as_array().unwrap().len(), 3);
    assert_eq!(detail["steps"][0]["rowCount"], 15);
    assert_eq!(detail["steps"][1]["rowCount"], 3);
    assert_eq!(detail["steps"][2]["error"], failure["error"]);
    assert_eq!(detail["answer"], answer["answer"]);
    let linked: Vec<(i32, i64)> = sqlx::query_as(
        "SELECT step, rows FROM query_log WHERE journey_id = $1::uuid ORDER BY step",
    )
    .bind(&id)
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(linked, [(1, 15), (2, 3)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn text_and_preview_limits_preserve_the_sql_result() {
    let query = support::ReadFixture::get().await.query;
    let api = Api::new(&query.http, &query.client).grant("journey-limits", &[]);
    status(
        api.post("/journeys", json!({"question":"é".repeat(4097)})),
        StatusCode::BAD_REQUEST,
    )
    .await;
    status(
        api.post("/journeys", json!({"question":"q","agent":"x".repeat(129)})),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let id = api.start(&"é".repeat(4096)).await;
    let no_agent =
        body(api.post("/journeys", json!({"question":"A question from a person"}))).await;
    assert!(no_agent["agent"].is_null());
    let page = body(api.get("/journeys?limit=1&offset=1")).await;
    assert_eq!(page.as_array().unwrap().len(), 1);
    assert_eq!(page[0]["id"], id);
    let sql = "SELECT repeat('x', 10000) AS value FROM range(3)";
    let bare = body(api.post("/sql", json!({"sql":sql}))).await;
    let result = body(api.post("/sql", json!({"sql":sql,"journeyId":id}))).await;
    assert!(bare.get("stepId").is_none() && bare.get("step").is_none());
    assert_eq!(result["cached"], true);
    assert_eq!(bare["rows"], result["rows"]);
    let path = format!("/journeys/{id}");
    let detail = body(api.get(&path)).await;
    let step = &detail["steps"][0];
    assert_eq!(step["rowCount"], 3);
    assert_eq!(
        step["firstRows"],
        json!({"columns":bare["columns"],"rows":[bare["rows"][0]]})
    );
    let arrow = api.post(
        "/sql",
        json!({"journeyId":id, "format":"arrow",
        "sql":"SELECT 1 AS x, 2 AS x, map([1], ['blue']) AS keyed"}),
    );
    status(arrow, StatusCode::OK).await;
    let detail = body(api.get(&path)).await;
    let preview = &detail["steps"][1]["firstRows"];
    assert_eq!(
        preview,
        &json!({"columns":[{"name":"x","type":"INTEGER"},{"name":"x","type":"INTEGER"},
        {"name":"keyed","type":"MAP(INTEGER, VARCHAR)"}], "rows":[[1,2,[{"key":1,"value":"blue"}]]]})
    );
    for (length, preview_rows) in [(16_378, 1), (16_379, 0)] {
        let row = body(api.post(
            "/sql",
            json!({"journeyId":id,
            "sql":"SELECT repeat('x', $1::BIGINT) AS v", "params":[length]}),
        ))
        .await;
        let detail = body(api.get(&path)).await;
        let saved = detail["steps"].as_array().unwrap().last().unwrap();
        assert_eq!(saved["id"], row["stepId"]);
        assert_eq!(saved["rowCount"], 1);
        assert_eq!(
            saved["firstRows"]["rows"].as_array().unwrap().len(),
            preview_rows
        );
    }
    let params = json!([{"value":"a\0b"}]);
    let row = body(api.post(
        "/sql",
        json!({"journeyId":id,"sql":"SELECT $1::VARCHAR IS NOT NULL AS bound","params":params}),
    ))
    .await;
    assert_eq!(row["rows"], json!([[true]]));
    let detail = body(api.get(&path)).await;
    assert_eq!(
        detail["steps"].as_array().unwrap().last().unwrap()["params"],
        params
    );
    status(
        api.answer(&id, &"a".repeat(16385), json!([])),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        body(api.answer(&id, &"a".repeat(16384), json!([]))).await["id"],
        id
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn migration_preserves_an_existing_query_log() {
    let pg = Postgres::start().await;
    let pool = sqlx::PgPool::connect(&pg.url("lake_writer", support::WRITER_PASSWORD))
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("SET ROLE analytics_owner")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::migrate!("./migrations")
        .run_to(3, &mut *conn)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO query_log (caller, sql_hash, snapshot_id, rows, ms, cached)
                 VALUES ('old-reader','abc',7,4,12,false)",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::migrate!("./migrations")
        .run_to(4, &mut *conn)
        .await
        .unwrap();
    let old_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO journeys (question, started_by) VALUES ('old question','{}') RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    for (step, preview) in [
        (
            1,
            Some(
                r#"[{"z":3,"a":{"x":"\u0000","escaped":"\\u0000","marker":"\u00010"}},{"a":null,"z":4,"later":[1,2]}]"#,
            ),
        ),
        (2, Some("[]")),
        (3, None),
        (
            4,
            Some(r#"[{"amount":[123456789012345678901234567890,1e400]}]"#),
        ),
    ] {
        sqlx::query("INSERT INTO journey_steps (journey_id,step,sql,params,finished_at,first_rows,error)
            VALUES ($1,$2,'SELECT 1','[]',now(),$3::text::json,CASE WHEN $3 IS NULL THEN 'old error' END)")
            .bind(old_id).bind(step).bind(preview).execute(&mut *conn).await.unwrap();
    }
    sqlx::migrate!("./migrations")
        .run_to(5, &mut *conn)
        .await
        .unwrap();
    let typed = r#"{"columns":[{"name":"z","type":"\"NULL\""},{"name":"nested","type":"STRUCT(\"NULL\" \"NULL\"[])"},{"name":"doc","type":"JSON"}],"rows":[[null,{"NULL":[null]},{"n":1e400,"n":-0,"s":"\u0000\"NULL\""}]]}"#;
    sqlx::query(
        "INSERT INTO journey_steps (journey_id,step,sql,params,finished_at,first_rows)
        VALUES ($1,5,'SELECT NULL','[]',now(),$2::text::json)",
    )
    .bind(old_id)
    .bind(typed)
    .execute(&mut *conn)
    .await
    .unwrap();
    drop(conn);
    mallard_server::store::migrate(&pool).await.unwrap();
    let row: (String, Option<uuid::Uuid>, Option<i32>, i64) =
        sqlx::query_as("SELECT caller, journey_id, step, rows FROM query_log")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, ("old-reader".into(), None, None, 4));
    let migrated: Vec<Option<sqlx::types::Json<mallard_protocol::ResultRows>>> =
        sqlx::query_scalar(
            "SELECT first_rows FROM journey_steps WHERE journey_id=$1 ORDER BY step",
        )
        .bind(old_id)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(migrated[0].as_ref().unwrap()).unwrap(),
        json!({
            "columns":[{"name":"z","type":null},{"name":"a","type":null},{"name":"later","type":null}],
            "rows":[[3,{"x":"\0","escaped":r"\u0000","marker":"\u{1}0"},null],[4,null,[1,2]]]
        })
    );
    assert_eq!(
        serde_json::to_value(migrated[1].as_ref().unwrap()).unwrap(),
        json!({"columns":[],"rows":[]})
    );
    assert!(migrated[2].is_none());
    let old_numbers = &migrated[3].as_ref().unwrap().0;
    assert_eq!(old_numbers.columns[0].data_type, None);
    assert_eq!(
        old_numbers.rows[0][0].get(),
        "[123456789012345678901234567890,1e400]"
    );
    let typed = &migrated[4].as_ref().unwrap().0;
    assert_eq!(typed.columns[0].data_type.as_deref(), Some("NULL"));
    assert_eq!(
        typed.columns[1].data_type.as_deref(),
        Some(r#"STRUCT("NULL" NULL[])"#)
    );
    assert_eq!(typed.columns[2].data_type.as_deref(), Some("JSON"));
    assert_eq!(
        typed.rows[0][2].get(),
        r#"{"n":1e400,"n":-0,"s":"\u0000\"NULL\""}"#
    );
    for table in ["journeys", "journey_steps", "query_log"] {
        let readable: bool =
            sqlx::query_scalar("SELECT has_table_privilege('lake_reader', $1, 'SELECT')")
                .bind(table)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!readable, "the DuckDB reader can see {table}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn visibility_is_the_same_for_lists_details_writes_and_events() {
    let (store, _) = Postgres::service_store().await;
    let (issuers, tokens) = crate::cloudflare::journey_tokens().await;
    let query = QueryProcess::with_private_store(&store, &[], Some(&issuers.to_string())).await;
    let tailnet = Api::new(&query.http, &query.client);
    let cloud = Api::new(query.cloudflare.as_ref().unwrap(), &query.client)
        .header("tailscale-user-login", "spoofed@example.test");
    let mut actors = vec![
        tailnet
            .clone()
            .header("tailscale-user-login", "alice@example.test"),
        tailnet.grant("agent", &["information_schema"]),
        tailnet.grant("other", &["information_schema"]),
        tailnet.grant("agent", &[]),
    ];
    actors.extend(tokens.iter().map(|t| {
        cloud
            .clone()
            .header("authorization", &format!("Bearer {t}"))
    }));

    for path in ["/journeys", "/journeys/events"] {
        status(cloud.get(path), StatusCode::FORBIDDEN).await;
        status(tailnet.get(path), StatusCode::UNAUTHORIZED).await;
    }
    status(
        cloud.post("/journeys", json!({"question":"anonymous?"})),
        StatusCode::FORBIDDEN,
    )
    .await;
    status(
        cloud.post("/sql", json!({"sql":"SELECT 1"})),
        StatusCode::OK,
    )
    .await;

    let mut watchers = Vec::new();
    for actor in &actors {
        watchers.push(actor.watch().await);
    }
    let mut ids = Vec::new();
    for (i, actor) in actors.iter().enumerate() {
        let id = actor.start(&format!("question {i}")).await;
        let outsider = &actors[if i == 0 { 1 } else { 0 }];
        status(
            outsider.post("/sql", json!({"sql":"SELECT 87","journeyId":id})),
            StatusCode::NOT_FOUND,
        )
        .await;
        status(
            outsider.answer(&id, "foreign", json!([])),
            StatusCode::NOT_FOUND,
        )
        .await;
        let read = body(actor.post(
            "/sql",
            json!({"sql":"SELECT $1::INTEGER AS owner","params":[i], "journeyId":id}),
        ))
        .await;
        body(actor.answer(&id, &format!("answer {i}"), json!([read["stepId"]]))).await;
        ids.push(id);
    }
    for (i, (actor, watcher)) in actors.iter().zip(&mut watchers).enumerate() {
        let list = body(actor.get("/journeys")).await;
        let listed: Vec<_> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|j| j["id"].as_str().unwrap())
            .collect();
        for (j, id) in ids.iter().enumerate() {
            let visible = i == 0 || i == j;
            assert_eq!(listed.contains(&id.as_str()), visible);
            let get = actor.get(&format!("/journeys/{id}"));
            if visible {
                let detail = body(get).await;
                assert_eq!(
                    detail["steps"][0]["firstRows"],
                    json!({"columns":[{"name":"owner","type":"INTEGER"}],"rows":[[j]]})
                );
                assert_eq!(detail["answer"], format!("answer {j}"));
                assert_eq!(watcher.next("journey-started").await["id"], *id);
                assert_eq!(watcher.next("step-started").await["journeyId"], *id);
                assert_eq!(
                    watcher.next("step-finished").await["firstRows"],
                    json!({"columns":[{"name":"owner","type":"INTEGER"}],"rows":[[j]]})
                );
                assert_eq!(watcher.next("answer-recorded").await["id"], *id);
            } else {
                status(get, StatusCode::NOT_FOUND).await;
            }
        }
        let marker = actor.start("stream boundary").await;
        assert_eq!(watcher.next("journey-started").await["id"], marker);
    }
    let equivalent = tailnet.grant("agent", &["INFORMATION_SCHEMA", "information_schema"]);
    assert_eq!(
        body(equivalent.get(&format!("/journeys/{}", ids[1]))).await["id"],
        ids[1]
    );
    let private = actors[1].start("Restricted read").await;
    let sql = "SELECT count(*) FROM information_schema.tables";
    body(actors[0].post("/sql", json!({"sql":sql}))).await;
    status(
        actors[1].post("/sql", json!({"sql":sql,"journeyId":private})),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let detail = body(actors[1].get(&format!("/journeys/{private}"))).await;
    assert!(detail["steps"][0]["firstRows"].is_null());
    assert!(
        detail["steps"][0]["error"]
            .as_str()
            .unwrap()
            .contains("information_schema")
    );
    status(
        cloud.get(&format!("/journeys/{private}")),
        StatusCode::FORBIDDEN,
    )
    .await;
    status(
        cloud.post("/sql", json!({"sql":"SELECT 1","journeyId":private})),
        StatusCode::FORBIDDEN,
    )
    .await;
    status(
        cloud.answer(&private, "anonymous", json!([])),
        StatusCode::FORBIDDEN,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_or_disconnected_http_watcher_does_not_hold_up_reads() {
    const BURST: usize = 40;
    let query = support::ReadFixture::get().await.query;
    let api = Api::new(&query.http, &query.client).grant("journey-watchers", &[]);
    let mut fast = api.watch().await;
    let slow_api = Api {
        client: Client::builder()
            .http2_prior_knowledge()
            .http2_initial_stream_window_size(1024)
            .build()
            .unwrap(),
        ..api.clone()
    };
    let mut slow = slow_api.watch().await;
    assert_eq!(slow.response.version(), reqwest::Version::HTTP_2);
    let id = api.start("Watch this burst").await;
    assert_eq!(slow.next("journey-started").await["id"], id);
    let reader = tokio::spawn(async move {
        fast.next("journey-started").await;
        for step in 1..=BURST + 1 {
            assert_eq!(fast.next("step-started").await["step"], step);
            let event = fast.next("step-finished").await;
            assert_eq!(event["step"], step);
            assert_eq!(event["rowCount"], 1);
        }
        fast.next("answer-recorded").await
    });

    let sql = format!("SELECT 1 AS n /*{}*/", "x".repeat(2048));
    for step in 1..=BURST {
        let row = body(api.post("/sql", json!({"sql":sql,"journeyId":id}))).await;
        assert_eq!(row["step"], step);
    }
    drop(slow);
    let row = body(api.post("/sql", json!({"sql":"SELECT 2 AS n","journeyId":id}))).await;
    body(api.answer(&id, "Two", json!([row["stepId"]]))).await;
    assert_eq!(reader.await.unwrap()["id"], id);
    let mut reconnected = api.watch().await;
    let detail = body(api.get(&format!("/journeys/{id}"))).await;
    assert_eq!(detail["steps"].as_array().unwrap().len(), BURST + 1);
    assert_eq!(
        detail["steps"][BURST]["firstRows"],
        json!({"columns":[{"name":"n","type":"INTEGER"}],"rows":[[2]]})
    );
    let next = api.start("After reconnect").await;
    assert_eq!(reconnected.next("journey-started").await["id"], next);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_read_reports_its_error_when_the_step_cannot_be_recorded() {
    let (store, db) = Postgres::service_store().await;
    let query = QueryProcess::with_private_store(&store, &[], None).await;
    let api =
        Api::new(&query.http, &query.client).header("tailscale-user-login", "reader@example.test");
    let id = api.start("Why does this read fail?").await;
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_errors() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'the store is unavailable'; END $$;
         CREATE TRIGGER refuse_errors BEFORE UPDATE ON journey_steps FOR EACH ROW
         WHEN (NEW.error IS NOT NULL) EXECUTE FUNCTION refuse_errors();",
    )
    .execute(&db)
    .await
    .unwrap();
    let response = api
        .post(
            "/sql",
            json!({"journeyId": id, "sql": "SELECT missing_column FROM range(1)"}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let error = response.json::<Value>().await.unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("missing_column"),
        "{error}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_query_process_stops_with_an_event_stream_open() {
    let (store, _) = Postgres::service_store().await;
    let query = QueryProcess::with_private_store(&store, &[], None).await;
    let api =
        Api::new(&query.http, &query.client).header("tailscale-user-login", "reader@example.test");
    let _events = api.watch().await;
    assert!(query.terminate(Duration::from_secs(5)).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_fails_the_steps_it_interrupted() {
    let (store, _) = Postgres::service_store().await;
    let env = [
        ("MALLARD_READ_TIMEOUT", "60s"),
        ("MALLARD_DUCKDB_THREADS", "1"),
    ];
    let first = QueryProcess::with_private_store(&store, &env, None).await;
    let api =
        Api::new(&first.http, &first.client).header("tailscale-user-login", "reader@example.test");
    let id = api.start("Does a restart close running steps?").await;
    let mut events = api.watch().await;
    let read = api
        .post(
            "/sql",
            json!({"journeyId": id, "sql": "SELECT sum(hash(i)) FROM range(1000000000000) t(i)"}),
        )
        .send();
    let read = tokio::spawn(read);
    let started = events.next("step-started").await;
    drop(first);
    assert!(read.await.unwrap().is_err());

    let second = QueryProcess::with_private_store(&store, &env, None).await;
    let api = Api::new(&second.http, &second.client)
        .header("tailscale-user-login", "reader@example.test");
    let journey = body(api.get(&format!("/journeys/{id}"))).await;
    let step = &journey["steps"][0];
    assert_eq!(step["id"], started["id"]);
    assert!(!step["finishedAt"].is_null(), "{step}");
    assert!(
        step["error"].as_str().unwrap().contains("restarted"),
        "{step}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_whose_step_was_closed_still_answers() {
    let (store, _) = Postgres::service_store().await;
    let env = [
        ("MALLARD_READ_TIMEOUT", "60s"),
        ("MALLARD_DUCKDB_THREADS", "1"),
        ("MALLARD_CONCURRENT_READS", "1"),
    ];
    let first = QueryProcess::with_private_store(&store, &env, None).await;
    let api =
        Api::new(&first.http, &first.client).header("tailscale-user-login", "reader@example.test");
    let id = api.start("Does a closed step still answer?").await;
    let mut events = api.watch().await;
    let blocker = tokio::spawn(
        first
            .client
            .post(format!("{}/sql", first.http))
            .header("tailscale-user-login", "reader@example.test")
            .json(&json!({"sql": "SELECT sum(hash(i)) FROM range(1000000000000) t(i)"}))
            .send(),
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let read = tokio::spawn(
        api.post("/sql", json!({"journeyId": id, "sql": "SELECT 1 AS one"}))
            .send(),
    );
    events.next("step-started").await;
    let _second = QueryProcess::with_private_store(&store, &env, None).await;
    blocker.abort();
    let response = read.await.unwrap().unwrap();
    let status = response.status();
    assert!(
        status.is_success(),
        "{status}: {}",
        response.text().await.unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn http_mcp_records_the_callers_journey_and_citations() {
    use rmcp::{
        ClientLifecycleMode, ClientServiceExt,
        model::{CallToolRequestParams, ProtocolVersion},
        transport::{
            StreamableHttpClientTransport,
            streamable_http_client::StreamableHttpClientTransportConfig,
        },
    };

    let (store, db) = Postgres::service_store().await;
    let query = QueryProcess::with_private_store(&store, &[], None).await;
    let api = Api::new(&query.http, &query.client);
    status(api.post("/mcp", json!({})), StatusCode::UNAUTHORIZED).await;

    let agent = api.grant("research", &["main"]);
    let config = StreamableHttpClientTransportConfig::with_uri(format!("{}/mcp", query.http))
        .custom_headers(
            agent
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
    let transport = StreamableHttpClientTransport::with_client(query.client.clone(), config);
    let mut client = ()
        .serve_with_lifecycle(
            transport,
            ClientLifecycleMode::Auto {
                preferred_versions: vec![ProtocolVersion::LATEST],
                legacy_version: Some(ProtocolVersion::LATEST_WITH_INITIALIZE),
            },
        )
        .await
        .unwrap();
    let tools = client.list_all_tools().await.unwrap();
    let mut names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
    names.sort_unstable();
    assert_eq!(names, ["answer", "context", "query", "query_many"]);

    let call = async |name: &'static str, args: Value| {
        let result = client
            .call_tool(
                CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        result.structured_content.unwrap()
    };
    let sql = "WITH sample_calls AS (FROM range(3)) SELECT count(*) FROM sample_calls";
    let question = "How many sample calls?";
    let read = call("query", json!({"question": question, "sql": sql})).await;
    assert_eq!(read["rows"], json!([["3"]]));
    let denied = call(
        "query_many",
        json!({"queries":[{"sql":"FROM sample_calls"}]}),
    )
    .await;
    assert!(
        denied["results"][0]["error"]
            .as_str()
            .unwrap()
            .contains("cannot read schema main")
    );
    let ids = json!([read["stepId"]]);
    let answer = call("answer", json!({"answer":"Three calls.", "stepIds":ids})).await;
    let id = answer["journeyId"].as_str().unwrap();
    let detail = body(agent.get(&format!("/journeys/{id}"))).await;
    assert_eq!(
        detail["startedBy"],
        json!({"kind":"grant","name":"research","deniedSchemas":["main"]})
    );
    assert_eq!(detail["question"], question);
    assert_eq!(detail["answer"], "Three calls.");
    assert_eq!(detail["stepIds"], ids);
    assert_eq!(detail["steps"][0]["id"], read["stepId"]);
    assert_eq!(detail["steps"][0]["sql"], sql);
    assert!(detail["steps"][1]["firstRows"].is_null());
    assert_eq!(detail["steps"][1]["sql"], "FROM sample_calls");
    let caller: String =
        sqlx::query_scalar("SELECT caller FROM query_log WHERE journey_id = $1::uuid")
            .bind(id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(caller, "grant:research");
    client.close().await.unwrap();
}
