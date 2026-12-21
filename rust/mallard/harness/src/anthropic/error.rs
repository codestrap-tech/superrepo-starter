use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelError {
    pub status: Option<u16>,
    pub kind: String,
    pub code: String,
    pub message: String,
}

impl ModelError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }

    pub fn response(status: Option<u16>, body: &Value) -> Self {
        let error = &body["error"];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        if body["errorName"].is_string() {
            return Self {
                status,
                kind: text(&body["errorName"]),
                code: text(&body["errorCode"]),
                message: text(&body["parameters"]["message"]),
            };
        }
        Self {
            status,
            kind: text(&error["type"]),
            code: text(&error["details"]["error_code"]),
            message: text(&error["message"]),
        }
    }

    pub fn spend_limit(&self) -> bool {
        if self.code == "enforced_spend_limit_reached" {
            return true;
        }
        let message = self.message.to_ascii_lowercase();
        matches!(self.status, Some(400 | 429) | None)
            && (message.contains("spend limit")
                || message.contains("spending limit")
                || message.contains("spend cap")
                || (message.contains("api usage limit") && message.contains("reached")))
    }
}
