//! OpenAI-compatible chat client for Strata (or any compatible server).
//!
//! Requests are streamed: Strata's proxy drops non-streaming requests after ~5 minutes,
//! and the stream lets the harness report live progress.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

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

/// One chat completion request.
#[derive(Debug, Clone, Copy)]
pub struct ChatRequest<'a> {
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

/// Anything that can run one chat completion. Object-safe so tasks can hold `Arc<dyn ChatBackend>`.
pub trait ChatBackend: Send + Sync {
    fn chat<'a>(&'a self, req: ChatRequest<'a>, progress: ProgressFn<'a>) -> ChatFuture<'a>;
}

#[derive(Debug, Clone)]
pub struct LlmClient {
    http: reqwest::Client,
    base_url: String,
    model: String,
    api_key: String,
    /// Longest wait for the next bytes (headers or stream data) before giving up.
    idle_timeout: Duration,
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
    #[serde(default)]
    completion_tokens_details: Option<CompletionDetails>,
}

#[derive(Deserialize, Default)]
struct CompletionDetails {
    reasoning_tokens: Option<u64>,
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
    pub fn new(cfg: &LlmConfig, idle_timeout: Duration) -> Self {
        let http = reqwest::Client::builder()
            // No overall timeout: a long answer is fine as long as data keeps coming.
            // A remote Strata that is down should fail fast, not after the idle timeout.
            .connect_timeout(CONNECT_TIMEOUT.min(idle_timeout))
            .build()
            .expect("reqwest client");
        LlmClient {
            http,
            base_url: cfg.base_url.trim_end_matches('/').to_string(),
            model: cfg.model.clone(),
            api_key: cfg.api_key.clone(),
            idle_timeout,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub async fn list_models(&self) -> Result<Vec<String>, LlmError> {
        let req = self.auth(self.http.get(format!("{}/models", self.base_url)));
        let resp = self.start(req).await?;
        let list: ModelList = serde_json::from_slice(&self.read_all(resp).await?)
            .map_err(|e| LlmError::BadResponse(e.to_string()))?;
        Ok(list.data.into_iter().map(|m| m.id).collect())
    }

    async fn complete(
        &self,
        req: ChatRequest<'_>,
        progress: ProgressFn<'_>,
    ) -> Result<ChatOutcome, LlmError> {
        let mut body = serde_json::json!({
            "model": self.model,
            "messages": req.messages,
            "stream": true,
            "stream_options": {"include_usage": true},
        });
        if !req.tools.is_empty() {
            body["tools"] = serde_json::to_value(req.tools)
                .map_err(|e| LlmError::BadResponse(e.to_string()))?;
        }
        if let Some(effort) = req.reasoning_effort {
            body["reasoning_effort"] = effort.into();
        }
        if let Some(budget) = req.thinking_budget {
            body["thinking_budget"] = budget.into();
        }
        let http = self.auth(
            self.http
                .post(format!("{}/chat/completions", self.base_url))
                .json(&body),
        );
        let mut resp = self.start(http).await?;
        let is_json = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("application/json"));
        if is_json {
            // The server ignored `stream`: read the plain completion.
            let parsed: CompletionResponse = serde_json::from_slice(&self.read_all(resp).await?)
                .map_err(|e| LlmError::BadResponse(e.to_string()))?;
            return plain_outcome(parsed);
        }
        let mut acc = StreamAccumulator::default();
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let Some(bytes) = self.next_chunk(&mut resp).await? else {
                break;
            };
            buf.extend_from_slice(&bytes);
            while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buf.drain(..=pos).collect();
                if acc.push_line(&String::from_utf8_lossy(&line), progress)? {
                    return acc.finish();
                }
            }
        }
        if !buf.is_empty() {
            acc.push_line(&String::from_utf8_lossy(&buf), progress)?;
        }
        acc.finish()
    }

    /// Send and wait for the response headers; a non-2xx status becomes `Http`.
    async fn start(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response, LlmError> {
        let resp = tokio::time::timeout(self.idle_timeout, req.send())
            .await
            .map_err(|_| LlmError::Timeout)?
            .map_err(|e| self.map_err(e))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let text = tokio::time::timeout(self.idle_timeout, resp.text())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        Err(LlmError::Http(
            status.as_u16(),
            text.chars().take(500).collect(),
        ))
    }

    async fn next_chunk(&self, resp: &mut reqwest::Response) -> Result<Option<Vec<u8>>, LlmError> {
        tokio::time::timeout(self.idle_timeout, resp.chunk())
            .await
            .map_err(|_| LlmError::Timeout)?
            .map(|c| c.map(|b| b.to_vec()))
            .map_err(|e| self.map_err(e))
    }

    async fn read_all(&self, mut resp: reqwest::Response) -> Result<Vec<u8>, LlmError> {
        let mut out = Vec::new();
        while let Some(bytes) = self.next_chunk(&mut resp).await? {
            out.extend_from_slice(&bytes);
        }
        Ok(out)
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.api_key.is_empty() {
            req
        } else {
            req.bearer_auth(&self.api_key)
        }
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

fn plain_outcome(resp: CompletionResponse) -> Result<ChatOutcome, LlmError> {
    let reasoning_tokens = resp
        .usage
        .completion_tokens_details
        .as_ref()
        .and_then(|d| d.reasoning_tokens);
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
        reasoning_tokens,
    })
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

/// Rebuilds one assistant message from OpenAI-style SSE `data:` lines.
#[derive(Default)]
pub(crate) struct StreamAccumulator {
    content: String,
    calls: BTreeMap<u64, PartialCall>,
    finish_reason: Option<String>,
    prompt_tokens: u64,
    completion_tokens: u64,
    reasoning_tokens: Option<u64>,
    cache_n: Option<u64>,
}

impl StreamAccumulator {
    /// Feed one line. Returns true at `data: [DONE]`.
    pub(crate) fn push_line(
        &mut self,
        line: &str,
        progress: ProgressFn<'_>,
    ) -> Result<bool, LlmError> {
        let line = line.trim_end_matches(['\r', '\n']);
        let Some(data) = line.strip_prefix("data:") else {
            return Ok(false);
        };
        let data = data.trim();
        if data == "[DONE]" {
            return Ok(true);
        }
        let chunk: Value = serde_json::from_str(data)
            .map_err(|e| LlmError::BadResponse(format!("bad stream chunk: {e}")))?;
        if let Some(n) = chunk.pointer("/timings/cache_n").and_then(Value::as_u64) {
            self.cache_n = Some(n);
        }
        if let Some(usage) = chunk.get("usage").filter(|u| u.is_object()) {
            let num = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
            self.prompt_tokens = num("prompt_tokens");
            self.completion_tokens = num("completion_tokens");
            self.reasoning_tokens = usage
                .pointer("/completion_tokens_details/reasoning_tokens")
                .and_then(Value::as_u64);
        }
        for choice in chunk
            .get("choices")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                self.finish_reason = Some(reason.to_string());
            }
            let Some(delta) = choice.get("delta") else {
                continue;
            };
            if delta
                .get("reasoning_content")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
            {
                progress(StreamPhase::Thinking);
            }
            if let Some(text) = delta
                .get("content")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
            {
                self.content.push_str(text);
                progress(StreamPhase::Writing);
            }
            let calls = delta.get("tool_calls").and_then(Value::as_array);
            for (pos, call) in calls.into_iter().flatten().enumerate() {
                let index = call
                    .get("index")
                    .and_then(Value::as_u64)
                    .unwrap_or(pos as u64);
                let entry = self.calls.entry(index).or_default();
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    entry.id = id.to_string();
                }
                if let Some(f) = call.get("function") {
                    if let Some(name) = f.get("name").and_then(Value::as_str) {
                        entry.name.push_str(name);
                    }
                    if let Some(args) = f.get("arguments").and_then(Value::as_str) {
                        entry.arguments.push_str(args);
                    }
                }
                progress(StreamPhase::Writing);
            }
        }
        Ok(false)
    }

    pub(crate) fn finish(self) -> Result<ChatOutcome, LlmError> {
        if self.finish_reason.is_none() {
            return Err(LlmError::BadResponse(
                "stream ended early (no finish_reason)".into(),
            ));
        }
        let tool_calls: Vec<ToolCall> = self
            .calls
            .into_iter()
            .map(|(index, c)| ToolCall {
                id: if c.id.is_empty() {
                    format!("call_{index}")
                } else {
                    c.id
                },
                kind: function_kind(),
                function: FunctionCall {
                    name: c.name,
                    arguments: c.arguments,
                },
            })
            .collect();
        Ok(ChatOutcome {
            message: ChatMessage {
                role: "assistant".into(),
                content: (!self.content.is_empty()).then_some(self.content),
                tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
                tool_call_id: None,
            },
            prompt_tokens: self.prompt_tokens,
            completion_tokens: self.completion_tokens,
            cache_n: self.cache_n,
            reasoning_tokens: self.reasoning_tokens,
        })
    }
}

