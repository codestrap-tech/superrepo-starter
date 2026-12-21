use std::{
    net::TcpStream,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use serde_json::{Value, json};

use super::journeys::json_response;

pub const ORDERS: &str = "shop/orders";

const AT: &str = "2026-12-06T02:30:00Z";

fn run(n: u8, transform: &str, state: &str, error: Option<&str>) -> Value {
    json!({
        "id": format!("00000000-0000-4000-8000-0000000000{n:02}"),
        "transform": transform, "version": 1, "state": state, "trigger": "upstream",
        "requestedBy": "scheduler", "upstream": ["shop/orders_load"],
        "queuedAt": AT, "startedAt": AT, "finishedAt": "2026-12-06T02:30:04Z",
        "snapshotId": (state=="succeeded").then_some(660), "filesLoaded": null, "rowsOut": 3, "warning": false, "error": error,
    })
}

fn summary(project: &str, name: &str, reads: &[&str], schedule: Value) -> Value {
    json!({
        "project": project, "name": name, "version": 1, "lakeSchema": project,
        "source": reads.is_empty().then(|| json!({
            "kind":"r2", "connection":"shop", "accountId":"a".repeat(32), "bucket":"shop-inbox", "prefixes":["orders/{yyyy}/{mm}/{dd}/", "returns/", "exchanges/"],
            "lookbackDays":3, "batchFiles":100
        })),
        "reads": reads, "outputs": [format!("{project}.{name}")], "schedule": schedule,
        "nextRunAt": "2026-12-06T03:00:00Z", "lastSuccessAt": AT, "warning": false,
        "blockedBy": [], "consecutiveFailures": 0, "activeRun": null,
        "lastRun": run(1, &format!("{project}/{name}"), "succeeded", None),
    })
}

pub struct Fake {
    transforms: Mutex<Vec<Value>>,
    runs_hidden: AtomicBool,
}

impl Default for Fake {
    fn default() -> Self {
        let mut failing = summary("events", "clean", &["events.raw"], json!({"mode":"after"}));
        failing["consecutiveFailures"] = json!(2);
        failing["lastRun"] = run(
            2,
            "events/clean",
            "failed",
            Some("Check ids returned rows."),
        );
        let mut totals = summary("shop", "totals", &["shop.orders"], json!({"mode":"manual"}));
        totals["outputs"] = json!(["shop.daily_totals", "shop.weekly_totals"]);
        let mut blocked = summary(
            "events",
            "sessions",
            &["events.clean"],
            json!({"mode":"after"}),
        );
        blocked["blockedBy"] = json!(["events/clean"]);
        let mut transforms = vec![
            summary(
                "shop",
                "orders_load",
                &[],
                json!({"mode":"every","seconds":600}),
            ),
            summary(
                "shop",
                "orders",
                &["shop.orders_load"],
                json!({"mode":"after"}),
            ),
            totals,
            failing,
            blocked,
        ];
        for t in &mut transforms {
            t["sql"] = json!(format!(
                "CREATE OR REPLACE TABLE {} AS SELECT 1 AS id",
                t["name"].as_str().unwrap()
            ));
        }
        Self {
            transforms: Mutex::new(transforms),
            runs_hidden: AtomicBool::new(false),
        }
    }
}

impl Fake {
    pub fn add_archive(&self) {
        let mut archive = summary("support", "archive", &[], json!({"mode":"manual"}));
        archive["outputs"] = json!(
            (1..=60)
                .map(|i| format!("support.archive_{i:02}"))
                .collect::<Vec<_>>()
        );
        archive["sql"] = json!("SELECT 1");
        archive["nextRunAt"] = Value::Null;
        self.transforms.lock().unwrap().push(archive);
    }

    pub fn bump(&self, id: &str) {
        let mut all = self.transforms.lock().unwrap();
        let t = all.iter_mut().find(|t| self::id(t) == id).unwrap();
        t["version"] = json!(t["version"].as_i64().unwrap() + 1);
    }

    pub fn sql(&self, id: &str) -> String {
        let all = self.transforms.lock().unwrap();
        let t = all.iter().find(|t| self::id(t) == id).unwrap();
        t["sql"].as_str().unwrap().to_owned()
    }

    #[cfg(test)]
    pub fn warn_on_ids(&self) {
        let mut all = self.transforms.lock().unwrap();
        let orders = all.iter_mut().find(|t| id(t) == ORDERS).unwrap();
        orders["warning"] = json!(true);
        orders["lastRun"]["warning"] = json!(true);
    }

    #[cfg(test)]
    pub fn failed_order_load(&self, recovered_listing: bool) {
        let mut all = self.transforms.lock().unwrap();
        let load = all
            .iter_mut()
            .find(|t| id(t) == "shop/orders_load")
            .unwrap();
        load["consecutiveFailures"] = json!(1);
        if recovered_listing {
            load["lastRun"]["filesLoaded"] = json!(0);
            load["lastRun"]["snapshotId"] = Value::Null;
        } else {
            load["lastRun"] = listing_failure();
        }
    }

    pub fn hide_runs(&self) {
        self.runs_hidden.store(true, Ordering::SeqCst);
    }

    pub(super) fn route(
        &self,
        stream: &mut TcpStream,
        method: &str,
        path: &str,
        body: &Value,
    ) -> std::io::Result<()> {
        let mut all = self.transforms.lock().unwrap();
        let parts: Vec<&str> = path
            .split('?')
            .next()
            .unwrap_or(path)
            .trim_start_matches("/transforms")
            .split('/')
            .skip(1)
            .collect();
        let hidden = self.runs_hidden.load(Ordering::SeqCst);
        if parts.is_empty() {
            let summaries: Vec<Value> = all.iter().map(|t| strip(t, hidden)).collect();
            return json_response(
                stream,
                200,
                &json!({"transforms": summaries, "canEdit": true, "canRun": !hidden,
                    "copies":[
                        {"destination":{"r2DataCatalog":{"target":"east","namespace":"retail"}}, "tables":["shop.orders_load"]},
                        {"destination":{"glue":{"database":"order_history"}}, "tables":["shop.orders_load","shop.daily_totals"]}
                    ]
                }),
            );
        }
        if hidden && parts.get(2) == Some(&"runs") && method == "GET" {
            return json_response(
                stream,
                403,
                &json!({"error": "This identity lacks the run scope."}),
            );
        }
        let id = format!("{}/{}", parts[0], parts.get(1).unwrap_or(&""));
        let Some(t) = all.iter_mut().find(|t| self::id(t) == id) else {
            return json_response(
                stream,
                404,
                &json!({"error": format!("Transform {id} was not found.")}),
            );
        };
        match (method, &parts[2..]) {
            ("GET", []) => json_response(stream, 200, &detail(t, hidden)),
            ("GET", ["runs"]) if t["lastRun"]["filesLoaded"] == 0 => {
                if path.contains("?cursor=") {
                    json_response(
                        stream,
                        200,
                        &json!({"runs":[listing_failure(), check_failure()], "nextCursor":null}),
                    )
                } else {
                    json_response(
                        stream,
                        200,
                        &json!({"runs":[t["lastRun"]], "nextCursor":t["lastRun"]["id"]}),
                    )
                }
            }
            ("GET", ["runs", id]) if listing_failure()["id"] == *id => {
                json_response(stream, 200, &json!({"run":listing_failure(),"steps":[]}))
            }
            ("GET", ["runs", id]) if check_failure()["id"] == *id => json_response(
                stream,
                200,
                &json!({"run":check_failure(),"steps":[{"name":"check ids","ms":4,"severity":"error","failed":true}]}),
            ),
            ("GET", ["runs"]) => json_response(
                stream,
                200,
                &json!({"runs": [t["lastRun"]], "nextCursor": null}),
            ),
            ("GET", ["runs", _]) => {
                let warn = t["warning"] == true;
                let failed = warn || t["lastRun"]["state"] == "failed";
                json_response(
                    stream,
                    200,
                    &json!({"run": t["lastRun"], "steps": [
                        {"name":"check ids","ms":5,"severity":if warn {"warn"} else {"error"},"failed":failed}
                    ]}),
                )
            }
            ("GET", ["preview"]) => json_response(
                stream,
                200,
                &json!({
                    "columns": [{"name": "id", "type": "INTEGER"}, {"name": "status", "type": "VARCHAR"}],
                    "rows": [[1, "placed"], [2, "shipped"], [3, null]], "cached": false, "truncated": false,
                }),
            ),
            ("POST", ["runs"]) => {
                let mut queued = t["lastRun"].clone();
                queued["state"] = json!("queued");
                queued["trigger"] = json!("manual");
                json_response(stream, 202, &queued)
            }
            ("PATCH", []) | ("PUT", ["schedule"]) => {
                let current = t["version"].as_i64().unwrap();
                let sent = body["version"].as_i64().unwrap_or_default();
                if sent != current {
                    return json_response(
                        stream,
                        409,
                        &json!({"error": format!(
                            "{id} is at version {current}, not {sent}. Reload it, reapply your change and save again."
                        )}),
                    );
                }
                if let Some(sql) = body.get("sql") {
                    t["sql"] = sql.clone();
                }
                if let Some(schedule) = body.get("schedule") {
                    t["schedule"] = schedule.clone();
                }
                t["version"] = json!(current + 1);
                json_response(stream, 200, &detail(t, hidden))
            }
            _ => json_response(stream, 404, &json!({"error": "Not found"})),
        }
    }
}

fn listing_failure() -> Value {
    run(
        3,
        "shop/orders_load",
        "failed",
        Some("list prefix orders/ in source: retries exhausted: operation timed out"),
    )
}

fn check_failure() -> Value {
    run(
        4,
        "shop/orders_load",
        "failed",
        Some("Check ids returned rows."),
    )
}

fn id(t: &Value) -> String {
    format!(
        "{}/{}",
        t["project"].as_str().unwrap(),
        t["name"].as_str().unwrap()
    )
}

fn strip(t: &Value, runs_hidden: bool) -> Value {
    let mut summary = t.clone();
    summary.as_object_mut().unwrap().remove("sql");
    if runs_hidden {
        summary["lastRun"] = Value::Null;
        summary["activeRun"] = Value::Null;
    }
    summary
}

fn detail(t: &Value, runs_hidden: bool) -> Value {
    json!({
        "summary": strip(t, runs_hidden), "sql": t["sql"],
        "checks": [{"name": "ids", "sql": "SELECT 'orders' AS table_name, id FROM orders GROUP BY id HAVING count(*) > 1 UNION ALL SELECT 'items', order_id FROM items GROUP BY order_id HAVING count(*) > 1", "severity": if t["warning"] == true {"warn"} else {"error"}}],
        "updatedBy": "tailnet:someone@example.com", "updatedAt": AT,
    })
}
