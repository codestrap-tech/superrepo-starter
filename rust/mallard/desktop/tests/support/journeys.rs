use super::*;
use std::{collections::VecDeque, sync::Condvar};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Feed {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    records: Vec<Record>,
    events: VecDeque<String>,
    sequence: u64,
    held: Option<std::sync::mpsc::Receiver<()>>,
    #[cfg(test)]
    silent: bool,
    disconnects: u64,
    #[cfg(test)]
    detail_unavailable: bool,
}

struct Record {
    journey: Value,
    steps: Vec<Value>,
}

type Refusal = (u16, &'static str);
const NOT_FOUND: Refusal = (
    404,
    "Journey was not found for this caller. Check the ID and use the identity that started it.",
);
const CLOSED: Refusal = (
    409,
    "This journey already has an answer. Start a new journey to add reads or a different answer.",
);
const CITATIONS: Refusal = (
    400,
    "An answer can only cite distinct, successful steps in this journey. Use step IDs returned by its reads.",
);

fn now() -> String {
    OffsetDateTime::now_utc().format(&Rfc3339).unwrap()
}
fn valid(value: &Value, max: usize) -> bool {
    value
        .as_str()
        .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0') && s.chars().count() <= max)
}

impl Feed {
    fn send(&self, state: &mut State, name: &str, data: &Value) {
        #[cfg(test)]
        if state.silent {
            return;
        }
        if state.events.len() == 64 {
            state.events.pop_front();
        }
        state.sequence += 1;
        state
            .events
            .push_back(format!("event: {name}\ndata: {data}\n\n"));
        self.changed.notify_all();
    }

    pub(super) fn route(
        &self,
        stream: &mut TcpStream,
        method: &str,
        path: &str,
        body: &Value,
    ) -> std::io::Result<()> {
        if path == "/journeys/events" && method == "GET" {
            return self.stream(stream);
        }
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let mut state = self.state.lock().unwrap();
        let result = match (
            method,
            path.trim_start_matches('/')
                .split('/')
                .collect::<Vec<_>>()
                .as_slice(),
        ) {
            ("POST", ["journeys"]) => {
                if !valid(&body["question"], 4096) {
                    Err((
                        400,
                        "Invalid question. Send nonblank text of at most 4096 characters without a NUL character.",
                    ))
                } else if !body["agent"].is_null() && !valid(&body["agent"], 128) {
                    Err((
                        400,
                        "Invalid agent name. Send nonblank text of at most 128 characters without a NUL character.",
                    ))
                } else {
                    let journey = json!({"id":Uuid::new_v4(),"startedBy":{"kind":"tailnet","login":"analyst"},"startedAt":now(),"finishedAt":null,
                        "question":body["question"], "agent":body["agent"], "answer":null,"stepIds":[]});
                    state.records.insert(
                        0,
                        Record {
                            journey: journey.clone(),
                            steps: vec![],
                        },
                    );
                    self.send(&mut state, "journey-started", &journey);
                    Ok(journey)
                }
            }
            ("GET", ["journeys"]) => {
                let page: std::collections::HashMap<_, _> =
                    query.split('&').filter_map(|q| q.split_once('=')).collect();
                let limit = page.get("limit").unwrap_or(&"50").parse::<usize>().ok();
                let offset = page.get("offset").unwrap_or(&"0").parse::<usize>().ok();
                match (limit, offset) {
                    (Some(limit @ 1..=100), Some(offset)) => Ok(Value::Array(
                        state
                            .records
                            .iter()
                            .skip(offset)
                            .take(limit)
                            .map(|r| r.journey.clone())
                            .collect(),
                    )),
                    _ => Err((
                        400,
                        "Invalid journey page. Use a limit from 1 to 100 and a nonnegative offset.",
                    )),
                }
            }
            #[cfg(test)]
            ("GET", ["journeys", _]) if state.detail_unavailable => {
                Err((503, "The journeys service is unavailable."))
            }
            ("GET", ["journeys", id]) => state
                .records
                .iter()
                .find(|r| r.journey["id"] == *id)
                .map(|r| {
                    let mut detail = r.journey.clone();
                    detail["steps"] = json!(r.steps);
                    detail
                })
                .ok_or(NOT_FOUND),
            ("PUT", ["journeys", id, "answer"]) => self.answer(&mut state, id, body),
            #[cfg(test)]
            ("POST", ["journeys-control", command]) => {
                match *command {
                    "pause" => state.silent = true,
                    "resync" => {
                        state.silent = false;
                        self.send(&mut state, "resync", &json!({}));
                    }
                    "disconnect" => {
                        state.silent = false;
                        state.disconnects += 1;
                        self.changed.notify_all();
                    }
                    _ => unreachable!(),
                }
                Ok(Value::Null)
            }
            _ => Err(NOT_FOUND),
        };
        drop(state);
        match result {
            Ok(value) => json_response(stream, 200, &value),
            Err((code, error)) => json_response(stream, code, &json!({"error":error})),
        }
    }

    fn answer(&self, state: &mut State, id: &str, body: &Value) -> Result<Value, Refusal> {
        if !valid(&body["answer"], 16384) {
            return Err((
                400,
                "Invalid answer. Send nonblank text of at most 16384 characters without a NUL character.",
            ));
        }
        let record = state
            .records
            .iter_mut()
            .find(|r| r.journey["id"] == id)
            .ok_or(NOT_FOUND)?;
        let ids = body["stepIds"].as_array().ok_or(CITATIONS)?;
        if !record.journey["answer"].is_null() {
            return if record.journey["answer"] == body["answer"]
                && record.journey["stepIds"] == body["stepIds"]
            {
                Ok(record.journey.clone())
            } else {
                Err(CLOSED)
            };
        }
        if ids.iter().enumerate().any(|(i, id)| {
            ids[..i].contains(id)
                || !record
                    .steps
                    .iter()
                    .any(|s| s["id"] == *id && !s["firstRows"].is_null())
        }) {
            return Err(CITATIONS);
        }
        record.journey["answer"] = body["answer"].clone();
        record.journey["stepIds"] = body["stepIds"].clone();
        record.journey["finishedAt"] = json!(now());
        let journey = record.journey.clone();
        self.send(state, "answer-recorded", &journey);
        Ok(journey)
    }

    pub(super) fn start_step(&self, request: &Value) -> Result<Option<Value>, Refusal> {
        let Some(id) = request["journeyId"].as_str() else {
            return Ok(None);
        };
        let mut state = self.state.lock().unwrap();
        let record = state
            .records
            .iter_mut()
            .find(|r| r.journey["id"] == id)
            .ok_or(NOT_FOUND)?;
        if !record.journey["answer"].is_null() {
            return Err(CLOSED);
        }
        let started = json!({"journeyId":id,"id":Uuid::new_v4(),"step":record.steps.len()+1,"sql":request["sql"],
            "params":request.get("params").cloned().unwrap_or_else(||json!([])),"startedAt":now()});
        let mut step = started.clone();
        for field in [
            "firstRows",
            "rowCount",
            "snapshotId",
            "ms",
            "cached",
            "error",
            "finishedAt",
        ] {
            step[field] = Value::Null;
        }
        record.steps.push(step);
        self.send(&mut state, "step-started", &started);
        let held = state.held.take();
        drop(state);
        if let Some(held) = held {
            let _ = held.recv();
        }
        Ok(Some(started))
    }

    pub(super) fn finish(&self, started: &Value, mut outcome: Value) {
        let mut state = self.state.lock().unwrap();
        let r = state
            .records
            .iter_mut()
            .find(|r| r.journey["id"] == started["journeyId"])
            .unwrap();
        let step = &mut r.steps[started["step"].as_u64().unwrap() as usize - 1];
        step["finishedAt"] = json!(now());
        if outcome["error"].is_null() {
            for (k, v) in outcome.as_object().unwrap() {
                step[k] = v.clone();
            }
        } else {
            step["error"] = outcome["error"].clone();
        }
        for field in ["journeyId", "id", "step"] {
            outcome[field] = started[field].clone();
        }
        self.send(&mut state, "step-finished", &outcome);
    }

    fn stream(&self, stream: &mut TcpStream) -> std::io::Result<()> {
        let (mut seen, generation) = {
            let s = self.state.lock().unwrap();
            (s.sequence, s.disconnects)
        };
        write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n"
        )?;
        loop {
            let (s, _) = self
                .changed
                .wait_timeout_while(self.state.lock().unwrap(), Duration::from_secs(15), |s| {
                    s.sequence == seen && s.disconnects == generation
                })
                .unwrap();
            if s.disconnects != generation {
                return Ok(());
            }
            let count = (s.sequence - seen) as usize;
            let frames = if count > s.events.len() {
                "event: resync\ndata: {}\n\n".into()
            } else if count == 0 {
                ": keep-alive\n\n".into()
            } else {
                s.events
                    .iter()
                    .skip(s.events.len() - count)
                    .cloned()
                    .collect::<String>()
            };
            seen = s.sequence;
            drop(s);
            stream.write_all(frames.as_bytes())?;
        }
    }
}

