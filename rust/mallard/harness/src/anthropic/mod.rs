mod error;
pub use error::ModelError;
pub mod messages;
mod retry;
pub mod sse;

use std::{fmt, time::Duration};

use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub use messages::{AssistantMessage, Block, Message, Role, StopReason, ToolSpec, Usage};
use sse::{Accumulator, Frames};

pub const API: &str = "https://api.anthropic.com";
const VERSION: &str = "2023-06-01";

#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(…)")
    }
}

#[derive(Debug, Clone)]
pub enum Auth {
    ApiKey(Secret),
    Bearer(Secret),
}

#[derive(Debug, Clone)]
pub struct Config {
    pub service: &'static str,
    pub base_url: String,
    pub auth: Auth,
    pub model: String,
    pub max_tokens: u32,
    pub headers: Vec<(String, String)>,
}

impl Config {
    pub fn anthropic(key: Secret, model: impl Into<String>) -> Self {
        Self {
            service: "Anthropic",
            base_url: API.into(),
            auth: Auth::ApiKey(key),
            model: model.into(),
            max_tokens: 16_384,
            headers: vec![],
        }
    }
}

pub struct Request<'a> {
    pub system: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [ToolSpec],
}

#[derive(Clone)]
pub struct Anthropic {
    config: Config,
    http: Client,
}

impl Anthropic {
    pub fn new(config: Config) -> anyhow::Result<Self> {
        let http = Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { config, http })
    }

    pub fn model(&self) -> &str {
        &self.config.model
    }

    fn request(&self, body: &Value) -> RequestBuilder {
        let url = format!("{}/v1/messages", self.config.base_url.trim_end_matches('/'));
        let mut request = self
            .http
            .post(url)
            .header("anthropic-version", VERSION)
            .json(body);
        let (name, value) = match &self.config.auth {
            Auth::ApiKey(key) => ("x-api-key", key.expose().to_owned()),
            Auth::Bearer(token) => ("authorization", format!("Bearer {}", token.expose())),
        };
        if let Ok(mut value) = reqwest::header::HeaderValue::from_str(&value) {
            value.set_sensitive(true);
            request = request.header(name, value);
        }
        for (name, value) in &self.config.headers {
            request = request.header(name, value);
        }
        request
    }

    fn body(&self, request: &Request) -> Value {
        let cache = json!({"type": "ephemeral"});
        let mut messages = serde_json::to_value(request.messages).expect("messages serialize");
        if let Some(block) = messages
            .as_array_mut()
            .and_then(|m| m.iter_mut().rev().find(|m| m["role"] == "user"))
            .and_then(|m| m["content"].as_array_mut())
            .and_then(|c| c.last_mut())
        {
            block["cache_control"] = cache.clone();
        }
        let mut body = json!({
            "model": self.config.model,
            "max_tokens": self.config.max_tokens,
            "stream": true,
            "system": [{"type": "text", "text": request.system, "cache_control": cache}],
            "messages": messages,
        });
        if !request.tools.is_empty() {
            let tools: Vec<Value> = request
                .tools
                .iter()
                .map(|t| {
                    json!({"name": t.name, "description": t.description, "input_schema": t.input_schema})
                })
                .collect();
            body["tools"] = tools.into();
        }
        body
    }

    pub async fn stream(
        &self,
        request: Request<'_>,
        on_text: &mut (dyn FnMut(&str) + Send),
        cancel: &CancellationToken,
    ) -> AssistantMessage {
        let body = self.body(&request);
        let acc = Accumulator::default();
        let mut attempt = 0;
        let mut response = loop {
            let sent = tokio::select! {
                biased;
                _ = cancel.cancelled() => return acc.abort(),
                sent = self.request(&body).send() => sent,
            };
            let wait = match sent {
                Ok(response) if response.status().is_success() => break response,
                Ok(response) => {
                    let status = response.status().as_u16();
                    let headers = response.headers().clone();
                    let text = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return acc.abort(),
                        text = response.text() => text.unwrap_or_default(),
                    };
                    let body = serde_json::from_str(&text).unwrap_or(Value::Null);
                    let error = ModelError::response(Some(status), &body);
                    match retry::after_status(&error, &headers, attempt) {
                        Some(wait) => wait,
                        _ => return acc.fail(error),
                    }
                }
                Err(error) => {
                    match retry::after_network_error(attempt).filter(|_| error.is_connect()) {
                        Some(wait) => wait,
                        None => {
                            return acc.fail(ModelError::new(format!(
                                "Couldn’t reach {}: {}",
                                self.config.service,
                                plain(&error)
                            )));
                        }
                    }
                }
            };
            attempt += 1;
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return acc.abort(),
                () = tokio::time::sleep(wait) => {}
            }
        };

        let mut acc = acc;
        let mut frames = Frames::default();
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return acc.abort(),
                chunk = response.chunk() => chunk,
            };
            match chunk {
                Ok(Some(bytes)) => {
                    let mut failed = None;
                    frames.push(&bytes, |event, data| {
                        if failed.is_some() {
                            return;
                        }
                        match acc.event(event, data) {
                            Ok(Some(text)) => on_text(&text),
                            Ok(None) => {}
                            Err(error) => failed = Some(error),
                        }
                    });
                    if let Some(error) = failed {
                        return acc.fail(error);
                    }
                    if acc.stopped() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    return acc.fail(ModelError::new(format!(
                        "The connection to {} dropped: {}",
                        self.config.service,
                        plain(&error)
                    )));
                }
            }
        }
        acc.finish()
    }
}

fn plain(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refuses_http_before_connecting() {
        let config = Config {
            base_url: "http://127.0.0.1:1".into(),
            ..Config::anthropic(Secret::new("synthetic"), "model")
        };
        let client = Anthropic::new(config).unwrap();
        let error = client.request(&json!({})).send().await.unwrap_err();
        assert!(error.is_builder(), "{error}");
    }
}
