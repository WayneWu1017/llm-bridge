//! Rebuilds one assistant message from OpenAI-style SSE `data:` lines.

use std::collections::BTreeMap;

use serde_json::Value;

use super::types::*;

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
