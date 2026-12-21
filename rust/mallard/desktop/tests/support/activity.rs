use std::{net::TcpStream, time::SystemTime};

use serde_json::{Value, json};

use super::journeys::json_response;

fn rfc3339(seconds_ago: u64) -> String {
    let at = SystemTime::now() - std::time::Duration::from_secs(seconds_ago);
    time::OffsetDateTime::from(at)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

fn call(seconds_ago: u64, caller: &str, label: Option<&str>, sql: Option<&str>) -> Value {
    json!({
        "at": rfc3339(seconds_ago), "caller": caller, "label": label, "sql": sql,
        "rows": 4, "ms": 120 + seconds_ago % 300, "cached": seconds_ago.is_multiple_of(2),
    })
}

fn caller(name: &str, scale: u32, labels: &[(&str, u32)], recent: Vec<Value>) -> Value {
    let per_hour: Vec<u32> = (0..24).map(|h| scale * (3 + (h * 7 % 5))).collect();
    json!({
        "caller": name,
        "calls": per_hour.iter().sum::<u32>(),
        "perHour": per_hour,
        "labels": labels.iter().map(|(label, calls)| json!({"label": label, "calls": calls})).collect::<Vec<_>>(),
        "recent": recent,
    })
}

pub(super) fn route(stream: &mut TcpStream) -> std::io::Result<()> {
    let me = "tailnet:tester@example.com";
    let dashboard = "grant:ops-dashboard";
    let mine = vec![
        call(31, me, Some("desktop.preview"), None),
        call(
            400,
            me,
            None,
            Some("SELECT channel, count(*) AS invoices\nFROM invoices GROUP BY channel"),
        ),
    ];
    let theirs = vec![call(95, dashboard, Some("ops.invoice_aging"), None)];
    let recent = vec![mine[0].clone(), theirs[0].clone(), mine[1].clone()];
    let activity = json!({
        "upSince": rfc3339(2 * 86_400 + 4 * 3_600),
        "now": rfc3339(0),
        "perMinute": (0..60).map(|m| 150 + (m * 37 % 60)).collect::<Vec<u32>>(),
        "p95Ms": 180,
        "callers": [
            caller(me, 20, &[("desktop.preview", 120), ("desktop.summary", 40)], mine),
            caller(dashboard, 6, &[("ops.invoice_aging", 90)], theirs),
        ],
        "recent": recent,
    });
    json_response(stream, 200, &activity)
}
