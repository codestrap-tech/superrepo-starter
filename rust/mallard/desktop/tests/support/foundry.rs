use std::{
    collections::HashMap,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
};

use duckdb::Connection;
use serde_json::{Value, json};

pub const TOKEN: &str = "synthetic-foundry-token";

const SHOP: &str = r#"
CREATE TABLE orders AS
SELECT i AS id, ['ada', 'grace', 'alan'][i % 3 + 1] AS customer, (i * 1.5)::DOUBLE AS total
FROM range(12) t(i);
CREATE TABLE events AS SELECT i AS id, 'click' AS kind FROM range(137) t(i);
CREATE TABLE customers AS SELECT i AS id, 'Ada' AS name FROM range(110) t(i);
CREATE TABLE returns AS SELECT i AS order_id, 'damaged' AS reason FROM range(4) t(i);
"#;

const TABLES: [(&str, &str); 3] = [
    ("`/Demo/Shop/orders`", "orders"),
    ("`/Demo/Shop/raw/events`", "events"),
    ("`/Demo/Shop/returns`", "returns"),
];

fn resource(rid: &str, name: &str, path: &str, kind: &str) -> Value {
    json!({
        "rid": rid, "displayName": name, "path": path, "type": kind,
        "projectRid": "ri.compass.main.folder.shop", "trashStatus": "NOT_TRASHED",
    })
}

fn children(rid: &str) -> Option<Value> {
    Some(match rid {
        "ri.compass.main.folder.demo" => json!([resource(
            "ri.compass.main.folder.shop",
            "Shop",
            "/Demo/Shop",
            "COMPASS_FOLDER"
        )]),
        "ri.compass.main.folder.shop" => json!([
            resource(
                "ri.compass.main.folder.raw",
                "raw",
                "/Demo/Shop/raw",
                "COMPASS_FOLDER"
            ),
            resource(
                "ri.foundry.main.dataset.orders",
                "orders",
                "/Demo/Shop/orders",
                "FOUNDRY_DATASET"
            ),
            resource(
                "ri.tables.main.table.returns",
                "returns",
                "/Demo/Shop/returns",
                "TABLES_TABLE"
            ),
        ]),
        "ri.compass.main.folder.raw" => json!([
            resource(
                "ri.foundry.main.dataset.archive",
                "archive",
                "/Demo/Shop/raw/archive",
                "FOUNDRY_DATASET"
            ),
            resource(
                "ri.foundry.main.dataset.events",
                "events",
                "/Demo/Shop/raw/events",
                "FOUNDRY_DATASET"
            )
        ]),
        _ => return None,
    })
}

fn schema(rid: &str) -> Option<Value> {
    let fields = match rid {
        "ri.foundry.main.dataset.orders" => json!([
            {"name": "id", "type": "LONG", "nullable": false},
            {"name": "customer", "type": "STRING", "nullable": true},
            {"name": "total", "type": "DOUBLE", "nullable": true},
        ]),
        "ri.foundry.main.dataset.events" => json!([
            {"name": "id", "type": "LONG", "nullable": false},
            {"name": "kind", "type": "STRING", "nullable": true},
        ]),
        _ => return None,
    };
    Some(json!({"branchName": "master", "schema": {"fieldSchemaList": fields}}))
}

pub fn start() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let shop = Connection::open_in_memory().unwrap();
    shop.execute_batch(SHOP).unwrap();
    let shop = Arc::new(Mutex::new(shop));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    let results: Arc<Results> = Arc::default();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (shop, results) = (shop.clone(), results.clone());
            let log = log.clone();
            std::thread::spawn(move || _ = serve(stream, &shop, &results, &log));
        }
    });
    (url, requests)
}

type Results = Mutex<HashMap<String, Result<Vec<u8>, String>>>;

