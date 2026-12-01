//! OpenAI-compatible chat client for Strata (or any compatible server).

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::LlmConfig;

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

fn function_kind() -> String {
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

#[derive(Debug, Clone)]
pub struct ChatOutcome {
    /// role = assistant; `reasoning_content` is dropped.
    pub message: ChatMessage,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cache_n: Option<u64>,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum LlmError {
    #[error("cannot connect to the local model at {0} (is Strata running?)")]
    Unreachable(String),
    #[error("the local model did not answer before the request timeout")]
    Timeout,
    #[error("the local model returned HTTP {0}: {1}")]
    Http(u16, String),
    #[error("unexpected response from the local model: {0}")]
    BadResponse(String),
}

pub type ChatFuture<'a> = Pin<Box<dyn Future<Output = Result<ChatOutcome, LlmError>> + Send + 'a>>;

/// Anything that can run one chat completion. Object-safe so tasks can hold `Arc<dyn ChatBackend>`.
pub trait ChatBackend: Send + Sync {
    fn chat<'a>(&'a self, messages: &'a [ChatMessage], tools: &'a [ToolDef]) -> ChatFuture<'a>;
}

#[derive(Debug, Clone)]
pub struct LlmClient {
    http: reqwest::Client,
    base_url: String,
    model: String,
    api_key: String,
}

#[derive(Deserialize)]
struct CompletionResponse {
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Usage,
    #[serde(default)]
    timings: Option<Timings>,
}

#[derive(Deserialize)]
struct Choice {
    message: ResponseMessage,
}

/// Unknown fields such as `reasoning_content` are ignored here, so they never reach history.
#[derive(Deserialize)]
struct ResponseMessage {
    content: Option<String>,
    tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Deserialize, Default)]
struct Usage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
}

#[derive(Deserialize)]
struct Timings {
    cache_n: Option<u64>,
}

#[derive(Deserialize)]
struct ModelList {
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

impl LlmClient {
    pub fn new(cfg: &LlmConfig, request_timeout: Duration) -> Self {
        let http = reqwest::Client::builder()
            .timeout(request_timeout)
            // A remote Strata that is down should fail fast, not after the request timeout.
            .connect_timeout(CONNECT_TIMEOUT.min(request_timeout))
            .build()
            .expect("reqwest client");
        LlmClient {
            http,
            base_url: cfg.base_url.trim_end_matches('/').to_string(),
            model: cfg.model.clone(),
            api_key: cfg.api_key.clone(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub async fn list_models(&self) -> Result<Vec<String>, LlmError> {
        let req = self.auth(self.http.get(format!("{}/models", self.base_url)));
        let list: ModelList = self.send(req).await?;
        Ok(list.data.into_iter().map(|m| m.id).collect())
    }

    async fn complete(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDef],
    ) -> Result<ChatOutcome, LlmError> {
        let mut body = serde_json::json!({ "model": self.model, "messages": messages });
        if !tools.is_empty() {
            body["tools"] =
                serde_json::to_value(tools).map_err(|e| LlmError::BadResponse(e.to_string()))?;
        }
        let req = self.auth(
            self.http
                .post(format!("{}/chat/completions", self.base_url))
                .json(&body),
        );
        let resp: CompletionResponse = self.send(req).await?;
        let choice = resp
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| LlmError::BadResponse("no choices in response".into()))?;
        Ok(ChatOutcome {
            message: ChatMessage {
                role: "assistant".into(),
                content: choice.message.content,
                tool_calls: choice.message.tool_calls.filter(|c| !c.is_empty()),
                tool_call_id: None,
            },
            prompt_tokens: resp.usage.prompt_tokens,
            completion_tokens: resp.usage.completion_tokens,
            cache_n: resp.timings.and_then(|t| t.cache_n),
        })
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.api_key.is_empty() {
            req
        } else {
            req.bearer_auth(&self.api_key)
        }
    }

    async fn send<T: serde::de::DeserializeOwned>(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<T, LlmError> {
        let resp = req.send().await.map_err(|e| self.map_err(e))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(LlmError::Http(
                status.as_u16(),
                text.chars().take(500).collect(),
            ));
        }
        let bytes = resp.bytes().await.map_err(|e| self.map_err(e))?;
        serde_json::from_slice(&bytes).map_err(|e| LlmError::BadResponse(e.to_string()))
    }

    fn map_err(&self, e: reqwest::Error) -> LlmError {
        // A connect timeout is both is_connect and is_timeout: it means "unreachable".
        if e.is_connect() {
            LlmError::Unreachable(self.base_url.clone())
        } else if e.is_timeout() {
            LlmError::Timeout
        } else {
            LlmError::BadResponse(e.to_string())
        }
    }
}

impl ChatBackend for LlmClient {
    fn chat<'a>(&'a self, messages: &'a [ChatMessage], tools: &'a [ToolDef]) -> ChatFuture<'a> {
        Box::pin(self.complete(messages, tools))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn cfg(url: &str) -> LlmConfig {
        LlmConfig {
            base_url: url.into(),
            model: "iq3_s".into(),
            api_key: String::new(),
            reasoning_effort: "medium".into(),
        }
    }

