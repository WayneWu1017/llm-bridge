//! Test helpers: a scripted chat backend that replays canned model turns.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::llm::{
    ChatBackend, ChatFuture, ChatMessage, ChatOutcome, ChatRequest, ContextFuture, FunctionCall,
    LlmError, ModelsFuture, ProgressFn, StreamPhase, ToolCall,
};

static CALL_ID: AtomicUsize = AtomicUsize::new(0);

/// One assistant turn that calls a single tool.
pub fn tool_turn(name: &str, args: serde_json::Value) -> Result<ChatOutcome, LlmError> {
    raw_tool_turn(name, &args.to_string())
}

/// Like [`tool_turn`] but with the arguments string passed through untouched.
pub fn raw_tool_turn(name: &str, args: &str) -> Result<ChatOutcome, LlmError> {
    let id = format!("call_{}", CALL_ID.fetch_add(1, Ordering::Relaxed));
    Ok(ChatOutcome {
        message: ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(vec![ToolCall {
                id,
                kind: "function".into(),
                function: FunctionCall {
                    name: name.into(),
                    arguments: args.into(),
                },
            }]),
            tool_call_id: None,
        },
        prompt_tokens: 100,
        completion_tokens: 10,
        cache_n: Some(90),
        reasoning_tokens: None,
    })
}

/// One assistant turn with several parallel tool calls, in the given order.
pub fn multi_tool_turn(calls: &[(&str, serde_json::Value)]) -> Result<ChatOutcome, LlmError> {
    let tool_calls = calls
        .iter()
        .map(|(name, args)| ToolCall {
            id: format!("call_{}", CALL_ID.fetch_add(1, Ordering::Relaxed)),
            kind: "function".into(),
            function: FunctionCall {
                name: (*name).into(),
                arguments: args.to_string(),
            },
        })
        .collect();
    Ok(ChatOutcome {
        message: ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(tool_calls),
            tool_call_id: None,
        },
        prompt_tokens: 100,
        completion_tokens: 10,
        cache_n: Some(90),
        reasoning_tokens: None,
    })
}

/// A backend whose every call panics (to test task supervision).
pub struct PanickingBackend;

impl ChatBackend for PanickingBackend {
    fn chat<'a>(&'a self, _req: ChatRequest<'a>, _progress: ProgressFn<'a>) -> ChatFuture<'a> {
        Box::pin(async { panic!("backend exploded") })
    }
}

/// An assistant turn with text and no tool calls.
pub fn text_turn(text: &str) -> Result<ChatOutcome, LlmError> {
    Ok(ChatOutcome {
        message: ChatMessage {
            role: "assistant".into(),
            content: Some(text.into()),
            tool_calls: None,
            tool_call_id: None,
        },
        prompt_tokens: 100,
        completion_tokens: 10,
        cache_n: None,
        reasoning_tokens: None,
    })
}

#[derive(Default)]
pub struct ScriptedBackend {
    script: Mutex<VecDeque<Result<ChatOutcome, LlmError>>>,
    /// Every request's message list, in call order.
    pub requests: Mutex<Vec<Vec<ChatMessage>>>,
    /// Every request's `reasoning_effort`, in call order.
    pub efforts: Mutex<Vec<Option<String>>>,
    /// Cancelled right after a call has been answered (to cancel "mid-turn" in tests).
    pub cancel_after_call: Mutex<Option<tokio_util::sync::CancellationToken>>,
    /// Every request's tool names, in call order.
    pub tool_names: Mutex<Vec<Vec<String>>>,
    /// Every request's `thinking_budget`, in call order.
    pub budgets: Mutex<Vec<Option<u32>>>,
    /// Every request's `model`, in call order.
    pub models_used: Mutex<Vec<String>>,
    /// What `models()` answers; None = it fails.
    model_list: Mutex<Option<Vec<String>>>,
    /// What `context_length()` answers; None = unknown.
    context_length: Option<u64>,
    /// How many times `models()` was called.
    pub models_calls: AtomicUsize,
    /// Sleep before answering each call.
    pub delay: Duration,
    active: AtomicUsize,
    /// Highest number of calls that were in flight at the same time.
    pub max_active: AtomicUsize,
}

impl ScriptedBackend {
    pub fn new(script: Vec<Result<ChatOutcome, LlmError>>) -> Self {
        ScriptedBackend {
            script: Mutex::new(script.into()),
            ..Default::default()
        }
    }

    pub fn with_models(self, models: Vec<String>) -> Self {
        *self.model_list.lock().unwrap() = Some(models);
        self
    }

    /// Make `context_length()` answer `n` (None when unset).
    pub fn with_context_length(mut self, n: u64) -> Self {
        self.context_length = Some(n);
        self
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn with_cancel_after_call(self, token: tokio_util::sync::CancellationToken) -> Self {
        *self.cancel_after_call.lock().unwrap() = Some(token);
        self
    }

    pub fn requests(&self) -> Vec<Vec<ChatMessage>> {
        self.requests.lock().unwrap().clone()
    }
}

impl ChatBackend for ScriptedBackend {
    fn models<'a>(&'a self) -> ModelsFuture<'a> {
        Box::pin(async move {
            self.models_calls.fetch_add(1, Ordering::SeqCst);
            self.model_list
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| LlmError::BadResponse("no model list in this script".into()))
        })
    }

    fn context_length<'a>(&'a self, _model: &'a str) -> ContextFuture<'a> {
        Box::pin(async move { self.context_length })
    }

    /// Reports one `Thinking` and one `Writing` delta per call, like a short streamed answer.
    fn chat<'a>(&'a self, req: ChatRequest<'a>, progress: ProgressFn<'a>) -> ChatFuture<'a> {
        Box::pin(async move {
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(now, Ordering::SeqCst);
            self.requests.lock().unwrap().push(req.messages.to_vec());
            self.efforts
                .lock()
                .unwrap()
                .push(req.reasoning_effort.map(String::from));
            self.budgets.lock().unwrap().push(req.thinking_budget);
            self.models_used.lock().unwrap().push(req.model.to_string());
            self.tool_names
                .lock()
                .unwrap()
                .push(req.tools.iter().map(|t| t.name.clone()).collect());
            progress(StreamPhase::Thinking);
            progress(StreamPhase::Writing);
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            self.active.fetch_sub(1, Ordering::SeqCst);
            if let Some(token) = self.cancel_after_call.lock().unwrap().as_ref() {
                token.cancel();
            }
            self.script
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(LlmError::BadResponse("script exhausted".into())))
        })
    }
}

/// A git project in a temp dir with `src/a.txt` = "hello\n".
pub fn git_project() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join(".git")).unwrap();
    std::fs::create_dir(d.path().join("src")).unwrap();
    std::fs::write(d.path().join("src/a.txt"), "hello\n").unwrap();
    d
}