fn serve(
    mut stream: TcpStream,
    shop: &Mutex<Connection>,
    results: &Results,
    log: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let (mut length, mut authorized) = (0, false);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line == "\r\n" || line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap_or(0);
        } else if name.eq_ignore_ascii_case("authorization") {
            authorized = value.trim() == format!("Bearer {TOKEN}");
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let mut target = first.split_whitespace();
    let (method, path) = (
        target.next().unwrap_or_default(),
        target.next().unwrap_or_default(),
    );
    let path = path.strip_prefix("/api/v2/").unwrap_or(path);
    let (route, query) = path.split_once('?').unwrap_or((path, ""));
    let parts: Vec<&str> = route.split('/').collect();
    if !authorized {
        return reply(
            &mut stream,
            401,
            &json!({"errorCode":"UNAUTHORIZED","errorName":"MissingCredentials"}),
        );
    }
    log.lock().unwrap().push(path.to_owned());
    let customer = json!({"displayName":"Customer","apiName":"Customer","rid":"ri.ontology.main.object-type.customer","properties":{"id":{"dataType":{"type":"long"}},"name":{"dataType":{"type":"string"}}}});
    let not_found = json!({"errorCode":"NOT_FOUND","errorName":"ResourceNotFound","parameters":{}});
    match (method, parts.as_slice()) {
        ("GET", ["filesystem", "spaces"]) => reply(
            &mut stream,
            200,
            &json!({"data": [{"rid": "ri.compass.main.folder.demo", "displayName": "Demo", "path": "/Demo"}]}),
        ),
        ("GET", ["filesystem", "resources", "getByPath"])
            if decode(query).contains("path=/Demo/Shop/raw/events") =>
        {
            reply(
                &mut stream,
                200,
                &children("ri.compass.main.folder.raw").unwrap()[1],
            )
        }
        ("GET", ["ontologies"]) => reply(
            &mut stream,
            200,
            &json!({"data":[{"displayName":"Commerce","apiName":"commerce","rid":"ri.ontology.main.ontology.commerce"}]}),
        ),
        (
            "GET",
            [
                "ontologies",
                "ri.ontology.main.ontology.commerce",
                "objectTypes",
            ],
        ) => reply(&mut stream, 200, &json!({"data":[customer]})),
        (
            "GET",
            [
                "ontologies",
                "ri.ontology.main.ontology.commerce",
                "objectTypes",
                "Customer",
            ],
        ) => reply(&mut stream, 200, &customer),
        ("GET", ["filesystem", "folders", rid, "children"]) => match children(rid) {
            Some(data) if *rid == "ri.compass.main.folder.shop" => {
                if decode(query).contains("pageToken=next+/=") {
                    reply(&mut stream, 200, &json!({"data":[data[1],data[0]]}))
                } else {
                    reply(
                        &mut stream,
                        200,
                        &json!({"data":[data[2]],"nextPageToken":"next+/="}),
                    )
                }
            }
            Some(data) => reply(&mut stream, 200, &json!({ "data": data })),
            None => reply(&mut stream, 404, &not_found),
        },
        ("GET", ["datasets", rid, "getSchema"]) => match schema(rid) {
            Some(schema) => reply(&mut stream, 200, &schema),
            None => reply(&mut stream, 404, &not_found),
        },
        ("POST", ["sqlQueries", "executeOntology"]) if query == "preview=true" => {
            let request: Value = serde_json::from_slice(&body).unwrap();
            let sql = request["query"]
                .as_str()
                .unwrap()
                .replace("`ri.ontology.main.object-type.customer`", "customers");
            let conn = shop.lock().unwrap().try_clone().unwrap();
            let (ipc, _) = super::run(&conn, &sql, vec![], usize::MAX).unwrap();
            arrow(&mut stream, &ipc)
        }
        ("POST", ["sqlQueries", "execute"]) => {
            let request: Value = serde_json::from_slice(&body).unwrap_or_default();
            let mut sql = request["query"].as_str().unwrap_or_default().to_owned();
            for (path, table) in TABLES {
                sql = sql.replace(path, table);
            }
            let conn = shop.lock().unwrap().try_clone().unwrap();
            let outcome = super::run(&conn, &sql, vec![], usize::MAX)
                .map(|(mut ipc, _)| {
                    ipc.push(b'E');
                    ipc
                })
                .map_err(|e| e.to_string());
            let mut results = results.lock().unwrap();
            let id = format!("query+{}/x=", results.len() + 1);
            let status = match &outcome {
                Ok(_) => json!({"type": "running", "queryId": id}),
                Err(error) => json!({"type": "failed", "errorMessage": error}),
            };
            results.insert(id, outcome);
            reply(&mut stream, 200, &status)
        }
        ("GET", ["sqlQueries", id, operation]) => {
            let id = decode(id);
            let results = results.lock().unwrap();
            match (results.get(&id), *operation) {
                (Some(_), "getStatus") => reply(
                    &mut stream,
                    200,
                    &json!({"type": "succeeded", "queryId": id}),
                ),
                (Some(Ok(ipc)), "getResults") => arrow(&mut stream, ipc),
                _ => reply(&mut stream, 404, &not_found),
            }
        }
        ("POST", ["sqlQueries", _, "cancel"]) => reply(&mut stream, 200, &json!({})),
        _ => reply(&mut stream, 404, &not_found),
    }
}

fn decode(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&segment[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn reply(stream: &mut TcpStream, status: u16, body: &Value) -> std::io::Result<()> {
    let body = body.to_string();
    write!(
        stream,
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn arrow(stream: &mut TcpStream, ipc: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/octet-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        ipc.len()
    )?;
    stream.write_all(ipc)
}