    fn strata_tool_call_response() -> serde_json::Value {
        serde_json::json!({
            "id": "chatcmpl-1", "object": "chat.completion", "model": "iq3_s",
            "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {
                "role": "assistant", "content": null,
                "reasoning_content": "I should read the files first.",
                "tool_calls": [
                    {"id": "call_a", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"src/lib.rs\"}"}},
                    {"id": "call_b", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"Cargo.toml\"}"}}
                ]}}],
            "usage": {"prompt_tokens": 309, "completion_tokens": 125, "total_tokens": 434},
            "timings": {"cache_n": 300, "prompt_n": 9}
        })
    }

    #[tokio::test]
    async fn parses_tool_calls_and_drops_reasoning() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
            .mount(&server)
            .await;
        let client = LlmClient::new(
            &cfg(&format!("{}/v1", server.uri())),
            Duration::from_secs(5),
        );
        let out = client
            .chat(&[ChatMessage::user("fix it")], &[])
            .await
            .unwrap();
        let calls = out.message.tool_calls.as_ref().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].function.name, "read_file");
        assert_eq!(calls[1].id, "call_b");
        assert_eq!(out.message.role, "assistant");
        let json = serde_json::to_string(&out.message).unwrap();
        assert!(!json.contains("reasoning"));
        assert_eq!(out.prompt_tokens, 309);
        assert_eq!(out.completion_tokens, 125);
        assert_eq!(out.cache_n, Some(300));
    }

    #[tokio::test]
    async fn sends_model_and_tools() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({
                "model": "iq3_s",
                "tools": [{"type": "function", "function": {"name": "grep"}}]
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
            .expect(1)
            .mount(&server)
            .await;
        let client = LlmClient::new(
            &cfg(&format!("{}/v1", server.uri())),
            Duration::from_secs(5),
        );
        let tools = vec![ToolDef {
            name: "grep".into(),
            description: "search".into(),
            parameters: serde_json::json!({"type": "object", "properties": {}}),
        }];
        client
            .chat(&[ChatMessage::user("x")], &tools)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn unreachable_server_is_clear_error() {
        // Bind then drop a listener to get a port nobody listens on.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let url = format!("http://127.0.0.1:{port}/v1");
        let client = LlmClient::new(&cfg(&url), Duration::from_secs(5));
        let err = client
            .chat(&[ChatMessage::user("x")], &[])
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::Unreachable(_)));
        assert!(err.to_string().contains(&url));
    }

    /// A host that drops SYNs (e.g. a remote Strata that is down) must fail fast as
    /// Unreachable, not wait out the long request timeout.
    #[tokio::test]
    async fn blackholed_host_fails_fast_as_unreachable() {
        let url = "http://10.255.255.1:47831/v1";
        let client = LlmClient::new(&cfg(url), Duration::from_secs(60));
        let start = std::time::Instant::now();
        let err = client
            .chat(&[ChatMessage::user("x")], &[])
            .await
            .unwrap_err();
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "{:?}",
            start.elapsed()
        );
        assert!(matches!(err, LlmError::Unreachable(_)), "{err:?}");
    }

    #[tokio::test]
    async fn timeout_maps_to_timeout() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(strata_tool_call_response())
                    .set_delay(Duration::from_secs(2)),
            )
            .mount(&server)
            .await;
        let client = LlmClient::new(
            &cfg(&format!("{}/v1", server.uri())),
            Duration::from_millis(200),
        );
        let err = client
            .chat(&[ChatMessage::user("x")], &[])
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::Timeout));
    }

    #[tokio::test]
    async fn http_error_status_is_reported() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let client = LlmClient::new(
            &cfg(&format!("{}/v1", server.uri())),
            Duration::from_secs(5),
        );
        let err = client
            .chat(&[ChatMessage::user("x")], &[])
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::Http(500, ref b) if b.contains("boom")));
    }

    #[tokio::test]
    async fn list_models_reads_ids() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": "list", "data": [{"id": "iq3_s", "object": "model"}]
            })))
            .mount(&server)
            .await;
        let client = LlmClient::new(
            &cfg(&format!("{}/v1", server.uri())),
            Duration::from_secs(5),
        );
        assert_eq!(
            client.list_models().await.unwrap(),
            vec!["iq3_s".to_string()]
        );
    }

    #[test]
    fn tool_result_message_shape() {
        let m = ChatMessage::tool_result("call_a", "ok");
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"role": "tool", "content": "ok", "tool_call_id": "call_a"})
        );
    }
}
