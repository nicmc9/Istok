//! Запрос и ответ моста: по строке JSON.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `{"id": 1, "cmd": "get", "args": {"entity": 42}}`. `id` — любой JSON, возвращается в ответе.
#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub id: Value,
    pub cmd: String,
    #[serde(default)]
    pub args: Value,
}

impl Request {
    pub fn new(cmd: &str, args: Value) -> Self {
        Self {
            id: Value::Null,
            cmd: cmd.to_owned(),
            args,
        }
    }
}

/// `{"id": 1, "ok": true, "result": {...}}` или `{"id": 1, "ok": false, "error": "..."}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: Value,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn new(id: Value, result: Result<Value, String>) -> Self {
        match result {
            Ok(value) => Self {
                id,
                ok: true,
                result: Some(value),
                error: None,
            },
            Err(error) => Self::error(id, error),
        }
    }

    pub fn error(id: Value, error: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            result: None,
            error: Some(error.into()),
        }
    }
}
