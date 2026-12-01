//! Live progress of a running task, shared from the harness to whoever asks.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// What the task is doing right now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "detail")]
pub enum Phase {
    /// Waiting for another task in the same project.
    #[default]
    Queued,
    Starting,
    ModelThinking,
    ModelWriting,
    /// Running a tool; the detail is its label, e.g. `edit_file src/a.rs`.
    Tool(String),
    Verify,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub phase: Phase,
    /// Model requests started so far (the current one included).
    pub model_turns: u32,
    pub tool_calls: u32,
    pub max_tool_calls: u32,
    pub verify_attempts: u32,
    pub max_verify_attempts: u32,
    /// Unix seconds when the task left the queue; 0 while queued.
    pub started_at: u64,
    pub timeout_secs: u64,
    /// `prompt_tokens` of the last finished model turn.
    pub context_tokens: u64,
    /// Streamed deltas received in the current turn (about one token each).
    pub turn_output_tokens: u64,
    pub last_tool: Option<String>,
}

/// Cheap, cloneable handle the harness writes progress through (in memory only).
#[derive(Clone)]
pub struct ProgressSink(Arc<watch::Sender<Progress>>);

impl ProgressSink {
    pub fn new(initial: Progress) -> (Self, watch::Receiver<Progress>) {
        let (tx, rx) = watch::channel(initial);
        (ProgressSink(Arc::new(tx)), rx)
    }

    pub fn update(&self, f: impl FnOnce(&mut Progress)) {
        self.0.send_modify(f);
    }

    pub fn get(&self) -> Progress {
        self.0.borrow().clone()
    }
}
