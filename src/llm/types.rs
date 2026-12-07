//! Chat message, request, outcome and error types, and the backend trait.

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn system(text: impl Into<String>) -> Self {
        Self::plain("system", text)
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::plain("user", text)
    }

    pub fn tool_result(id: impl Into<String>, content: impl Into<String>) -> Self {
        ChatMessage {
            role: "tool".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(id.into()),
        }
    }

    fn plain(role: &str, text: impl Into<String>) -> Self {
        ChatMessage {
            role: role.into(),
            content: Some(text.into()),
            tool_calls: None,
            tool_call_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type", default = "function_kind")]
    pub kind: String,
    pub function: FunctionCall,
}

pub(super) fn function_kind() -> String {
    "function".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

/// A tool offered to the model; serialized as `{"type":"function","function":{...}}`.
#[derive(Debug, Clone)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

impl Serialize for ToolDef {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        serde_json::json!({
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.description,
                "parameters": self.parameters,
            }
        })
        .serialize(s)
    }
}

/// One chat completion request.
#[derive(Debug, Clone, Copy)]
pub struct ChatRequest<'a> {
    /// The `model` the request names.
    pub model: &'a str,
    pub messages: &'a [ChatMessage],
    pub tools: &'a [ToolDef],
    /// Sent as `reasoning_effort` when set.
    pub reasoning_effort: Option<&'a str>,
    /// Sent as `thinking_budget` when set.
    pub thinking_budget: Option<u32>,
}

/// What the model is producing right now, reported once per streamed delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamPhase {
    Thinking,
    Writing,
}

pub type ProgressFn<'a> = &'a (dyn Fn(StreamPhase) + Send + Sync);

#[derive(Debug, Clone)]
pub struct ChatOutcome {
    /// role = assistant; `reasoning_content` is dropped.
    pub message: ChatMessage,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cache_n: Option<u64>,
    /// `usage.completion_tokens_details.reasoning_tokens`, when the server reports it.
    pub reasoning_tokens: Option<u64>,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum LlmError {
    #[error("cannot connect to the local model at {0} (is the server running?)")]
    Unreachable(String),
    #[error("the local model sent nothing before the request timeout")]
    Timeout,
    #[error("the local model returned HTTP {0}: {1}")]
    Http(u16, String),
    #[error("unexpected response from the local model: {0}")]
    BadResponse(String),
}

pub type ChatFuture<'a> = Pin<Box<dyn Future<Output = Result<ChatOutcome, LlmError>> + Send + 'a>>;

pub type ModelsFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<String>, LlmError>> + Send + 'a>>;

/// Anything that can run one chat completion. Object-safe so tasks can hold `Arc<dyn ChatBackend>`.
pub trait ChatBackend: Send + Sync {
    fn chat<'a>(&'a self, req: ChatRequest<'a>, progress: ProgressFn<'a>) -> ChatFuture<'a>;

    /// The model names the server offers (`GET /models`).
    fn models<'a>(&'a self) -> ModelsFuture<'a> {
        Box::pin(async {
            Err(LlmError::BadResponse(
                "this backend cannot list models".into(),
            ))
        })
    }
}
