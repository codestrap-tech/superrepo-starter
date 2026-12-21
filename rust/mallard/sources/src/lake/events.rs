use std::{collections::VecDeque, time::Duration};

use anyhow::{Context as _, Result, ensure};
use mallard_protocol::journeys::JourneyEvent;
use reqwest::Response;

const KEEP_ALIVE: Duration = Duration::from_secs(60);

pub struct Events {
    response: Response,
    frames: Frames,
    ready: VecDeque<JourneyEvent>,
}

impl Events {
    pub(super) fn new(response: Response) -> Result<Self> {
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok());
        ensure!(
            content_type.is_some_and(|v| v.split(';').next() == Some("text/event-stream")),
            "Expected a journey event stream."
        );
        Ok(Self {
            response,
            frames: Frames::default(),
            ready: VecDeque::new(),
        })
    }

    pub async fn next(&mut self) -> Result<JourneyEvent> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Ok(event);
            }
            let bytes = tokio::time::timeout(KEEP_ALIVE, self.response.chunk())
                .await
                .context("The journey stream stopped sending keep-alives.")??
                .context("The journey stream closed.")?;
            for (name, data) in self.frames.push(&bytes)? {
                if let Ok(Some(event)) = JourneyEvent::parse(&name, &data) {
                    self.ready.push_back(event);
                }
            }
        }
    }
}

#[derive(Default)]
struct Frames {
    line: Vec<u8>,
    name: String,
    data: String,
}

impl Frames {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<(String, String)>> {
        let mut events = Vec::new();
        for part in bytes.split_inclusive(|c| *c == b'\n') {
            self.line.extend_from_slice(part);
            ensure!(
                self.line.len() + self.data.len() < 8 << 20,
                "Journey event exceeds the server limit."
            );
            if !part.ends_with(b"\n") {
                continue;
            }
            let line = std::str::from_utf8(&self.line)?.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push((
                        std::mem::take(&mut self.name),
                        std::mem::take(&mut self.data),
                    ));
                }
                self.name.clear();
            } else if let Some((field, value)) = line.split_once(':') {
                let value = value.strip_prefix(' ').unwrap_or(value);
                match field {
                    "event" => self.name = value.to_owned(),
                    "data" => {
                        self.data.push_str(value);
                        self.data.push('\n');
                    }
                    _ => {}
                }
            }
            self.line.clear();
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::Frames;

    #[test]
    fn event_stream_ignores_keepalives_and_reassembles_utf8_and_data_across_chunks() {
        let bytes = ": keep-alive\r\n\r\nevent: answer-recorded\r\ndata: {\"answer\":\r\ndata: \"café\"}\r\n\r\nevent: resync\ndata:{}\n\n".as_bytes();
        let mut frames = Frames::default();
        let mut events = Vec::new();
        for byte in bytes {
            events.extend(frames.push(std::slice::from_ref(byte)).unwrap());
        }
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, "answer-recorded");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&events[0].1).unwrap()["answer"],
            "café"
        );
        assert_eq!(events[1].0, "resync");
    }
}
