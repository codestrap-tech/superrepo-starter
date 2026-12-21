use std::sync::Arc;

use arrow_array::{Int32Array, RecordBatch, cast::AsArray, types::Int32Type};
use arrow_flight::{
    FlightDescriptor, FlightInfo, Ticket,
    flight_service_client::FlightServiceClient,
    sql::{
        CommandGetDbSchemas, CommandGetTables, CommandStatementQuery, ProstMessageExt, SqlInfo,
        client::FlightSqlServiceClient,
    },
};
use futures::TryStreamExt;
use mallard_protocol::{SQL_TYPE_KEY, STEP_HEADER, STEP_ID_HEADER};
use prost::Message;
use serde_json::{Value, json};
use tonic::{Code, Request, transport::Channel};

use crate::support::{LOGIN, Postgres, QueryProcess, ReadFixture};

fn login(channel: Channel) -> FlightSqlServiceClient<Channel> {
    let mut client = FlightSqlServiceClient::new(channel);
    client.set_header("tailscale-user-login", LOGIN);
    client
}

fn grant(channel: Channel, denied: &[&str]) -> FlightSqlServiceClient<Channel> {
    let mut client = FlightSqlServiceClient::new(channel);
    client.set_header(
        "tailscale-app-capabilities",
        json!({"codestrap.me/cap/mallard":[
            {"caller":"fixture-agent","scopes":["query"],"denySchemas":denied}
        ]})
        .to_string(),
    );
    client
}

fn ticket(info: &FlightInfo) -> Ticket {
    info.endpoint[0].ticket.clone().unwrap()
}

async fn fetch(
    client: &mut FlightSqlServiceClient<Channel>,
    info: &FlightInfo,
) -> Vec<RecordBatch> {
    client
        .do_get(ticket(info))
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap()
}

async fn channel(server: &QueryProcess) -> Channel {
    Channel::from_shared(server.http.clone())
        .unwrap()
        .connect()
        .await
        .unwrap()
}

fn statement(sql: &str) -> Request<FlightDescriptor> {
    let cmd = CommandStatementQuery {
        query: sql.to_owned(),
        transaction_id: None,
    };
    let mut req = Request::new(FlightDescriptor::new_cmd(cmd.as_any().encode_to_vec()));
    req.metadata_mut()
        .insert("tailscale-user-login", LOGIN.parse().unwrap());
    req
}

