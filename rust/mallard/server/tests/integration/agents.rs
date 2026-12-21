use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

use reqwest::StatusCode;
use rmcp::{ServiceExt, model::CallToolRequestParams};
use serde_json::{Value, json};

use crate::support::{self, Lake, QueryProcess};

async fn catalog(query: &QueryProcess, denied: Option<&[&str]>) -> Value {
    let req = query.client.get(format!("{}/context", query.http));
    let req = match denied {
        None => req.header("tailscale-user-login", support::LOGIN),
        Some(denied) => {
            let grant = json!({"codestrap.me/cap/mallard":[{"caller":"catalog","scopes":["query"],"denySchemas":denied}]});
            req.header(
                "tailscale-app-capabilities",
                grant
                    .to_string()
                    .replace('Í', r"\u00cd")
                    .replace('í', r"\u00ed"),
            )
        }
    };
    req.send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn context_keeps_the_tables_it_can_read() {
    let lake = Lake::create().await;
    let before = lake.files();
    lake.writer()
        .execute_batch("CREATE TABLE lake.main.broken AS SELECT i FROM range(10000) t(i)")
        .unwrap();
    let added: Vec<_> = lake
        .files()
        .into_iter()
        .filter(|f| !before.contains(f) && f.extension().is_some_and(|e| e == "parquet"))
        .collect();
    assert!(!added.is_empty());
    for file in added {
        std::fs::remove_file(file).unwrap();
    }
    let query = QueryProcess::start(&lake).await;
    let context = catalog(&query, None).await;
    let table = |name: &str| {
        context["tables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing: {context}"))
            .clone()
    };
    assert_eq!(table("sample_calls")["rowCount"], 3);
    let broken = table("broken");
    assert_eq!(broken["rowCount"], 0);
    assert_eq!(broken["columns"][0]["name"], "i");
}