pub(super) fn json_response(
    stream: &mut TcpStream,
    code: u16,
    body: &Value,
) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(body)?;
    write!(
        stream,
        "HTTP/1.1 {code} {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        if code == 200 { "OK" } else { "Error" },
        bytes.len()
    )?;
    stream.write_all(&bytes)
}

pub(super) fn rows(
    ipc: &[u8],
    preview_only: bool,
) -> anyhow::Result<(usize, Vec<Value>, Vec<Value>)> {
    use mallard_desktop::{workbench::load::duck_type, workbench::results::ResultSet};
    let reader = arrow_ipc::reader::StreamReader::try_new(ipc, None)?;
    let columns = reader
        .schema()
        .fields()
        .iter()
        .map(|f| {
            Ok(json!({
                "name": f.name(), "type": duck_type(f.data_type())?
            }))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let mut count = 0;
    let mut rows = Vec::new();
    for batch in reader {
        let batch = batch?;
        count += batch.num_rows();
        let count = if preview_only {
            batch.num_rows().min(10 - rows.len())
        } else {
            batch.num_rows()
        };
        for i in 0..count {
            let mut row = Vec::new();
            for (col, field) in batch.schema().fields().iter().enumerate() {
                let cell = batch.slice(i, 1).project(&[col])?;
                let result = ResultSet::new(cell.schema(), vec![cell]);
                let value = if !result.has_value(0, 0) {
                    Value::Null
                } else if matches!(
                    field.data_type(),
                    duckdb::arrow::datatypes::DataType::Int64
                        | duckdb::arrow::datatypes::DataType::UInt64
                ) || field.data_type().is_decimal()
                {
                    json!(result.text(0, 0))
                } else {
                    match result.row_json(0) {
                        Ok(json) => serde_json::from_str::<Value>(&json)?[field.name()].take(),
                        Err(_) => json!(result.text(0, 0)),
                    }
                };
                row.push(value);
            }
            rows.push(Value::Array(row));
        }
    }
    Ok((count, columns, rows))
}

pub(super) fn preview(rows: &[Value]) -> Vec<&Value> {
    let mut array_bytes = "[]".len();
    rows.iter()
        .take(10)
        .enumerate()
        .take_while(|(i, row)| {
            array_bytes += row.to_string().len() + usize::from(*i != 0);
            array_bytes <= 16 * 1024
        })
        .map(|(_, row)| row)
        .collect()
}

impl FakeService {
    pub fn hold_next_step(&self) -> std::sync::mpsc::Sender<()> {
        let (release, held) = std::sync::mpsc::channel();
        self.feed.state.lock().unwrap().held = Some(held);
        release
    }

    pub fn journey(&self, question: &str, agent: Option<&str>) -> String {
        let body: Value = ureq::post(format!("{}/journeys", self.url))
            .send_json(json!({"question":question,"agent":agent}))
            .unwrap()
            .body_mut()
            .read_json()
            .unwrap();
        body["id"].as_str().unwrap().into()
    }
    #[cfg(test)]
    pub fn detail_unavailable(&self, unavailable: bool) {
        self.feed.state.lock().unwrap().detail_unavailable = unavailable;
    }

    #[cfg(test)]
    pub fn journey_started_by(&self, question: &str, started_by: Value) -> String {
        let id = Uuid::new_v4();
        let journey = json!({"id":id,"startedBy":started_by,"startedAt":now(),"finishedAt":null,
            "question":question,"agent":null,"answer":null,"stepIds":[]});
        let mut state = self.feed.state.lock().unwrap();
        state.records.insert(
            0,
            Record {
                journey: journey.clone(),
                steps: vec![],
            },
        );
        self.feed.send(&mut state, "journey-started", &journey);
        id.to_string()
    }
    pub fn step(&self, journey: &str, sql: &str, params: Value) -> String {
        let body: Value = ureq::post(format!("{}/sql", self.url))
            .send_json(json!({"journeyId":journey,"sql":sql,"params":params}))
            .unwrap()
            .body_mut()
            .read_json()
            .unwrap();
        body["stepId"].as_str().unwrap().into()
    }
    pub fn answer(&self, journey: &str, answer: &str, ids: &[&str]) {
        ureq::put(format!("{}/journeys/{journey}/answer", self.url))
            .send_json(json!({"answer":answer,"stepIds":ids}))
            .unwrap();
    }
}