#[tokio::test]
async fn catalog_and_tickets_follow_the_current_identity() {
    let fixture = ReadFixture::get().await;
    let ch = channel(&fixture.query).await;
    let mut allowed = grant(ch.clone(), &[]);
    let mut restricted = grant(ch.clone(), &["main"]);
    let mut anonymous = FlightServiceClient::new(ch.clone());
    let cmd = arrow_flight::sql::CommandGetCatalogs {};
    let response = anonymous
        .get_flight_info(FlightDescriptor::new_cmd(cmd.as_any().encode_to_vec()))
        .await;
    assert_eq!(response.unwrap_err().code(), Code::Unauthenticated);
    let mut invalid_grant = Request::new(FlightDescriptor::new_cmd(cmd.as_any().encode_to_vec()));
    invalid_grant.metadata_mut().insert(
        "tailscale-app-capabilities",
        r#"{"codestrap.me/cap/mallard":[{"caller":"publisher","scopes":["publish"]}]}"#
            .parse()
            .unwrap(),
    );
    assert_eq!(
        anonymous
            .get_flight_info(invalid_grant)
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );

    let info = allowed.get_catalogs().await.unwrap();
    assert_eq!(
        fetch(&mut allowed, &info).await[0]
            .column(0)
            .as_string::<i32>()
            .value(0),
        "lake"
    );
    let schemas = CommandGetDbSchemas {
        catalog: Some("lake".into()),
        db_schema_filter_pattern: Some("ma%".into()),
    };
    let info = allowed.get_db_schemas(schemas.clone()).await.unwrap();
    assert_eq!(
        fetch(&mut allowed, &info).await[0]
            .column(1)
            .as_string::<i32>()
            .value(0),
        "main"
    );
    assert_eq!(
        restricted
            .get_db_schemas(schemas)
            .await
            .unwrap()
            .total_records,
        0
    );
    let tables = CommandGetTables {
        catalog: Some("lake".into()),
        db_schema_filter_pattern: Some("main".into()),
        table_name_filter_pattern: Some("sample%".into()),
        table_types: vec!["TABLE".into()],
        include_schema: true,
    };
    let info = allowed.get_tables(tables.clone()).await.unwrap();
    let batches = fetch(&mut allowed, &info).await;
    assert_eq!(
        batches[0].column(2).as_string::<i32>().value(0),
        "sample_calls"
    );
    let field_bytes = batches[0].column(4).as_binary::<i32>().value(0);
    let table_schema = duckdb::arrow::datatypes::Schema::try_from(arrow_flight::IpcMessage(
        field_bytes.to_vec().into(),
    ))
    .unwrap();
    assert_eq!(table_schema.field(0).metadata()[SQL_TYPE_KEY], "VARCHAR");
    assert_eq!(
        restricted.get_tables(tables).await.unwrap().total_records,
        0
    );
    let types = allowed.get_table_types().await.unwrap();
    assert_eq!(
        fetch(&mut allowed, &types).await[0]
            .column(0)
            .as_string::<i32>()
            .value(0),
        "TABLE"
    );
    let info = allowed
        .get_sql_info(vec![SqlInfo::FlightSqlServerReadOnly])
        .await
        .unwrap();
    assert_eq!(info.total_records, 1);

    let sql = "SELECT model FROM sample_calls ORDER BY id";
    let info = allowed.execute(sql.into(), None).await.unwrap();
    assert!(restricted.do_get(ticket(&info)).await.is_err());
    assert!(login(ch).do_get(ticket(&info)).await.is_err());
    assert_eq!(fetch(&mut allowed, &info).await[0].num_rows(), 3);
    assert!(
        restricted
            .execute(sql.into(), None)
            .await
            .unwrap_err()
            .to_string()
            .contains("main")
    );
    assert!(restricted.prepare(sql.into(), None).await.is_err());

    let prepare = arrow_flight::sql::ActionCreatePreparedStatementRequest {
        query: sql.into(),
        transaction_id: None,
    };
    let action = arrow_flight::Action {
        r#type: "CreatePreparedStatement".into(),
        body: prepare.as_any().encode_to_vec().into(),
    };
    let result = allowed
        .do_action(action)
        .await
        .unwrap()
        .message()
        .await
        .unwrap()
        .unwrap();
    let response: arrow_flight::sql::ActionCreatePreparedStatementResult =
        arrow_flight::sql::Any::decode(result.body)
            .unwrap()
            .unpack()
            .unwrap()
            .unwrap();
    let prepared = arrow_flight::sql::CommandPreparedStatementQuery {
        prepared_statement_handle: response.prepared_statement_handle,
    };
    let mut req = Request::new(FlightDescriptor::new_cmd(prepared.as_any().encode_to_vec()));
    req.metadata_mut()
        .insert("tailscale-user-login", LOGIN.parse().unwrap());
    assert_eq!(
        anonymous.get_flight_info(req).await.unwrap_err().code(),
        Code::NotFound
    );
}

