mod activity;
pub mod foundry;
mod journeys;
pub mod transforms;

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use arrow_ipc::writer::StreamWriter;
use duckdb::Connection;
use serde_json::{Value, json};

pub const SNAPSHOT: i64 = 667;

pub const TOO_LARGE: &str =
    "SQL request exceeds the 2 MiB JSON body limit. Shorten the SQL or send fewer parameters.";

#[derive(Clone)]
struct StubError {
    status: u16,
    content_type: &'static str,
    body: String,
}

type Reply = Box<dyn FnOnce() -> std::io::Result<()> + Send>;

#[derive(Default)]
struct Responses {
    refusals: Mutex<std::collections::HashMap<String, StubError>>,
    held: Mutex<Option<mpsc::Sender<Reply>>>,
}

pub struct FakeService {
    pub url: String,
    pub transforms: Arc<transforms::Fake>,
    feed: Arc<journeys::Feed>,
    responses: Arc<Responses>,
}

impl FakeService {
    #[cfg(test)]
    pub fn hold_next_query(&self) -> mpsc::Receiver<Reply> {
        let (send, receive) = mpsc::channel();
        *self.responses.held.lock().unwrap() = Some(send);
        receive
    }

    pub fn refuse(&self, label: &str, status: u16, message: &str) {
        self.responses.refusals.lock().unwrap().insert(
            label.into(),
            StubError {
                status,
                content_type: "application/json",
                body: json!({"error": message}).to_string(),
            },
        );
    }

    pub fn refuse_text(&self, label: &str, status: u16, message: &str) {
        self.responses.refusals.lock().unwrap().insert(
            label.into(),
            StubError {
                status,
                content_type: "text/plain; charset=utf-8",
                body: message.into(),
            },
        );
    }

    pub fn recover(&self, label: &str) {
        self.responses.refusals.lock().unwrap().remove(label);
    }
}

