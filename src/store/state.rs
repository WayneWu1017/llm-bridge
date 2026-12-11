//! Task state as saved on disk, and the staleness rules.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::progress::Progress;

pub type TaskId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Running,
    Success,
    VerifyFailed,
    GaveUp,
    Error,
    Cancelled,
    Interrupted,
    /// The model paused the task with an `ask_cloud` question; it waits for the answer.
    NeedsInput,
}

impl TaskStatus {
    pub fn is_finished(self) -> bool {
        !matches!(self, TaskStatus::Queued | TaskStatus::Running)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Queued => "queued",
            TaskStatus::Running => "running",
            TaskStatus::Success => "success",
            TaskStatus::VerifyFailed => "verify_failed",
            TaskStatus::GaveUp => "gave_up",
            TaskStatus::Error => "error",
            TaskStatus::Cancelled => "cancelled",
            TaskStatus::Interrupted => "interrupted",
            TaskStatus::NeedsInput => "needs_input",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskState {
    pub id: TaskId,
    pub project_root: PathBuf,
    pub task: String,
    pub status: TaskStatus,
    pub report: Option<String>,
    pub pid: u32,
    pub created_at: u64,
    /// Unix seconds of the owning process's last write while the task was unfinished.
    /// Missing in files written before heartbeats existed (reads as 0 = stale).
    #[serde(default)]
    pub heartbeat_at: u64,
    /// Last known progress, written with each heartbeat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    /// How many times the task has been started: 1, plus one per `continue_task`.
    #[serde(default = "first_run")]
    pub runs: u32,
}

fn first_run() -> u32 {
    1
}

/// What `continue_task` needs to start a task again, saved when it is first delegated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedInput {
    pub task: String,
    pub files: Vec<String>,
    pub verify: Option<String>,
    pub reasoning_effort: Option<String>,
    /// The model the task runs on (resolved name); files from before this existed have none.
    #[serde(default)]
    pub model: Option<String>,
    pub max_tool_calls: u32,
    pub timeout_secs: u64,
}

/// The owning process rewrites an unfinished task's state this often.
pub const HEARTBEAT_SECS: u64 = 15;

/// An unfinished task whose heartbeat is older than this has lost its process.
pub const STALE_SECS: u64 = 60;

/// A waiter declares a stale task dead only after its heartbeat stayed unchanged this
/// long in its own observation; longer than [`HEARTBEAT_SECS`], so an owner that was
/// merely suspended (sleep/resume, a clock jump) gets to write again first.
pub const STALE_CONFIRM_SECS: u64 = 20;

/// True for an unfinished task whose owner stopped writing heartbeats.
pub fn is_stale(s: &TaskState, now: u64) -> bool {
    !s.status.is_finished() && now.saturating_sub(s.heartbeat_at) > STALE_SECS
}

/// Tracks one task's heartbeat across polls to decide when it is really dead.
pub struct StaleWatch {
    confirm: std::time::Duration,
    seen: Option<(u64, std::time::Instant)>,
}

impl StaleWatch {
    pub fn new(confirm: std::time::Duration) -> Self {
        StaleWatch {
            confirm,
            seen: None,
        }
    }

    /// True once `s` has been stale with the same heartbeat for the whole confirm window.
    pub fn dead(&mut self, s: &TaskState, now: u64) -> bool {
        if !is_stale(s, now) {
            self.seen = None;
            return false;
        }
        match self.seen {
            Some((beat, since)) if beat == s.heartbeat_at => since.elapsed() >= self.confirm,
            _ => {
                self.seen = Some((s.heartbeat_at, std::time::Instant::now()));
                self.confirm.is_zero()
            }
        }
    }
}

pub fn new_task_id() -> TaskId {
    uuid::Uuid::now_v7().simple().to_string()
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