#[tokio::test]
async fn reads_and_bound_parameters_share_limits_audit_and_journeys() {
    let (pg, db) = Postgres::service_store().await;
    let server = QueryProcess::with_private_store(
        &pg,
        &[
            ("MALLARD_READ_TIMEOUT", "750ms"),
            ("MALLARD_DUCKDB_THREADS", "1"),
            ("MALLARD_READ_MAX_ROWS", "4"),
            ("MALLARD_READ_MAX_BYTES", "16384"),
        ],
        None,
    )
    .await;
    let ch = channel(&server).await;
    let id = server
        .client
        .post(format!("{}/journeys", server.http))
        .header("tailscale-user-login", LOGIN)
        .json(&json!({"question":"Which sample models were used?"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut raw = FlightServiceClient::new(ch.clone());
    let mut req = statement("SELECT model AS n, 7 AS n, NULL AS z FROM sample_calls ORDER BY id");
    req.metadata_mut().insert("journeyid", id.parse().unwrap());
    let response = raw.get_flight_info(req).await.unwrap();
    let step_id = response
        .metadata()
        .get(STEP_ID_HEADER)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(response.metadata().get(STEP_HEADER).unwrap(), "1");
    let mut client = login(ch);
    client.set_header("journeyid", id.clone());
    let info = response.into_inner();
    let advertised = info.clone().try_decode_schema().unwrap();
    assert_eq!(advertised.field(2).metadata()[SQL_TYPE_KEY], "NULL");
    for _ in 0..2 {
        let batches = fetch(&mut client, &info).await;
        let schema = batches[0].schema();
        assert_eq!(
            (
                schema.field(0).name().as_str(),
                schema.field(1).name().as_str()
            ),
            ("n", "n")
        );
        assert_eq!(schema.field(0).metadata()[SQL_TYPE_KEY], "VARCHAR");
        assert_eq!(schema.field(1).metadata()[SQL_TYPE_KEY], "INTEGER");
        assert_eq!(schema.field(2).metadata()[SQL_TYPE_KEY], "NULL");
        assert_eq!(batches.iter().map(RecordBatch::num_rows).sum::<usize>(), 3);
    }
    let mut prepared = client
        .prepare(
            "SELECT CAST(? AS INTEGER) + 1 AS answer, NULL AS z".into(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        prepared.dataset_schema().unwrap().field(1).metadata()[SQL_TYPE_KEY],
        "NULL"
    );
    let schema = Arc::new(prepared.parameter_schema().unwrap().clone());
    for n in [7, 9] {
        prepared
            .set_parameters(
                RecordBatch::try_new(schema.clone(), vec![Arc::new(Int32Array::from(vec![n]))])
                    .unwrap(),
            )
            .unwrap();
        let info = prepared.execute().await.unwrap();
        assert_eq!(
            fetch(&mut client, &info).await[0]
                .column(0)
                .as_primitive::<Int32Type>()
                .value(0),
            n + 1
        );
    }
    prepared.close().await.unwrap();
    let steps = server
        .client
        .get(format!("{}/journeys/{id}", server.http))
        .header("tailscale-user-login", LOGIN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["steps"]
        .clone();
    assert_eq!(steps.as_array().unwrap().len(), 3);
    assert_eq!(steps[0]["id"], step_id);
    assert_eq!(steps[0]["firstRows"]["rows"][0], json!(["m1", 7, null]));
    assert_eq!(steps[1]["params"], json!([7]));
    assert_eq!(steps[2]["params"], json!([9]));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM query_log WHERE journey_id=$1")
        .bind(uuid::Uuid::parse_str(&id).unwrap())
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count, 3);

    for (sql, code, message) in [
        (
            "DELETE FROM sample_calls",
            Code::PermissionDenied,
            "read-only",
        ),
        (
            "SELECT i FROM range(5) t(i)",
            Code::ResourceExhausted,
            "the result has more than 4 rows",
        ),
        (
            "SELECT repeat('a',20000)",
            Code::ResourceExhausted,
            "the result is larger than 16384 bytes",
        ),
        (
            "SELECT sum(hash(i)) FROM range(1000000000000) t(i)",
            Code::DeadlineExceeded,
            "read timeout",
        ),
        (
            "SELECT missing FROM sample_calls",
            Code::InvalidArgument,
            "missing",
        ),
    ] {
        let err = raw.get_flight_info(statement(sql)).await.unwrap_err();
        assert_eq!(err.code(), code, "{err}");
        assert!(err.message().contains(message), "{err}");
    }
}