#[tokio::test(flavor = "multi_thread")]
async fn context_is_snapshot_consistent_and_private_to_each_schema_policy() {
    let lake = Lake::create().await;
    lake.writer()
        .execute_batch(
            r#"CREATE SCHEMA lake."PrÍvate";
        CREATE TABLE lake."PrÍvate"."only_here" ("hidden column" VARCHAR);
        INSERT INTO lake."PrÍvate"."only_here" VALUES ('private sample');
        COMMENT ON TABLE lake.main.sample_calls IS 'Sample calls';
        COMMENT ON COLUMN lake.main.sample_calls.model IS 'Model name';
        CREATE TABLE lake.main."odd""name" ("odd""column" VARCHAR, z "NULL");"#,
        )
        .unwrap();
    let query = QueryProcess::start(&lake).await;
    assert_eq!(
        query
            .client
            .get(format!("{}/context", query.http))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    tokio::time::timeout(Duration::from_secs(15), async {
        while !support::scrape(&query.metrics)
            .await
            .contains("mallard_context_builds_total 1")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let all = catalog(&query, None).await;
    let table = |c: &Value, name: &str| {
        c["tables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()
            .clone()
    };
    let private = table(&all, "only_here");
    assert_eq!(private["columns"][0]["samples"], json!(["private sample"]));
    let calls = table(&all, "sample_calls");
    let expected: Vec<Value> = calls["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|column| json!({"name":column["name"], "type":column["type"]}))
        .collect();
    let empty: Value = query
        .sql(json!({"sql":"SELECT * FROM sample_calls LIMIT 0"}))
        .await
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty["columns"], json!(expected));
    assert_eq!(calls["rowCount"], 3);
    assert_eq!(calls["description"], "Sample calls");
    assert!(calls["updatedAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(calls["columns"][1]["type"], "VARCHAR");
    assert_eq!(calls["columns"][1]["description"], "Model name");
    assert!(
        calls["columns"][1]["samples"]
            .as_array()
            .unwrap()
            .contains(&json!("m1"))
    );
    let odd = table(&all, "odd\"name");
    assert_eq!(odd["columns"][0]["samples"], json!([]));
    assert_eq!(odd["columns"][1]["type"], "NULL");
    let restricted = catalog(&query, Some(&["PRÍVATE"])).await;
    for hidden in ["PrÍvate", "only_here", "hidden column", "private sample"] {
        assert!(!restricted.to_string().contains(hidden));
    }
    assert_eq!(table(&restricted, "sample_calls"), calls);
    assert!(
        !restricted["tables"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "odd\"name")
    );
    assert_eq!(catalog(&query, Some(&["lake"])).await["tables"], json!([]));
    assert_eq!(
        restricted,
        catalog(&query, Some(&["prívate", "PRÍVATE"])).await
    );
    assert_eq!(
        catalog(&query, Some(&["main"])).await["tables"],
        json!([private])
    );
    assert_eq!(catalog(&query, None).await, all);
    assert!(
        support::scrape(&query.metrics)
            .await
            .contains("mallard_context_builds_total 1")
    );

    lake.set_read_only(false);
    lake.writer()
        .execute_batch("INSERT INTO lake.main.sample_calls VALUES ('last','new','test')")
        .unwrap();
    let updated = catalog(&query, Some(&["prívate"])).await;
    assert!(
        support::scrape(&query.metrics)
            .await
            .contains("mallard_context_builds_total 2")
    );
    assert!(updated["snapshotId"].as_i64() > all["snapshotId"].as_i64());
    let new = table(&updated, "sample_calls");
    assert_eq!(new["rowCount"], 4);
    assert_ne!(new["updatedAt"], calls["updatedAt"]);
    assert_eq!(
        table(&catalog(&query, None).await, "only_here")["updatedAt"],
        private["updatedAt"]
    );

    let stats = support::scrape(&query.metrics).await;
    assert!(stats.contains("mallard_context_tables_scanned_total 4"));
    assert!(stats.contains("mallard_context_tables_reused_total 2"));

    lake.writer()
        .execute_batch(
            r#"
        BEGIN;
        DELETE FROM lake.main.sample_calls WHERE model = 'new';
        COMMIT;
        BEGIN;
        DROP TABLE lake."PrÍvate".only_here;
        CREATE TABLE lake."PrÍvate".only_here AS SELECT 'replacement' AS "hidden column" FROM range(50);
        COMMIT;
    "#,
        )
        .unwrap();
    let latest = catalog(&query, None).await;
    assert_eq!(table(&latest, "sample_calls")["rowCount"], 3);
    assert_eq!(table(&latest, "only_here")["rowCount"], 50);
    assert_eq!(
        table(&latest, "only_here")["columns"][0]["samples"],
        json!(["replacement"])
    );
    assert!(
        !catalog(&query, Some(&["prívate"]))
            .await
            .to_string()
            .contains("replacement")
    );
}

#[path = "../../../test-support/client_bin.rs"]
mod client_bin;

struct FrontDoor {
    child: std::process::Child,
    certs: tempfile::TempDir,
    base: String,
    binary: PathBuf,
}

impl FrontDoor {
    fn start(query: &QueryProcess, binary: PathBuf) -> Self {
        let certs = tempfile::tempdir().unwrap();
        let mut child = Command::new("python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/integration/support/tailnet_https.py"
            ))
            .arg(certs.path())
            .arg(&query.http)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let base = line.trim().to_owned();
        assert!(base.starts_with("https://127.0.0.1:"));
        Self {
            child,
            certs,
            base,
            binary,
        }
    }

    fn command(&self, args: &[&str], journey: Option<&str>) -> tokio::process::Command {
        let mut c = tokio::process::Command::new(&self.binary);
        c.args(args)
            .env("MALLARD_URL", &self.base)
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .env("SSL_CERT_FILE", self.certs.path().join("ca.pem"))
            .env_remove("MALLARD_JOURNEY");
        if let Some(id) = journey {
            c.env("MALLARD_JOURNEY", id);
        }
        c.kill_on_drop(true);
        c
    }

    async fn run(&self, args: &[&str], journey: Option<&str>) -> String {
        let output = self.command(args, journey).output().await.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }
}
impl Drop for FrontDoor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn object(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_and_sdk_client_run_real_journeys_over_https() {
    let (binary, fixture) = tokio::join!(
        tokio::task::spawn_blocking(client_bin::binary),
        support::ReadFixture::get()
    );
    let binary = binary.unwrap();
    let query = fixture.query;
    let insecure = Command::new(&binary)
        .arg("mcp")
        .env("MALLARD_URL", &query.http)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!insecure.status.success());
    assert!(String::from_utf8_lossy(&insecure.stderr).contains("HTTPS base URL"));
    let front = FrontDoor::start(&query, binary);
    let id = front
        .run(
            &[
                "journey",
                "start",
                "What did the sample contain?",
                "--agent",
                "cli-test",
            ],
            None,
        )
        .await;
    assert!(uuid::Uuid::parse_str(&id).is_ok());
    let read = object(
        &front
            .run(
                &[
                    "query",
                    "--params",
                    "[7]",
                    "SELECT $1::INTEGER AS n, NULL::VARCHAR AS empty",
                ],
                Some(&id),
            )
            .await,
    );
    assert_eq!(read["rows"], json!([[7, null]]));
    assert_eq!(
        read["columns"],
        json!([{"name":"n","type":"INTEGER"},{"name":"empty","type":"VARCHAR"}])
    );
    assert_eq!(read["step"], 1);
    assert_eq!(read["truncated"], false);
    let step = read["stepId"].as_str().unwrap();
    let empty = object(
        &front
            .run(&["query", "SELECT 1 AS n WHERE false"], None)
            .await,
    );
    assert_eq!(empty["rows"], json!([]));
    assert_eq!(empty["columns"][0]["type"], "INTEGER");
    assert!(empty.get("stepId").is_none());
    let precision_sql = "SELECT n, [n, NULL] AS amounts, '[123456789012345678901234567890,0.12345678901234567890123456789]'::JSON AS payload FROM (SELECT 12345678901234567890.123456789012::DECIMAL(38,12) AS n)";
    let precise = front.run(&["query", precision_sql], None).await;
    let check_precision = |read: &mallard_protocol::SqlResponse| {
        assert_eq!(read.rows.len(), 1);
        let cells: Vec<_> = read.rows[0].iter().map(|v| v.get()).collect();
        assert_eq!(
            cells,
            [
                r#""12345678901234567890.123456789012""#,
                r#"["12345678901234567890.123456789012",null]"#,
                "[123456789012345678901234567890,0.12345678901234567890123456789]"
            ]
        );
    };
    check_precision(&serde_json::from_str(&precise).unwrap());
    let large = object(
        &front
            .run(&["query", "SELECT repeat('x', 70000) AS v"], None)
            .await,
    );
    assert_eq!(large["rows"], json!([]));
    assert_eq!(large["truncated"], true);
    assert_eq!(large["columns"][0]["type"], "VARCHAR");
    let file = front.certs.path().join("result.arrow");
    let arrow = object(
        &front
            .run(
                &["query", "--arrow", file.to_str().unwrap(), "SELECT 42 AS n"],
                Some(&id),
            )
            .await,
    );
    assert!(arrow["stepId"].is_string());
    assert!(arrow["step"].is_number());
    assert_eq!(arrow["cached"], false);
    let mut reader =
        arrow_ipc::reader::StreamReader::try_new(std::fs::File::open(&file).unwrap(), None)
            .unwrap();
    let batch = reader.next().unwrap().unwrap();
    assert_eq!(
        batch
            .column(0)
            .as_any()
            .downcast_ref::<arrow_array::Int32Array>()
            .unwrap()
            .value(0),
        42
    );
    assert!(reader.next().is_none());
    let answer = object(
        &front
            .run(&["answer", "Seven", "--step", step], Some(&id))
            .await,
    );
    assert_eq!(answer["stepIds"], json!([step]));
    let cat = object(&front.run(&["context"], None).await);
    assert!(
        cat["tables"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "sample_calls")
    );

    let mut child = front
        .command(&["mcp"], None)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut sdk =
        ().serve((child.stdout.take().unwrap(), child.stdin.take().unwrap()))
            .await
            .unwrap();
    let mut tools: Vec<_> = sdk
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    tools.sort();
    assert_eq!(tools, ["answer", "context", "query", "query_many"]);
    let call = |name: &'static str, args: Value| {
        sdk.call_tool(
            CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone()),
        )
    };
    assert_eq!(
        call("query", json!({"sql":"SELECT 1"}))
            .await
            .unwrap()
            .is_error,
        Some(true)
    );
    let c = call("context", json!({"question":"How many sample calls?"}))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(c["tables"], cat["tables"]);
    let journey = c["journeyId"].as_str().unwrap();
    assert_ne!(journey, id);
    assert_eq!(
        call(
            "query_many",
            json!({"queries":vec![json!({"sql":"SELECT 1"});9]})
        )
        .await
        .unwrap()
        .is_error,
        Some(true)
    );
    let one = call(
        "query",
        json!({"sql":"SELECT i FROM range(6) t(i)","maxRows":2}),
    )
    .await
    .unwrap();
    assert!(one.content.iter().any(|part| {
        part.as_text()
            .is_some_and(|t| t.text.contains("Partial result"))
    }));
    let one = one.structured_content.unwrap();
    assert_eq!(one["rows"], json!([["0"], ["1"]]));
    assert_eq!(one["truncated"], true);
    assert_eq!(one["columns"][0]["type"], "BIGINT");
    let many = call("query_many",json!({"queries":[{"sql":"SELECT count(*) AS n FROM sample_calls"},{"sql":"SELECT missing_column"},{"sql":"SELECT 1 AS a, 2 AS a"}]})).await.unwrap().structured_content.unwrap();
    let reads = many["results"].as_array().unwrap();
    assert_eq!(reads[0]["rows"], json!([["3"]]));
    assert!(
        reads[1]["error"]
            .as_str()
            .unwrap()
            .contains("missing_column")
    );
    assert_eq!(reads[2]["rows"], json!([[1, 2]]));
    let queries: Vec<_> = (0..8)
        .map(|i| json!({"sql":format!("SELECT {i} AS n /*parallel*/")}))
        .collect();
    let parallel = call("query_many", json!({"queries":queries}))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    for i in 0..8 {
        assert_eq!(parallel["results"][i]["rows"], json!([[i]]));
    }
    assert_eq!(
        std::fs::read_to_string(front.certs.path().join("peak")).unwrap(),
        "4"
    );
    let exact = call("query", json!({"sql": precision_sql})).await.unwrap();
    assert_ne!(exact.is_error, Some(true));
    assert!(exact.structured_content.is_none());
    let read = serde_json::from_str(&exact.content[0].as_text().unwrap().text).unwrap();
    check_precision(&read);
    let batch = call(
        "query_many",
        json!({"queries":[{"sql":"SELECT '1e400'::JSON"},{"sql":precision_sql}]}),
    )
    .await
    .unwrap();
    assert_ne!(batch.is_error, Some(true));
    assert!(batch.structured_content.is_none());
    #[derive(serde::Deserialize)]
    struct Batch {
        results: Vec<mallard_protocol::SqlResponse>,
    }
    let batch: Batch = serde_json::from_str(&batch.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(batch.results.len(), 2);
    assert_eq!(batch.results[0].rows[0][0].get(), "1e400");
    check_precision(&batch.results[1]);
    let ids = json!([reads[0]["stepId"], one["stepId"]]);
    let answered = call("answer", json!({"answer":"Three calls","stepIds":ids}))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(answered["journeyId"], journey);
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct History {
        question: String,
        answer: String,
        step_ids: Value,
        steps: Vec<serde::de::IgnoredAny>,
    }
    let detail: History = query
        .client
        .get(format!("{}/journeys/{journey}", query.http))
        .header("tailscale-user-login", support::LOGIN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail.question, "How many sample calls?");
    assert_eq!(detail.answer, "Three calls");
    assert_eq!(detail.step_ids, ids);
    assert_eq!(detail.steps.len(), 15);

    let fails = call("query", json!({"sql":"SELECT 1"})).await.unwrap();
    assert_eq!(fails.is_error, Some(true));
    let journey_of = |question: Option<&str>| {
        let args = question.map_or(json!({}), |q| json!({ "question": q }));
        let reply = call("context", args);
        async move { reply.await.unwrap().structured_content.unwrap()["journeyId"].clone() }
    };
    let second = journey_of(Some("Which callers are there?")).await;
    assert_ne!(second, journey);
    let read = call("query", json!({"sql":"SELECT 2 AS n"})).await.unwrap();
    assert_ne!(read.is_error, Some(true));
    assert_eq!(journey_of(None).await, second);
    let third = journey_of(Some("Which models are there?")).await;
    assert_ne!(third, second);
    assert_eq!(journey_of(None).await, third);
    sdk.close().await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .unwrap()
        .unwrap();

    let mut journeys = Vec::new();
    for question in ["First desktop question", "Second desktop question"] {
        journeys.push(front.run(&["journey", "start", question], None).await);
    }
    let current = front.certs.path().join("journey");
    std::fs::write(&current, &journeys[0]).unwrap();
    let mut child = front
        .command(&["mcp"], None)
        .env("MALLARD_JOURNEY_FILE", &current)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut sdk =
        ().serve((child.stdout.take().unwrap(), child.stdin.take().unwrap()))
            .await
            .unwrap();
    for journey in &journeys {
        std::fs::write(&current, journey).unwrap();
        let read = sdk
            .call_tool(
                CallToolRequestParams::new("query")
                    .with_arguments(json!({"sql":"SELECT 1 AS n"}).as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        assert_ne!(read.is_error, Some(true), "{read:?}");
    }
    sdk.close().await.unwrap();
    for journey in &journeys {
        let detail: Value = query
            .client
            .get(format!("{}/journeys/{journey}", query.http))
            .header("tailscale-user-login", support::LOGIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(detail["steps"].as_array().unwrap().len(), 1, "{detail}");
    }
}
