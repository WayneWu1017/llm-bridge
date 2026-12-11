//! The HTTP client: one streamed chat completion per call.

use std::time::Duration;

use serde::Deserialize;

use crate::config::LlmConfig;

use super::stream::StreamAccumulator;
use super::types::*;

#[derive(Debug, Clone)]
pub struct LlmClient {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    /// The JSON key the per-turn thinking cap goes under (depends on the server kind).
    budget_key: &'static str,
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
            api_key: cfg.api_key.clone(),
            budget_key: cfg.server.caps().budget_field.key(),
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

    /// The model's context window from `GET /models`; any error or gap gives None.
    pub async fn fetch_context_length(&self, model: &str) -> Option<u64> {
        let req = self.auth(self.http.get(format!("{}/models", self.base_url)));
        let resp = self.start(req).await.ok()?;
        let body = self.read_all(resp).await.ok()?;
        context_length_of(&body, model)
    }

    async fn complete(
        &self,
        req: ChatRequest<'_>,
        progress: ProgressFn<'_>,
    ) -> Result<ChatOutcome, LlmError> {
        let mut body = serde_json::json!({
            "model": req.model,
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
            body[self.budget_key] = budget.into();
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

impl ChatBackend for LlmClient {
    fn chat<'a>(&'a self, req: ChatRequest<'a>, progress: ProgressFn<'a>) -> ChatFuture<'a> {
        Box::pin(self.complete(req, progress))
    }

    fn models<'a>(&'a self) -> ModelsFuture<'a> {
        Box::pin(self.list_models())
    }

    fn context_length<'a>(&'a self, model: &'a str) -> ContextFuture<'a> {
        Box::pin(self.fetch_context_length(model))
    }
}