const LAKE: &str = r#"
SET TimeZone = 'UTC';
ATTACH ':memory:' AS lake;
USE lake;
CREATE TABLE invoices AS
SELECT
    'inv-' || lpad(i::VARCHAR, 6, '0') AS invoice_id,
    ['web', 'store', 'phone', 'partner'][i % 4 + 1] AS channel,
    ((i % 97 + 1) / 4.0)::DECIMAL(20,10) AS fee_usd,
    i % 3 = 0 AS is_paid,
    TIMESTAMPTZ '2026-12-01 00:00:00+00' + to_seconds(i * 37) AS issued_at,
    800 + (i * 7919) % 40000 AS subtotal_cents,
    CASE WHEN i % 11 = 0 THEN NULL ELSE 50 + (i * 131) % 3000 END AS tax_cents,
    ['paid', 'open', 'overdue'][i % 3 + 1] AS status,
    'cust_' || (i // 40) AS customer_id
FROM range(4000) t(i);
CREATE TABLE invoice_lines AS
SELECT 'inv-' || lpad((i // 5)::VARCHAR, 6, '0') AS invoice_id, ['product', 'service'][i % 2 + 1] AS kind,
    (i % 5)::INTEGER AS line_index, 'line-' || i AS line_id
FROM range(20000) t(i);
CREATE TABLE load_progress (pipeline VARCHAR, snapshot_id BIGINT, listing_started_at TIMESTAMPTZ, completed_at TIMESTAMPTZ);
INSERT INTO load_progress VALUES
    ('shop/invoices', 666, '2026-12-06 02:30:33+00', '2026-12-06 02:30:54+00'),
    ('shop/payments', 661, '2026-12-06 02:22:10+00', '2026-12-06 02:22:31+00');
CREATE VIEW sales_by_channel AS SELECT channel, count(*) AS sales FROM invoices GROUP BY ALL;
CREATE TABLE "select" (x INTEGER);
INSERT INTO "select" VALUES (1);
CREATE SCHEMA finance;
CREATE TABLE finance.finance_payments AS
SELECT 'pay-' || i AS payment_id, 'approved' AS approval_status, '{"reason": "refund"}'::JSON AS notes,
    TIMESTAMPTZ '2026-11-29 00:00:00+00' - to_minutes(i) AS paid_at
FROM range(300) t(i);
"#;

pub fn start() -> FakeService {
    start_on(TcpListener::bind("127.0.0.1:0").unwrap())
}

pub fn start_on(listener: TcpListener) -> FakeService {
    start_with(listener, "")
}

pub fn start_with(listener: TcpListener, extra: &str) -> FakeService {
    start_observed(listener, extra, |_| {})
}

pub fn start_observed(listener: TcpListener, extra: &str, on_response: fn(&str)) -> FakeService {
    let lake = Connection::open_in_memory().unwrap();
    lake.execute_batch(LAKE).unwrap();
    lake.execute_batch(extra).unwrap();
    serve_lake(listener, lake, on_response)
}

pub fn serve_lake(listener: TcpListener, lake: Connection, on_response: fn(&str)) -> FakeService {
    let lake = Arc::new(Mutex::new(lake));
    let url = format!("http://{}", listener.local_addr().unwrap());
    let responses = Arc::new(Responses::default());
    let replies = responses.clone();
    let feed = Arc::new(journeys::Feed::default());
    let events = feed.clone();
    let transforms = Arc::new(transforms::Fake::default());
    let fake = transforms.clone();
    let historical: bool = lake
        .lock()
        .unwrap()
        .query_row(
            "SELECT type = 'ducklake' FROM duckdb_databases() WHERE database_name = 'lake'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let conn = lake.lock().unwrap().try_clone().unwrap();
            conn.execute_batch("USE lake; SET TimeZone = 'UTC';")
                .unwrap();
            let replies = replies.clone();
            let feed = events.clone();
            let fake = fake.clone();
            std::thread::spawn(move || {
                _ = serve(
                    stream,
                    conn,
                    on_response,
                    &replies,
                    (&feed, &fake),
                    historical,
                )
            });
        }
    });
    FakeService {
        url,
        transforms,
        responses,
        feed,
    }
}

fn serve(
    mut stream: TcpStream,
    conn: Connection,
    on_response: fn(&str),
    responses: &Responses,
    (feed, fake): (&journeys::Feed, &transforms::Fake),
    historical: bool,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let health = request_line.starts_with("GET /healthz ");
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let mut target = request_line.split_whitespace();
    let method = target.next().unwrap_or_default();
    let path = target.next().unwrap_or_default();
    if method == "GET" && path == "/activity" {
        drop(conn);
        return activity::route(&mut stream);
    }
    if path.starts_with("/transforms") {
        drop(conn);
        if let Some(refused) = responses.refusals.lock().unwrap().get(path).cloned() {
            return write!(
                stream,
                "HTTP/1.1 {} Error\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                refused.status,
                refused.content_type,
                refused.body.len(),
                refused.body
            );
        }
        return fake.route(&mut stream, method, path, &request);
    }
    if path.starts_with("/journeys") {
        drop(conn);
        return feed.route(&mut stream, method, path, &request);
    }
    if method == "GET" && path == "/context" {
        let count: u64 = conn
            .query_row("SELECT count(*) FROM invoices", [], |r| r.get(0))
            .unwrap();
        let context = json!({"snapshotId": SNAPSHOT, "tables": [{
            "schema": "main", "name": "invoices", "rowCount": count, "updatedAt": null,
            "columns": [{"name": "status", "type": "VARCHAR", "samples": ["paid", "open", "overdue"]}]
        }]});
        return journeys::json_response(&mut stream, 200, &context);
    }
    let label = if health {
        "/healthz"
    } else {
        request["label"].as_str().unwrap_or_default()
    };
    if let Some(StubError {
        status,
        content_type,
        body,
    }) = responses.refusals.lock().unwrap().get(label).cloned()
    {
        return write!(
            stream,
            "HTTP/1.1 {status} Error\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
    }
    if health {
        return write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
        );
    }
    let sql = request["sql"].as_str().unwrap_or_default();
    let max_rows = request["maxRows"].as_u64().unwrap_or(100_000) as usize;
    let step = match feed.start_step(&request) {
        Ok(step) => step,
        Err((code, error)) => {
            return journeys::json_response(&mut stream, code, &json!({"error":error}));
        }
    };
    let start = std::time::Instant::now();
    let snapshot = if historical {
        conn.query_row(
            "SELECT id FROM ducklake_current_snapshot('lake')",
            [],
            |r| r.get(0),
        )
        .unwrap()
    } else {
        SNAPSHOT
    };
    let params: Vec<duckdb::types::Value> = request["params"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| match v {
            Value::Null => duckdb::types::Value::Null,
            Value::Bool(b) => duckdb::types::Value::Boolean(*b),
            Value::Number(n) if n.is_i64() => duckdb::types::Value::BigInt(n.as_i64().unwrap()),
            Value::Number(n) => duckdb::types::Value::Double(n.as_f64().unwrap()),
            Value::String(s) => duckdb::types::Value::Text(s.clone()),
            other => duckdb::types::Value::Text(other.to_string()),
        })
        .collect();
    let (status, content_type, truncated, body) = match run(&conn, sql, params, max_rows) {
        Ok((ipc, truncated)) => {
            let arrow = request["format"] == "arrow";
            if step.is_some() || !arrow {
                let (count, columns, rows) =
                    journeys::rows(&ipc, arrow).map_err(std::io::Error::other)?;
                if let Some(started) = &step {
                    feed.finish(started, json!({
                        "firstRows": {"columns":columns, "rows":journeys::preview(&rows)}, "rowCount": count, "snapshotId": snapshot,
                        "ms": start.elapsed().as_millis(), "cached": false, "error": null
                    }));
                }
                if !arrow {
                    let mut response = json!({"snapshotId":snapshot,"columns":columns,"rows":rows,"cached":false,"truncated":truncated});
                    if let Some(started) = &step {
                        response["stepId"] = started["id"].clone();
                        response["step"] = started["step"].clone();
                    }
                    return journeys::json_response(&mut stream, 200, &response);
                }
            }
            (
                "200 OK",
                "application/vnd.apache.arrow.stream",
                truncated,
                ipc,
            )
        }
        Err(e) => {
            if let Some(started) = &step {
                feed.finish(
                    started,
                    json!({"firstRows":null,"rowCount":0,"error":e.to_string()}),
                );
            }
            let error = json!({ "error": e.to_string(), "traceId": "fake" });
            (
                "400 Bad Request",
                "application/json",
                false,
                error.to_string().into_bytes(),
            )
        }
    };
    let step_headers = step
        .map(|s| {
            format!(
                "mallard-step-id: {}\r\nmallard-step: {}\r\n",
                s["id"].as_str().unwrap(),
                s["step"]
            )
        })
        .unwrap_or_default();
    on_response(sql);
    let mut reply = move || {
        write!(
            stream,
            "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n\
         {step_headers}mallard-snapshot-id: {snapshot}\r\nmallard-cached: false\r\nmallard-truncated: {truncated}\r\n\
         connection: close\r\n\r\n",
            body.len()
        )?;
        stream.write_all(&body)
    };
    if label == "mallard-desktop"
        && let Some(held) = responses.held.lock().unwrap().take()
    {
        _ = held.send(Box::new(reply));
        return Ok(());
    }
    reply()
}

fn run(
    conn: &Connection,
    sql: &str,
    params: Vec<duckdb::types::Value>,
    max_rows: usize,
) -> anyhow::Result<(Vec<u8>, bool)> {
    let mut statement = conn.prepare(sql)?;
    let batches = statement.stream_arrow(duckdb::params_from_iter(params))?;
    let mut writer = StreamWriter::try_new(Vec::new(), &batches.get_schema())?;
    let (mut rows, mut truncated) = (0, false);
    for batch in batches {
        let batch = batch?;
        if rows + batch.num_rows() > max_rows {
            writer.write(&batch.slice(0, max_rows - rows))?;
            truncated = true;
            break;
        }
        rows += batch.num_rows();
        writer.write(&batch)?;
    }
    writer.finish()?;
    Ok((writer.into_inner()?, truncated))
}
