use serde_json::{Value, json};

use crate::support::{self, Lake, QueryProcess};

#[tokio::test(flavor = "multi_thread")]
async fn activity_counts_reads_by_caller_minute_and_hour() {
    let lake = Lake::create().await;
    let query = QueryProcess::start(&lake).await;
    for label in ["test.count", "test.count", "test.models"] {
        let response = query
            .sql(json!({ "label": label, "sql": "SELECT count(*) FROM sample_calls" }))
            .await;
        assert!(response.status().is_success());
    }
    sqlx::query(
        "INSERT INTO query_log (at, caller, label, sql_hash, snapshot_id, rows, ms, cached) VALUES
           (now() - interval '3 hours', 'grant:ops-dashboard', 'ops.aging', 'h', 1, 4, 900, false),
           (now() - interval '3 hours', 'grant:ops-dashboard', NULL, 'h', 1, 4, 100, false),
           (now() - interval '30 hours', 'grant:ops-dashboard', 'ops.aging', 'h', 1, 4, 100, false)",
    )
    .execute(&lake.db)
    .await
    .unwrap();

    let get = |login: Option<&'static str>| {
        let request = query.client.get(format!("{}/activity", query.http));
        let request = match login {
            Some(login) => request.header("Tailscale-User-Login", login),
            None => request,
        };
        async move { request.send().await.unwrap() }
    };
    let body: Value = get(Some(support::LOGIN)).await.json().await.unwrap();

    let per_minute = body["perMinute"].as_array().unwrap();
    assert_eq!(per_minute.len(), 60);
    assert_eq!(
        per_minute.iter().map(|n| n.as_u64().unwrap()).sum::<u64>(),
        3
    );

    let callers = body["callers"].as_array().unwrap();
    let tester = format!("tailnet:{}", support::LOGIN);
    assert_eq!(callers[0]["caller"], tester);
    assert_eq!(callers[0]["calls"], 3);
    assert_eq!(callers[0]["perHour"][23], 3);
    assert_eq!(
        callers[0]["labels"],
        json!([{ "label": "test.count", "calls": 2 }, { "label": "test.models", "calls": 1 }])
    );
    assert_eq!(callers[1]["caller"], "grant:ops-dashboard");
    assert_eq!(callers[1]["calls"], 2);
    assert_eq!(callers[1]["perHour"][20], 2);
    assert_eq!(callers[1]["recent"].as_array().unwrap().len(), 2);
    assert_eq!(body["recent"].as_array().unwrap().len(), 5);
    assert_eq!(body["recent"][0]["caller"], tester);
    assert!(body["p95Ms"].is_i64());

    assert_eq!(get(None).await.status(), reqwest::StatusCode::UNAUTHORIZED);
}
