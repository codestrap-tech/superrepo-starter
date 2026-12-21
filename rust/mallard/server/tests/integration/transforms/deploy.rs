use super::super::support::{LOGIN, Lake, QueryProcess};
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn plans_are_read_only_and_a_stale_member_prevents_every_write() {
    let lake = Lake::empty().await;
    drop(lake.writer());
    let query = QueryProcess::start_with(&lake, &[("MALLARD_ADMINS", LOGIN)]).await;
    let url = format!("{}/transforms", query.http);
    let plan = |body: &Value| {
        query
            .client
            .post(format!("{url}/plan"))
            .header("Tailscale-User-Login", LOGIN)
            .json(body)
            .send()
    };
    let apply = |specs: &Value, changes: &Value| {
        query
            .client
            .put(&url)
            .header("Tailscale-User-Login", LOGIN)
            .json(&json!({"transforms":specs,"plan":changes}))
            .send()
    };
    let mut specs = json!([{
        "project":"test", "name":"first", "lakeSchema":"main", "schedule":{"mode":"manual"},
        "sql":"CREATE OR REPLACE TABLE first_table AS SELECT 1 AS i", "checks":[]
    },{
        "project":"test", "name":"second", "lakeSchema":"main", "schedule":{"mode":"manual"},
        "sql":"CREATE OR REPLACE TABLE second_table AS SELECT * FROM first_table", "checks":[]
    }]);
    let proposed: Value = plan(&specs)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(proposed[1]["changes"], json!(["create"]));
    let saved = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM transform_versions").fetch_one(&lake.db)
    };
    assert_eq!(saved().await.unwrap(), 0);
    apply(&specs, &proposed)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(saved().await.unwrap(), 2);
    specs[0]["sql"] = json!("CREATE OR REPLACE TABLE first_table AS SELECT 1 AS i\n");
    let unchanged: Value = plan(&specs)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unchanged[0]["changes"], json!([]));
    apply(&specs, &unchanged)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(saved().await.unwrap(), 2);
    specs[0]["schedule"] = json!({"mode":"every","seconds":100});
    specs[1]["checks"] = json!([{"name":"keys","severity":"error","sql":"select * from second_table where i is null"}]);
    let update: Value = plan(&specs)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(update[0]["changes"], json!(["schedule"]));
    assert_eq!(update[1]["changes"], json!(["checks"]));
    let mut stale = update.clone();
    stale[1]["version"] = json!(9);
    assert_eq!(apply(&specs, &stale).await.unwrap().status(), 409);
    assert_eq!(saved().await.unwrap(), 2);
    apply(&specs, &update)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(saved().await.unwrap(), 4);
    let only_first = json!([specs[0]]);
    let unchanged: Value = plan(&only_first)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unchanged[0]["changes"], json!([]));
    assert_eq!(unchanged[0]["version"], 2);
    apply(&only_first, &unchanged)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM transforms")
            .fetch_one(&lake.db)
            .await
            .unwrap(),
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn live_account_mismatch_blocks_a_plan_and_direct_registration() {
    let lake = Lake::empty().await;
    drop(lake.writer());
    sqlx::query("INSERT INTO transform_sources VALUES ('example','r2','input',repeat('a',32))")
        .execute(&lake.db)
        .await
        .unwrap();
    let query = QueryProcess::start_with(&lake, &[("MALLARD_ADMINS", LOGIN)]).await;
    let url = format!("{}/transforms", query.http);
    let mut source = super::paired().spec;
    let binding = source.source.as_mut().unwrap();
    binding.kind = mallard_protocol::transforms::SourceKind::R2;
    binding.account_id = Some("b".repeat(32));
    binding.connection = "input".into();
    binding.bucket = "example".into();
    let request = |r: reqwest::RequestBuilder| r.header("Tailscale-User-Login", LOGIN);
    let proposed: Value = request(query.client.post(format!("{url}/plan")))
        .json(&[&source])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(proposed[0]["blocked"].as_array().unwrap().len(), 1);
    assert_eq!(
        request(query.client.put(&url))
            .json(&json!({"transforms":[source],"plan":proposed}))
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    assert_eq!(
        request(query.client.post(&url))
            .json(&source)
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    source.source.as_mut().unwrap().account_id = Some("a".repeat(32));
    request(query.client.post(&url))
        .json(&source)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT definition #>> '{spec,source,accountId}' FROM transform_versions"
        )
        .fetch_one(&lake.db)
        .await
        .unwrap(),
        "a".repeat(32)
    );
}
