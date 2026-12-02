//! Live progress of a running task, shared from the harness to whoever asks.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::report::{format_duration, format_tokens};
use crate::store::TaskState;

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

/// What the cloud agent sees for a task: its report once finished, else a progress summary.
pub fn state_text(s: &TaskState, now: u64) -> String {
    if s.status.is_finished() {
        return s
            .report
            .clone()
            .unwrap_or_else(|| format!("task: {}\nstatus: {}", s.id, s.status.as_str()));
    }
    let mut lines = vec![
        format!("task: {}", s.id),
        format!("status: {}", s.status.as_str()),
    ];
    if let Some(p) = &s.progress {
        lines.push(format!("now: {}", now_text(p)));
        lines.push(format!(
            "progress: turn {}, tool calls {}/{}, verify {}/{}, {} of {}",
            p.model_turns,
            p.tool_calls,
            p.max_tool_calls,
            p.verify_attempts,
            p.max_verify_attempts,
            format_duration(elapsed(p, now)),
            format_duration(Duration::from_secs(p.timeout_secs)),
        ));
        if p.context_tokens > 0 {
            lines.push(format!(
                "context: {} tokens",
                format_tokens(p.context_tokens)
            ));
        }
        if let Some(tool) = &p.last_tool {
            lines.push(format!("last tool: {tool}"));
        }
    }
    lines.push(format!(
        "To wait without polling, run `llm-bridge wait {}` as a background command \
(see the llm-bridge section in AGENTS.md / CLAUDE.md), or call await_task again.",
        s.id
    ));
    lines.join("\n")
}

/// One line per active task for `bridge_status`.
pub fn status_line(s: &TaskState, now: u64) -> String {
    let task: String = s.task.chars().take(60).collect();
    match &s.progress {
        Some(p) => format!(
            "- {} [{}] {} · tool calls {}/{} · {} · {task}",
            s.id,
            s.status.as_str(),
            now_text(p),
            p.tool_calls,
            p.max_tool_calls,
            format_duration(elapsed(p, now)),
        ),
        None => format!("- {} [{}] {task}", s.id, s.status.as_str()),
    }
}

fn now_text(p: &Progress) -> String {
    let tokens = format_tokens(p.turn_output_tokens);
    match &p.phase {
        Phase::Queued => "queued (another task is running in this project)".into(),
        Phase::Starting => "starting".into(),
        Phase::ModelThinking => format!("model thinking ({tokens} tokens this turn)"),
        Phase::ModelWriting => format!("model writing ({tokens} tokens this turn)"),
        Phase::Tool(label) => format!("running tool {label}"),
        Phase::Verify => format!("running verify (attempt {})", p.verify_attempts + 1),
    }
}

fn elapsed(p: &Progress, now: u64) -> Duration {
    if p.started_at == 0 {
        Duration::ZERO
    } else {
        Duration::from_secs(now.saturating_sub(p.started_at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::TaskStatus;

    fn running(progress: Option<Progress>) -> TaskState {
        TaskState {
            id: "01a2".into(),
            project_root: "/p".into(),
            task: "Add a word bank tab to the app with search and sublists".into(),
            status: TaskStatus::Running,
            report: None,
            pid: 1,
            created_at: 0,
            heartbeat_at: 0,
            progress,
            runs: 1,
        }
    }

    fn busy(now: u64) -> Progress {
        Progress {
            phase: Phase::ModelThinking,
            model_turns: 18,
            tool_calls: 23,
            max_tool_calls: 40,
            verify_attempts: 1,
            max_verify_attempts: 3,
            started_at: now - 372,
            timeout_secs: 1800,
            context_tokens: 46_300,
            turn_output_tokens: 2100,
            last_tool: Some("edit_file a.dart".into()),
        }
    }

    #[test]
    fn running_text_shows_progress() {
        let now = 100_000;
        let t = state_text(&running(Some(busy(now))), now);
        assert!(t.contains("status: running"), "{t}");
        assert!(
            t.contains("now: model thinking (2.1k tokens this turn)"),
            "{t}"
        );
        assert!(
            t.contains("progress: turn 18, tool calls 23/40, verify 1/3, 6m12s of 30m00s"),
            "{t}"
        );
        assert!(t.contains("context: 46.3k tokens"), "{t}");
        assert!(t.contains("last tool: edit_file a.dart"), "{t}");
        assert!(t.contains("run `llm-bridge wait 01a2`"), "{t}");
    }

    #[test]
    fn queued_text() {
        let mut s = running(Some(Progress::default()));
        s.status = TaskStatus::Queued;
        let t = state_text(&s, 5);
        assert!(
            t.contains("now: queued (another task is running in this project)"),
            "{t}"
        );
        assert!(!t.contains("context:"), "{t}");
        assert!(!t.contains("last tool:"), "{t}");
    }

    #[test]
    fn running_without_progress_is_short() {
        let t = state_text(&running(None), 5);
        assert!(t.starts_with("task: 01a2\nstatus: running\n"), "{t}");
        assert!(t.contains("llm-bridge wait 01a2"), "{t}");
        assert!(!t.contains("progress:"), "{t}");
    }

    #[test]
    fn finished_text_is_report() {
        let mut s = running(None);
        s.status = TaskStatus::Success;
        s.report = Some("task: 01a2\nstatus: success".into());
        assert_eq!(state_text(&s, 5), "task: 01a2\nstatus: success");
    }

    #[test]
    fn status_line_is_compact() {
        let now = 100_000;
        let mut p = busy(now);
        p.phase = Phase::Tool("read_file src/a.rs".into());
        let line = status_line(&running(Some(p)), now);
        assert!(
            line.starts_with("- 01a2 [running] running tool read_file src/a.rs"),
            "{line}"
        );
        assert!(line.contains("tool calls 23/40"), "{line}");
        assert!(line.contains("6m12s"), "{line}");
        assert!(
            line.ends_with("Add a word bank tab to the app with search and sublists"),
            "{line}"
        );
    }
}