impl ChatBackend for LlmClient {
    fn chat<'a>(&'a self, req: ChatRequest<'a>, progress: ProgressFn<'a>) -> ChatFuture<'a> {
        Box::pin(self.complete(req, progress))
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
            thinking_budget: 4096,
            ..LlmConfig::default()
        }
    }

    fn req<'a>(
        messages: &'a [ChatMessage],
        tools: &'a [ToolDef],
        reasoning_effort: Option<&'a str>,
    ) -> ChatRequest<'a> {
        ChatRequest {
            messages,
            tools,
            reasoning_effort,
            thinking_budget: None,
        }
    }

    /// One SSE chunk in Strata's shape, with the given `choices[0]` fields.
    fn chunk(choice: serde_json::Value) -> serde_json::Value {
        let mut c = serde_json::json!({"index": 0, "delta": {}, "finish_reason": null});
        for (k, v) in choice.as_object().unwrap() {
            c[k] = v.clone();
        }
        serde_json::json!({"id": "chatcmpl-x", "object": "chat.completion.chunk", "model": "iq3_s", "choices": [c]})
    }

    fn delta(d: serde_json::Value) -> serde_json::Value {
        chunk(serde_json::json!({"delta": d}))
    }

    /// `data: <json>` lines, each followed by a blank line, plus `[DONE]` when asked.
    fn sse(chunks: &[serde_json::Value], done: bool) -> String {
        let mut s: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
        if done {
            s.push_str("data: [DONE]\n\n");
        }
        s
    }

    /// Two parallel tool calls with arguments split into pieces, as Strata streams them.
    fn strata_tool_call_stream() -> Vec<serde_json::Value> {
        let mut v = vec![delta(
            serde_json::json!({"reasoning_content": "Read both."}),
        )];
        for (i, id, file) in [(0, "call_a", "a"), (1, "call_b", "b")] {
            v.push(delta(serde_json::json!({"tool_calls": [{"index": i, "id": id, "type": "function", "function": {"name": "read_file", "arguments": ""}}]})));
            for piece in ["{", "\"path\":\"", &format!("src/{file}.py"), "\"}"] {
                v.push(delta(serde_json::json!({"tool_calls": [{"index": i, "function": {"arguments": piece}}]})));
            }
        }
        let mut fin = chunk(serde_json::json!({"finish_reason": "tool_calls"}));
        fin["timings"] = serde_json::json!({"cache_n": 300, "prompt_n": 290});
        v.push(fin);
        v.push(
            serde_json::json!({"id": "chatcmpl-x", "choices": [], "usage": {
            "prompt_tokens": 290, "completion_tokens": 87, "total_tokens": 377,
            "completion_tokens_details": {"reasoning_tokens": 32}}}),
        );
        v
    }

    fn accumulate(
        text: &str,
        phases: &std::sync::Mutex<Vec<StreamPhase>>,
    ) -> Result<ChatOutcome, LlmError> {
        let mut acc = StreamAccumulator::default();
        let record = |p: StreamPhase| phases.lock().unwrap().push(p);
        for line in text.lines() {
            if acc.push_line(line, &record)? {
                break;
            }
        }
        acc.finish()
    }

    #[test]
    fn stream_accumulates_parallel_tool_calls() {
        let phases = std::sync::Mutex::new(Vec::new());
        let out = accumulate(&sse(&strata_tool_call_stream(), true), &phases).unwrap();
        let calls = out.message.tool_calls.as_ref().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call_a");
        assert_eq!(calls[1].id, "call_b");
        assert_eq!(calls[0].function.name, "read_file");
        assert_eq!(calls[0].function.arguments, r#"{"path":"src/a.py"}"#);
        assert_eq!(calls[1].function.arguments, r#"{"path":"src/b.py"}"#);
        assert_eq!(out.cache_n, Some(300));
        assert_eq!(out.prompt_tokens, 290);
        assert_eq!(out.completion_tokens, 87);
        assert_eq!(out.reasoning_tokens, Some(32));
        assert!(
            !serde_json::to_string(&out.message)
                .unwrap()
                .contains("reasoning")
        );
    }

    #[test]
    fn stream_reports_phases() {
        let mut chunks: Vec<_> = (0..3)
            .map(|_| delta(serde_json::json!({"reasoning_content": "hm"})))
            .collect();
        chunks.push(delta(serde_json::json!({"content": "h"})));
        chunks.push(delta(serde_json::json!({"content": "i"})));
        chunks.push(chunk(serde_json::json!({"finish_reason": "stop"})));
        let phases = std::sync::Mutex::new(Vec::new());
        let out = accumulate(&sse(&chunks, true), &phases).unwrap();
        use StreamPhase::*;
        assert_eq!(
            *phases.lock().unwrap(),
            vec![Thinking, Thinking, Thinking, Writing, Writing]
        );
        assert_eq!(out.message.content.as_deref(), Some("hi"));
        assert!(out.message.tool_calls.is_none());
    }

    #[test]
    fn stream_without_finish_reason_is_error() {
        let chunks = vec![delta(serde_json::json!({"content": "partial"}))];
        let err = accumulate(&sse(&chunks, false), &Default::default()).unwrap_err();
        assert!(
            matches!(err, LlmError::BadResponse(ref m) if m.contains("ended early")),
            "{err:?}"
        );
    }

    #[test]
    fn stream_finish_without_done_is_ok() {
        let chunks = vec![
            delta(serde_json::json!({"content": "ok"})),
            chunk(serde_json::json!({"finish_reason": "stop"})),
        ];
        let out = accumulate(&sse(&chunks, false), &Default::default()).unwrap();
        assert_eq!(out.message.content.as_deref(), Some("ok"));
    }

    #[test]
    fn missing_usage_is_zero() {
        let chunks = vec![
            delta(serde_json::json!({"content": "ok"})),
            chunk(serde_json::json!({"finish_reason": "stop"})),
        ];
        let out = accumulate(&sse(&chunks, true), &Default::default()).unwrap();
        assert_eq!(out.prompt_tokens, 0);
        assert_eq!(out.reasoning_tokens, None);
    }

    #[tokio::test]
    async fn client_parses_sse_response() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                sse(&strata_tool_call_stream(), true).into_bytes(),
                "text/event-stream",
            ))
            .mount(&server)
            .await;
        let client = LlmClient::new(
            &cfg(&format!("{}/v1", server.uri())),
            Duration::from_secs(5),
        );
        let out = client
            .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
            .await
            .unwrap();
        let calls = out.message.tool_calls.unwrap();
        assert_eq!(calls[1].function.arguments, r#"{"path":"src/b.py"}"#);
        assert_eq!(out.reasoning_tokens, Some(32));
        assert_eq!(out.cache_n, Some(300));
    }

    #[tokio::test]
    async fn sends_stream_and_reasoning_effort() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_partial_json(serde_json::json!({
                "stream": true,
                "stream_options": {"include_usage": true},
                "reasoning_effort": "low"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
            .expect(1)
            .mount(&server)
            .await;
        let client = LlmClient::new(
            &cfg(&format!("{}/v1", server.uri())),
            Duration::from_secs(5),
        );
        client
            .chat(req(&[ChatMessage::user("x")], &[], Some("low")), &|_| {})
            .await
            .unwrap();
    }

    /// Matches a JSON body that has no top-level `key`.
    struct NoKey(&'static str);
    impl wiremock::Match for NoKey {
        fn matches(&self, r: &wiremock::Request) -> bool {
            serde_json::from_slice::<serde_json::Value>(&r.body)
                .map(|v| v.get(self.0).is_none())
                .unwrap_or(false)
        }
    }

    #[tokio::test]
    async fn omits_reasoning_effort_when_none() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(NoKey("reasoning_effort"))
            .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
            .expect(1)
            .mount(&server)
            .await;
        let client = LlmClient::new(
            &cfg(&format!("{}/v1", server.uri())),
            Duration::from_secs(5),
        );
        client
            .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn sends_thinking_budget_when_set() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_partial_json(serde_json::json!({
                "reasoning_effort": "low",
                "thinking_budget": 4096
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
            .expect(1)
            .mount(&server)
            .await;
        let client = LlmClient::new(
            &cfg(&format!("{}/v1", server.uri())),
            Duration::from_secs(5),
        );
        let msgs = [ChatMessage::user("x")];
        let mut r = req(&msgs, &[], Some("low"));
        r.thinking_budget = Some(4096);
        client.chat(r, &|_| {}).await.unwrap();
    }

    #[tokio::test]
    async fn omits_thinking_budget_when_none() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(NoKey("thinking_budget"))
            .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
            .expect(1)
            .mount(&server)
            .await;
        let client = LlmClient::new(
            &cfg(&format!("{}/v1", server.uri())),
            Duration::from_secs(5),
        );
        client
            .chat(req(&[ChatMessage::user("x")], &[], Some("low")), &|_| {})
            .await
            .unwrap();
    }

    /// A server that sends headers and one reasoning chunk, then goes quiet.
    #[tokio::test]
    async fn idle_timeout_while_streaming() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 65536];
            let _ = sock.read(&mut buf).await;
            let first = sse(
                &[delta(serde_json::json!({"reasoning_content": "hm"}))],
                false,
            );
            let head =
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            sock.write_all(format!("{head}{first}").as_bytes())
                .await
                .unwrap();
            sock.flush().await.unwrap();
            tokio::time::sleep(Duration::from_secs(3)).await;
        });
        let client = LlmClient::new(
            &cfg(&format!("http://127.0.0.1:{port}/v1")),
            Duration::from_millis(300),
        );
        let start = std::time::Instant::now();
        let err = client
            .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::Timeout), "{err:?}");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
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
            .chat(req(&[ChatMessage::user("fix it")], &[], None), &|_| {})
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
            .chat(req(&[ChatMessage::user("x")], &tools, None), &|_| {})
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
            .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::Unreachable(_)));
        assert!(err.to_string().contains(&url));
        assert!(err.to_string().contains("is the server running?"), "{err}");
        assert!(!err.to_string().contains("Strata"), "{err}");
    }

    /// A host that drops SYNs (e.g. a remote Strata that is down) must fail fast as
    /// Unreachable, not wait out the long request timeout.
    #[tokio::test]
    async fn blackholed_host_fails_fast_as_unreachable() {
        let url = "http://10.255.255.1:47831/v1";
        let client = LlmClient::new(&cfg(url), Duration::from_secs(60));
        let start = std::time::Instant::now();
        let err = client
            .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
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
            .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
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
            .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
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
