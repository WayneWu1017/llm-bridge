//! One task's tool-calling loop: model ⇄ sandboxed tools, then verify, then a report.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::codegraph::{self, CodegraphClient};
use crate::config::Limits;
use crate::llm::{ChatBackend, ChatMessage, ChatRequest, StreamPhase, ToolDef};
use crate::progress::{Phase, ProgressSink};
use crate::prompt::{system_prompt, task_message};
use crate::report::{RunStats, VerifyContext, compute_changes, render};
use crate::sandbox::Sandbox;
use crate::store::{TaskId, TaskRecorder, TaskStatus, TaskStore, now_secs};
use crate::tools::grep::grep;
use crate::tools::read::{list_dir, read_file};
use crate::tools::truncate_output;
use crate::tools::write::{create_file, delete_file, edit_file, move_file};
use crate::verify::{VerifyResult, run_verify_cancellable};

pub const NUDGE: &str = "Use tools to continue, or call finish when done.";

#[derive(Debug, Clone)]
pub struct TaskInput {
    pub id: TaskId,
    pub project_root: PathBuf,
    pub task: String,
    pub files: Vec<String>,
    pub verify: Option<String>,
    /// Extra environment for the verify command (the project's `[env]`, expanded).
    pub verify_env: Vec<(String, String)>,
    /// Command behind the `run_check` tool; None = the tool is not offered.
    pub check: Option<String>,
    /// Sent as `reasoning_effort` with every model request.
    pub reasoning_effort: Option<String>,
    /// Sent as `thinking_budget` with every model request (only with low/medium effort).
    pub thinking_budget: Option<u32>,
    /// This task's limits (already clamped to the global ones).
    pub max_tool_calls: u32,
    pub timeout_secs: u64,
    /// Set when this run continues an earlier one (`continue_task`).
    pub resume: Option<Resume>,
}

/// An earlier run's conversation, to be continued with a new instruction.
#[derive(Debug, Clone)]
pub struct Resume {
    /// Everything saved so far, system message included; sent unchanged.
    pub history: Vec<ChatMessage>,
    /// Appended to the history as a user message.
    pub instruction: String,
    /// 2 for the first continuation, 3 for the next, ...
    pub run: u32,
    /// How the run before this one ended.
    pub previous_status: TaskStatus,
}

#[derive(Debug, Clone)]
pub struct HarnessOutcome {
    pub status: TaskStatus,
    pub report: String,
}

/// Definitions of the built-in file tools plus `finish`.
pub fn local_tool_defs() -> Vec<ToolDef> {
    let def = |name: &str, description: &str, parameters: serde_json::Value| ToolDef {
        name: name.into(),
        description: description.into(),
        parameters,
    };
    vec![
        def(
            "read_file",
            "Read a text file with line numbers (max 400 lines per call). Files over 256 KiB need start_line/end_line; find the part with grep first.",
            json!({"type": "object", "properties": {
                "path": {"type": "string", "description": "Path relative to the repository root"},
                "start_line": {"type": "integer", "description": "First line to show (1-based)"},
                "end_line": {"type": "integer", "description": "Last line to show (inclusive)"}
            }, "required": ["path"]}),
        ),
        def(
            "list_dir",
            "List one directory level (respects .gitignore). Directories end with /.",
            json!({"type": "object", "properties": {
                "path": {"type": "string", "description": "Directory relative to the root; default ."}
            }}),
        ),
        def(
            "grep",
            "Search file contents with a regex (respects .gitignore). Returns path:line: text.",
            json!({"type": "object", "properties": {
                "pattern": {"type": "string", "description": "Regular expression"},
                "path": {"type": "string", "description": "Limit to this file or directory"},
                "glob": {"type": "string", "description": "Only files matching this glob, e.g. *.rs"}
            }, "required": ["pattern"]}),
        ),
        def(
            "edit_file",
            "Replace old_text with new_text in a file. old_text must match exactly one place.",
            json!({"type": "object", "properties": {
                "path": {"type": "string"},
                "old_text": {"type": "string", "description": "Exact current text, copied without line numbers"},
                "new_text": {"type": "string", "description": "Replacement text"}
            }, "required": ["path", "old_text", "new_text"]}),
        ),
        def(
            "create_file",
            "Create a new file (fails if it already exists).",
            json!({"type": "object", "properties": {
                "path": {"type": "string"},
                "content": {"type": "string"}
            }, "required": ["path", "content"]}),
        ),
        def(
            "delete_file",
            "Delete one file. It can be restored by revert_task. Directories are not supported.",
            json!({"type": "object", "properties": {
                "path": {"type": "string"}
            }, "required": ["path"]}),
        ),
        def(
            "move_file",
            "Move or rename one file. 'to' must not exist. Imports and references are not updated: grep for the old path afterwards.",
            json!({"type": "object", "properties": {
                "from": {"type": "string"},
                "to": {"type": "string"}
            }, "required": ["from", "to"]}),
        ),
        def(
            "finish",
            "Call when the task is complete. The project's verify command may run afterwards.",
            json!({"type": "object", "properties": {
                "summary": {"type": "string", "description": "2-4 sentences: what changed and what to double-check"}
            }, "required": ["summary"]}),
        ),
    ]
}

/// Definition of the `run_check` tool: no parameters, the command comes from the project.
pub fn check_tool_def() -> ToolDef {
    ToolDef {
        name: "run_check".into(),
        description: "Run the project's quick check (build / type-check) and show the errors. \
Use it after a batch of edits, before finish. It does not replace finish."
            .into(),
        parameters: json!({"type": "object", "properties": {}}),
    }
}

#[allow(clippy::too_many_arguments)] // each is a distinct dependency of one task run
pub async fn run_task(
    backend: &dyn ChatBackend,
    input: TaskInput,
    limits: &Limits,
    codegraph: Option<Arc<CodegraphClient>>,
    store: &TaskStore,
    log_path: &Path,
    cancel: CancellationToken,
    progress: ProgressSink,
) -> HarnessOutcome {
    progress.update(|p| {
        p.phase = Phase::Starting;
        p.max_tool_calls = input.max_tool_calls;
        p.max_verify_attempts = limits.max_verify_attempts;
        p.timeout_secs = input.timeout_secs;
        if p.started_at == 0 {
            p.started_at = now_secs();
        }
    });
    let sb = match Sandbox::new(&input.project_root) {
        Ok(sb) => sb,
        Err(e) => {
            return HarnessOutcome {
                status: TaskStatus::Error,
                report: format!("task: {}\nstatus: error\nnote: {e}", input.id),
            };
        }
    };
    let rec = match store.recorder(&input.id, sb.root()) {
        Ok(r) => r,
        Err(e) => {
            return HarnessOutcome {
                status: TaskStatus::Error,
                report: format!(
                    "task: {}\nstatus: error\nnote: cannot record task state: {e}",
                    input.id
                ),
            };
        }
    };
    let mut run = Run {
        sb,
        rec,
        codegraph,
        log_path: log_path.to_path_buf(),
        store: store.clone(),
        stats: RunStats {
            run: input.resume.as_ref().map_or(0, |r| r.run),
            continued_from: input.resume.as_ref().map(|r| r.previous_status),
            max_tool_calls: input.max_tool_calls,
            max_verify_attempts: limits.max_verify_attempts,
            reasoning_effort: input.reasoning_effort.clone(),
            ..RunStats::default()
        },
        last_verify: None,
        note: String::new(),
        progress,
        stop: None,
        reminded: false,
    };
    let started = Instant::now();
    let mut status = run.drive(backend, &input, limits, &cancel, started).await;
    run.stats.verify_context = match run.stop {
        Some(StopReason::TimeLimit) => VerifyContext::TimeLimit,
        Some(StopReason::ToolLimit) => {
            // The model ran out of tool calls: still tell the caller whether its edits work.
            let changed = !compute_changes(&run.sb, &run.rec.touched()).is_empty();
            if let (true, Some(cmd)) = (changed, input.verify.as_deref()) {
                let remaining = Duration::from_secs(input.timeout_secs)
                    .saturating_sub(started.elapsed())
                    .max(Duration::from_secs(60));
                match run.run_verify(cmd, &input, remaining, &cancel).await {
                    None => status = TaskStatus::Cancelled,
                    Some(v) if v.passed => {
                        // The code works, but the model never said it was done.
                        status = TaskStatus::Success;
                        run.note.push_str(
                            "; verify passed, but the model never called finish, so the work may be incomplete; compare the diff with the task",
                        );
                    }
                    Some(_) => {}
                }
                VerifyContext::AfterToolLimit
            } else {
                VerifyContext::Normal
            }
        }
        None => VerifyContext::Normal,
    };
    run.stats.elapsed = started.elapsed();
    let _ = run.rec.finalize();
    let changes = compute_changes(&run.sb, &run.rec.touched());
    let report = render(
        &input.id,
        status,
        &changes,
        run.last_verify.as_ref(),
        input.verify.as_deref(),
        &run.stats,
        &run.note,
    );
    HarnessOutcome { status, report }
}

struct Run {
    store: TaskStore,
    sb: Sandbox,
    rec: TaskRecorder,
    codegraph: Option<Arc<CodegraphClient>>,
    log_path: PathBuf,
    stats: RunStats,
    last_verify: Option<VerifyResult>,
    note: String,
    progress: ProgressSink,
    stop: Option<StopReason>,
    /// The near-limit reminder was already sent.
    reminded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopReason {
    ToolLimit,
    TimeLimit,
}

/// One nudge to wrap up when few tool calls or little time is left.
pub fn limit_reminder(
    tool_calls: u32,
    max_calls: u32,
    elapsed: Duration,
    timeout: Duration,
) -> Option<String> {
    let calls_left = max_calls.saturating_sub(tool_calls);
    if calls_left == 0 {
        return None;
    }
    let low_calls = calls_left <= (max_calls / 8).max(3);
    let low_time = elapsed >= timeout * 4 / 5;
    if !(low_calls || low_time) {
        return None;
    }
    let minutes_left = timeout
        .saturating_sub(elapsed)
        .as_secs()
        .div_ceil(60)
        .max(1);
    Some(format!(
        "Only {calls_left} tool calls left (about {minutes_left} minutes). \
Stop exploring: make the remaining edits now and call finish."
    ))
}

impl Run {
    async fn drive(
        &mut self,
        backend: &dyn ChatBackend,
        input: &TaskInput,
        limits: &Limits,
        cancel: &CancellationToken,
        started: Instant,
    ) -> TaskStatus {
        let mut tools = local_tool_defs();
        if input.check.is_some() {
            tools.push(check_tool_def());
        }
        if self.codegraph.is_some() {
            tools.extend(codegraph::tool_defs());
        }
        let mut messages = match &input.resume {
            Some(r) => {
                let mut m = r.history.clone();
                m.push(ChatMessage::user(r.instruction.clone()));
                m
            }
            None => vec![
                ChatMessage::system(system_prompt(
                    self.codegraph.is_some(),
                    input.check.is_some(),
                )),
                ChatMessage::user(task_message(&input.task, &input.files)),
            ],
        };
        // Messages before this index are on disk; only whole batches are ever saved.
        let mut saved = input.resume.as_ref().map_or(0, |r| r.history.len());
        self.save_messages(&input.id, &messages, &mut saved);
        let budget = Duration::from_secs(input.timeout_secs);
        let sink = self.progress.clone();
        let on_delta = move |p: StreamPhase| {
            sink.update(|g| {
                g.phase = match p {
                    StreamPhase::Thinking => Phase::ModelThinking,
                    StreamPhase::Writing => Phase::ModelWriting,
                };
                g.turn_output_tokens += 1;
            })
        };

        for round in 0.. {
            if cancel.is_cancelled() {
                return TaskStatus::Cancelled;
            }
            if self.stats.tool_calls >= input.max_tool_calls {
                self.stop = Some(StopReason::ToolLimit);
                self.note = format!(
                    "stopped after {} tool calls without finishing",
                    self.stats.tool_calls
                );
                return TaskStatus::GaveUp;
            }
            if started.elapsed() >= budget {
                self.stop = Some(StopReason::TimeLimit);
                self.note = format!("stopped after the {}s task time limit", budget.as_secs());
                return TaskStatus::GaveUp;
            }
            let request_len = messages.len();
            self.progress.update(|p| {
                p.model_turns += 1;
                p.phase = Phase::ModelThinking;
                p.turn_output_tokens = 0;
            });
            let request = ChatRequest {
                messages: &messages,
                tools: &tools,
                reasoning_effort: input.reasoning_effort.as_deref(),
                thinking_budget: input.thinking_budget,
            };
            // A streaming turn never hits the idle timeout, so the task limit is enforced here.
            let deadline = tokio::time::Instant::from_std(started + budget);
            let outcome = tokio::select! {
                _ = cancel.cancelled() => return TaskStatus::Cancelled,
                _ = tokio::time::sleep_until(deadline) => {
                    self.stop = Some(StopReason::TimeLimit);
                    self.note = format!("stopped after the {}s task time limit", budget.as_secs());
                    return TaskStatus::GaveUp;
                }
                r = backend.chat(request, &on_delta) => r,
            };
            let outcome = match outcome {
                Ok(o) => o,
                Err(e) => {
                    self.note = e.to_string();
                    return TaskStatus::Error;
                }
            };
            self.stats.model_turns += 1;
            self.stats.peak_context = self.stats.peak_context.max(outcome.prompt_tokens);
            self.stats.completion_tokens += outcome.completion_tokens;
            self.stats.prompt_tokens += outcome.prompt_tokens;
            if let Some(cached) = outcome.cache_n {
                self.stats.cached_tokens += cached;
                self.stats.cache_reported_turns += 1;
            }
            if let Some(r) = outcome.reasoning_tokens {
                *self.stats.reasoning_tokens.get_or_insert(0) += r;
            }
            let context = outcome.prompt_tokens;
            self.progress.update(|p| p.context_tokens = context);
            let calls = outcome.message.tool_calls.clone().unwrap_or_default();
            messages.push(outcome.message);

            let mut logged = Vec::new();
            if calls.is_empty() {
                self.stats.tool_calls += 1;
                let n = self.stats.tool_calls;
                self.progress.update(|p| p.tool_calls = n);
                messages.push(ChatMessage::user(NUDGE));
            }
            let mut finished = None;
            // `run_check` and then `finish` run after the other calls of the same batch, so
            // the check and the verify command see their edits.
            let ordered = calls
                .iter()
                .filter(|c| !matches!(c.function.name.as_str(), "run_check" | "finish"))
                .chain(calls.iter().filter(|c| c.function.name == "run_check"))
                .chain(calls.iter().filter(|c| c.function.name == "finish"));
            for call in ordered {
                if finished.is_some() {
                    // A second `finish` in the same batch: answer it, so the saved
                    // conversation has a result for every call, but do no work.
                    messages.push(ChatMessage::tool_result(
                        &call.id,
                        "ignored: the task already finished",
                    ));
                    continue;
                }
                self.stats.tool_calls += 1;
                let n = self.stats.tool_calls;
                self.progress.update(|p| p.tool_calls = n);
                let result = if call.function.name == "finish" {
                    match self
                        .finish(&call.function.arguments, input, limits, started, cancel)
                        .await
                    {
                        FinishOutcome::Done(status, text) => {
                            finished = Some(status);
                            text
                        }
                        FinishOutcome::Retry(feedback) => feedback,
                    }
                } else if call.function.name == "run_check" && input.check.is_some() {
                    self.progress.update(|p| {
                        p.phase = Phase::Tool("run_check".into());
                        p.last_tool = Some("run_check".into());
                    });
                    match self.run_check(input, limits, started, cancel).await {
                        Some(text) => text,
                        None => return TaskStatus::Cancelled,
                    }
                } else {
                    let label = tool_label(&call.function.name, &call.function.arguments);
                    self.progress.update(|p| {
                        p.phase = Phase::Tool(label.clone());
                        p.last_tool = Some(label);
                    });
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return TaskStatus::Cancelled,
                        r = self.dispatch(&call.function.name, &call.function.arguments) => r,
                    }
                };
                logged.push(json!({
                    "name": call.function.name,
                    "arguments": call.function.arguments,
                    "result": result.chars().take(500).collect::<String>(),
                }));
                messages.push(ChatMessage::tool_result(&call.id, result));
            }
            if finished.is_none() && !self.reminded {
                let tip = limit_reminder(
                    self.stats.tool_calls,
                    input.max_tool_calls,
                    started.elapsed(),
                    budget,
                );
                if let Some(tip) = tip {
                    // Appended, never inserted: earlier messages stay byte-identical for the cache.
                    messages.push(ChatMessage::user(tip));
                    self.reminded = true;
                }
            }
            self.save_messages(&input.id, &messages, &mut saved);
            self.log(json!({
                "round": round,
                "request_messages": request_len,
                "tool_calls": logged,
                "cache_n": outcome.cache_n,
                "prompt_tokens": outcome.prompt_tokens,
                "completion_tokens": outcome.completion_tokens,
            }));
            if let Some(status) = finished {
                return status;
            }
        }
        unreachable!("loop exits by return")
    }

    async fn finish(
        &mut self,
        raw_args: &str,
        input: &TaskInput,
        limits: &Limits,
        started: Instant,
        cancel: &CancellationToken,
    ) -> FinishOutcome {
        self.note = serde_json::from_str::<serde_json::Value>(raw_args)
            .ok()
            .and_then(|v| v.get("summary").and_then(|s| s.as_str()).map(String::from))
            .unwrap_or_default();
        let Some(cmd) = input.verify.as_deref() else {
            return FinishOutcome::Done(TaskStatus::Success, "finished".into());
        };
        let remaining = Duration::from_secs(input.timeout_secs)
            .saturating_sub(started.elapsed())
            .max(Duration::from_secs(10));
        let Some(result) = self.run_verify(cmd, input, remaining, cancel).await else {
            return FinishOutcome::Done(
                TaskStatus::Cancelled,
                "cancelled before verification finished".into(),
            );
        };
        let feedback = format!(
            "Verification `{cmd}` failed. Fix the problem, then call finish again.\n{}",
            result.tail
        );
        if result.passed {
            FinishOutcome::Done(TaskStatus::Success, "finished".into())
        } else if self.stats.verify_attempts >= limits.max_verify_attempts {
            FinishOutcome::Done(TaskStatus::VerifyFailed, truncate_output(feedback))
        } else {
            FinishOutcome::Retry(truncate_output(feedback))
        }
    }

    /// Run the project's quick check for the model; None when cancelled meanwhile.
    /// It is not a verify attempt: `finish` still runs the real verify command.
    async fn run_check(
        &mut self,
        input: &TaskInput,
        limits: &Limits,
        started: Instant,
        cancel: &CancellationToken,
    ) -> Option<String> {
        let Some(cmd) = input.check.as_deref() else {
            return Some("Error: no check command is configured".into());
        };
        self.stats.check_calls += 1;
        if self.stats.check_calls > limits.max_check_calls {
            return Some(format!(
                "Error: check limit reached ({}); fix what you know and call finish",
                limits.max_check_calls
            ));
        }
        let remaining = Duration::from_secs(input.timeout_secs)
            .saturating_sub(started.elapsed())
            .max(Duration::from_secs(10));
        let timeout = remaining.min(Duration::from_secs(limits.check_timeout_secs));
        let result =
            run_verify_cancellable(cmd, self.sb.root(), timeout, cancel, &input.verify_env).await;
        if cancel.is_cancelled() {
            return None;
        }
        self.stats.last_check_passed = Some(result.passed);
        Some(check_result_text(&result))
    }

    /// Run the verify command once and record it; None when cancelled meanwhile.
    async fn run_verify(
        &mut self,
        cmd: &str,
        input: &TaskInput,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Option<VerifyResult> {
        self.progress.update(|p| p.phase = Phase::Verify);
        let result =
            run_verify_cancellable(cmd, self.sb.root(), timeout, cancel, &input.verify_env).await;
        if cancel.is_cancelled() {
            return None;
        }
        self.stats.verify_attempts += 1;
        let attempts = self.stats.verify_attempts;
        self.progress.update(|p| p.verify_attempts = attempts);
        self.last_verify = Some(result.clone());
        Some(result)
    }

    /// Run one non-finish tool; every failure becomes an `Error: …` string for the model.
    async fn dispatch(&mut self, name: &str, raw_args: &str) -> String {
        let args: serde_json::Value = match serde_json::from_str(raw_args) {
            Ok(v @ serde_json::Value::Object(_)) => v,
            Ok(_) => return "Error: arguments must be a JSON object".into(),
            Err(e) => return format!("Error: arguments are not valid JSON ({e})"),
        };
        let result = match name {
            "read_file" => arg(&args, "path").and_then(|p| {
                read_file(
                    &self.sb,
                    p,
                    opt_usize(&args, "start_line"),
                    opt_usize(&args, "end_line"),
                )
                .map_err(|e| e.to_string())
            }),
            "list_dir" => {
                list_dir(&self.sb, opt_str(&args, "path").unwrap_or(".")).map_err(|e| e.to_string())
            }
            "grep" => arg(&args, "pattern").and_then(|pat| {
                grep(
                    &self.sb,
                    pat,
                    opt_str(&args, "path"),
                    opt_str(&args, "glob"),
                )
                .map_err(|e| e.to_string())
            }),
            "edit_file" => (|| {
                let (p, old, new) = (
                    arg(&args, "path")?,
                    arg(&args, "old_text")?,
                    arg(&args, "new_text")?,
                );
                edit_file(&self.sb, &self.rec, p, old, new).map_err(|e| e.to_string())
            })(),
            "create_file" => (|| {
                let (p, content) = (arg(&args, "path")?, arg(&args, "content")?);
                create_file(&self.sb, &self.rec, p, content).map_err(|e| e.to_string())
            })(),
            "delete_file" => arg(&args, "path")
                .and_then(|p| delete_file(&self.sb, &self.rec, p).map_err(|e| e.to_string())),
            "move_file" => (|| {
                let (from, to) = (arg(&args, "from")?, arg(&args, "to")?);
                move_file(&self.sb, &self.rec, from, to).map_err(|e| e.to_string())
            })(),
            other if codegraph::is_codegraph_tool(other) => match &self.codegraph {
                Some(cg) => cg.call(other, args.clone()).await,
                None => Err(format!("unknown tool '{other}'")),
            },
            other => Err(format!(
                "unknown tool '{other}'; available: read_file, list_dir, grep, edit_file, create_file, delete_file, move_file, finish"
            )),
        };
        match result {
            Ok(text) => truncate_output(text),
            Err(e) => truncate_output(format!("Error: {e}")),
        }
    }

    /// Append `messages[*saved..]` to the task's saved conversation. A failure is only
    /// logged: the task goes on, it just could not be continued later.
    fn save_messages(&self, id: &str, messages: &[ChatMessage], saved: &mut usize) {
        match self.store.append_messages(id, &messages[*saved..]) {
            Ok(()) => *saved = messages.len(),
            Err(e) => tracing::warn!("cannot save the conversation of task {id}: {e}"),
        }
    }

    fn log(&self, entry: serde_json::Value) {
        use std::io::Write;
        if let Some(parent) = self.log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
        {
            let _ = writeln!(f, "{entry}");
        }
    }
}

enum FinishOutcome {
    /// The task ends; the text is the `finish` call's result in the saved conversation.
    Done(TaskStatus, String),
    Retry(String),
}

/// What the model sees after `run_check`.
fn check_result_text(r: &VerifyResult) -> String {
    let text = if r.passed {
        "check passed".to_string()
    } else if r.timed_out {
        "check timed out; narrow what you changed, or call finish".to_string()
    } else {
        let why = match r.exit_code {
            Some(code) => format!("exit {code}"),
            None => "no exit code".to_string(),
        };
        format!("check failed ({why}):\n{}", r.tail)
    };
    truncate_output(text)
}

/// `name path` when the call has a string `path` argument, else just `name`.
fn tool_label(name: &str, raw_args: &str) -> String {
    let path = serde_json::from_str::<serde_json::Value>(raw_args)
        .ok()
        .and_then(|v| {
            ["path", "from"]
                .iter()
                .find_map(|k| v.get(*k).and_then(|p| p.as_str()).map(String::from))
        });
    match path {
        Some(p) => format!("{name} {p}"),
        None => name.to_string(),
    }
}

fn arg<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("missing required string argument '{key}'"))
}

fn opt_str<'a>(args: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(|v| v.as_str())
}

fn opt_usize(args: &serde_json::Value, key: &str) -> Option<usize> {
    args.get(key).and_then(|v| v.as_u64()).map(|n| n as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{ChatOutcome, LlmError};
    use crate::progress::{Progress, ProgressSink};
    use crate::testing::{ScriptedBackend, git_project, raw_tool_turn, text_turn, tool_turn};
    use serde_json::json;

    struct Env {
        proj: tempfile::TempDir,
        _data: tempfile::TempDir,
        store: TaskStore,
        log: PathBuf,
    }

    fn env() -> Env {
        let proj = git_project();
        let data = tempfile::tempdir().unwrap();
        let store = TaskStore::new(data.path()).unwrap();
        let log = data.path().join("t1.jsonl");
        Env {
            proj,
            _data: data,
            store,
            log,
        }
    }

    fn input(e: &Env, verify: Option<&str>) -> TaskInput {
        TaskInput {
            id: "t1".into(),
            project_root: e.proj.path().into(),
            task: "change hello to bye".into(),
            files: vec!["src/a.txt".into()],
            verify: verify.map(String::from),
            verify_env: Vec::new(),
            check: None,
            reasoning_effort: None,
            thinking_budget: None,
            max_tool_calls: 40,
            timeout_secs: 60,
            resume: None,
        }
    }

    /// Every assistant tool call has its tool result before anything else follows.
    fn assert_consistent(msgs: &[ChatMessage]) {
        let mut pending: Vec<String> = Vec::new();
        for m in msgs {
            match m.role.as_str() {
                "tool" => {
                    let id = m.tool_call_id.clone().unwrap();
                    let at = pending.iter().position(|p| *p == id);
                    assert!(at.is_some(), "tool result {id} without a call: {msgs:#?}");
                    pending.remove(at.unwrap());
                }
                role => {
                    assert!(
                        pending.is_empty(),
                        "{pending:?} unanswered before a {role} message"
                    );
                    if let Some(calls) = &m.tool_calls {
                        pending = calls.iter().map(|c| c.id.clone()).collect();
                    }
                }
            }
        }
        assert!(
            pending.is_empty(),
            "unanswered tool calls at the end: {pending:?}"
        );
    }

    fn saved(e: &Env) -> Vec<ChatMessage> {
        e.store.load_messages("t1").unwrap().unwrap_or_default()
    }

    #[tokio::test]
    async fn conversation_is_saved_after_each_batch() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn("read_file", json!({"path": "src/a.txt"})),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
        assert_eq!(out.status, TaskStatus::Success);
        let msgs = saved(&e);
        let roles: Vec<&str> = msgs.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(
            roles,
            ["system", "user", "assistant", "tool", "assistant", "tool"]
        );
        assert_eq!(msgs.last().unwrap().content.as_deref(), Some("finished"));
        assert_consistent(&msgs);
    }

    #[tokio::test]
    async fn saved_history_has_no_dangling_tool_calls() {
        let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
        let fin = || tool_turn("finish", json!({"summary": "done"}));
        // Tool-call limit.
        let e = env();
        let mut l = limits();
        l.max_tool_calls = 2;
        run_input(
            &e,
            &ScriptedBackend::new(vec![read(), read(), read()]),
            input(&e, None),
            l,
        )
        .await;
        assert_consistent(&saved(&e));
        // Verify attempts used up: the last finish gets the failure text as its result.
        let e = env();
        let (out, _) = run_input(
            &e,
            &ScriptedBackend::new(vec![fin(), fin(), fin()]),
            input(&e, Some("exit 1")),
            limits(),
        )
        .await;
        assert_eq!(out.status, TaskStatus::VerifyFailed);
        let msgs = saved(&e);
        assert_consistent(&msgs);
        assert!(
            msgs.last()
                .unwrap()
                .content
                .as_deref()
                .unwrap()
                .contains("failed")
        );
        // The model server fails on the second turn.
        let e = env();
        let b = ScriptedBackend::new(vec![read(), Err(LlmError::Timeout)]);
        let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
        assert_eq!(out.status, TaskStatus::Error);
        assert_consistent(&saved(&e));
        // Parallel calls with finish in the same batch.
        let e = env();
        let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
            ("read_file", json!({"path": "src/a.txt"})),
            ("finish", json!({"summary": "done"})),
        ])]);
        run_input(&e, &b, input(&e, None), limits()).await;
        assert_consistent(&saved(&e));
    }

    /// Review fix #6: every call of the batch is answered even when `finish` ends the task.
    #[tokio::test]
    async fn two_finish_calls_in_one_batch_are_both_answered() {
        let e = env();
        let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
            ("finish", json!({"summary": "first"})),
            ("finish", json!({"summary": "second"})),
        ])]);
        let (out, p) = run_input(&e, &b, input(&e, None), limits()).await;
        assert_eq!(out.status, TaskStatus::Success);
        let msgs = saved(&e);
        assert_consistent(&msgs);
        let tools: Vec<&str> = msgs
            .iter()
            .filter(|m| m.role == "tool")
            .map(|m| m.content.as_deref().unwrap())
            .collect();
        assert_eq!(tools.len(), 2, "{tools:?}");
        assert_eq!(tools[0], "finished");
        assert!(tools[1].contains("ignored"), "{tools:?}");
        // The ignored call is not work: only the first finish counts as a tool call.
        assert_eq!(p.tool_calls, 1);
    }

    /// Review focus 1: a turn cut off while its tools run leaves no half-answered batch.
    #[tokio::test]
    async fn cancel_mid_batch_does_not_save_the_batch() {
        let e = env();
        let cancel = CancellationToken::new();
        let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
            ("read_file", json!({"path": "src/a.txt"})),
            ("read_file", json!({"path": "src/a.txt"})),
        ])])
        .with_cancel_after_call(cancel.clone());
        let out = run_task(
            &b,
            input(&e, None),
            &limits(),
            None,
            &e.store,
            &e.log,
            cancel,
            ProgressSink::new(Progress::default()).0,
        )
        .await;
        assert_eq!(out.status, TaskStatus::Cancelled);
        let roles: Vec<String> = saved(&e).into_iter().map(|m| m.role).collect();
        assert_eq!(roles, ["system", "user"]);
    }

    #[tokio::test]
    async fn resume_appends_instruction_and_keeps_history_identical() {
        let e = env();
        let b1 = ScriptedBackend::new(vec![
            tool_turn(
                "edit_file",
                json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
            ),
            tool_turn("read_file", json!({"path": "src/a.txt"})),
            tool_turn("read_file", json!({"path": "src/a.txt"})),
        ]);
        let mut l = limits();
        l.max_tool_calls = 2;
        let (first, _) = run_input(&e, &b1, input(&e, None), l).await;
        assert_eq!(first.status, TaskStatus::GaveUp);
        let history = saved(&e);

        let b2 = ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "done"}))]);
        let mut inp = input(&e, None);
        inp.resume = Some(Resume {
            history: history.clone(),
            instruction: "keep going".into(),
            run: 2,
            previous_status: TaskStatus::GaveUp,
        });
        let (second, _) = run_input(&e, &b2, inp, limits()).await;
        assert_eq!(second.status, TaskStatus::Success, "{}", second.report);
        let first_request = b2.requests()[0].clone();
        assert_eq!(&first_request[..history.len()], &history[..]);
        assert_eq!(first_request.len(), history.len() + 1);
        assert_eq!(
            first_request.last().unwrap(),
            &ChatMessage::user("keep going")
        );
        // Counted from zero for this run, and labelled as a continuation.
        assert!(
            second
                .report
                .contains("run: 2 (continued; run 1 ended gave_up)"),
            "{}",
            second.report
        );
        assert!(
            second.report.contains("1/40 tool calls"),
            "{}",
            second.report
        );
        // The saved conversation now holds both runs.
        assert_consistent(&saved(&e));
        assert!(saved(&e).len() > history.len());
    }

    fn limits() -> Limits {
        Limits {
            max_tool_calls: 40,
            max_verify_attempts: 3,
            max_check_calls: 6,
            check_timeout_secs: 60,
            task_timeout_secs: 60,
            request_timeout_secs: 60,
        }
    }

    async fn run(
        e: &Env,
        backend: &ScriptedBackend,
        verify: Option<&str>,
        limits: Limits,
    ) -> HarnessOutcome {
        run_input(e, backend, input(e, verify), limits).await.0
    }

    /// Runs `input` with the task limits taken from `limits`; returns the final progress too.
    async fn run_input(
        e: &Env,
        backend: &ScriptedBackend,
        mut input: TaskInput,
        limits: Limits,
    ) -> (HarnessOutcome, Progress) {
        input.max_tool_calls = limits.max_tool_calls;
        input.timeout_secs = limits.task_timeout_secs;
        let (sink, _rx) = ProgressSink::new(Progress::default());
        let out = run_task(
            backend,
            input,
            &limits,
            None,
            &e.store,
            &e.log,
            CancellationToken::new(),
            sink.clone(),
        )
        .await;
        (out, sink.get())
    }

    fn edit_then_finish() -> Vec<Result<ChatOutcome, LlmError>> {
        vec![
            tool_turn("read_file", json!({"path": "src/a.txt"})),
            tool_turn(
                "edit_file",
                json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
            ),
            tool_turn("finish", json!({"summary": "Replaced hello with bye."})),
        ]
    }

    fn tool_results(msgs: &[crate::llm::ChatMessage]) -> Vec<String> {
        msgs.iter()
            .filter(|m| m.role == "tool")
            .map(|m| m.content.clone().unwrap_or_default())
            .collect()
    }

    #[tokio::test]
    async fn happy_path_edit_then_finish() {
        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        let out = run(&e, &b, Some("exit 0"), limits()).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        assert_eq!(
            std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
            "bye\n"
        );
        assert!(out.report.contains("changed: src/a.txt (+1 -1)"));
        assert!(out.report.contains("verify: `exit 0` passed"));
        assert!(out.report.contains("note: Replaced hello with bye."));
        // The first request carries the system prompt and the task with file hints.
        let first = &b.requests()[0];
        assert_eq!(first[0].role, "system");
        assert!(first[1].content.as_deref().unwrap().contains("- src/a.txt"));
    }

    #[tokio::test]
    async fn history_is_append_only() {
        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        run(&e, &b, None, limits()).await;
        let reqs = b.requests();
        assert_eq!(reqs.len(), 3);
        for pair in reqs.windows(2) {
            let (prev, next) = (&pair[0], &pair[1]);
            assert!(next.len() > prev.len());
            assert_eq!(&next[..prev.len()], &prev[..]);
        }
    }

    #[tokio::test]
    async fn malformed_arguments_are_returned_as_error() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            raw_tool_turn("read_file", "{not json"),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let out = run(&e, &b, None, limits()).await;
        assert_eq!(out.status, TaskStatus::Success);
        let results = tool_results(&b.requests()[1]);
        assert!(results[0].starts_with("Error:"), "{results:?}");
    }

    #[tokio::test]
    async fn missing_required_argument_is_error() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn("read_file", json!({})),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        run(&e, &b, None, limits()).await;
        let results = tool_results(&b.requests()[1]);
        assert!(results[0].contains("path"), "{results:?}");
        assert!(results[0].starts_with("Error:"));
    }

    #[tokio::test]
    async fn unknown_tool_is_returned_as_error() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn("run_shell", json!({"cmd": "rm -rf /"})),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let out = run(&e, &b, None, limits()).await;
        assert_eq!(out.status, TaskStatus::Success);
        let results = tool_results(&b.requests()[1]);
        assert!(results[0].contains("unknown tool"), "{results:?}");
        assert!(results[0].contains("delete_file"), "{results:?}");
        assert!(results[0].contains("move_file"), "{results:?}");
    }

    #[tokio::test]
    async fn text_reply_gets_nudged() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            text_turn("I think I am done?"),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        run(&e, &b, None, limits()).await;
        let second = &b.requests()[1];
        assert_eq!(second.last().unwrap().role, "user");
        assert_eq!(second.last().unwrap().content.as_deref(), Some(NUDGE));
    }

    #[tokio::test]
    async fn verify_failure_feeds_back_then_succeeds() {
        let e = env();
        let verify = if cfg!(windows) {
            "if exist ok.marker (exit 0) else (echo compile error E0308& echo.> ok.marker& exit 1)"
        } else {
            "test -f ok.marker || { echo compile error E0308; touch ok.marker; exit 1; }"
        };
        let b = ScriptedBackend::new(vec![
            tool_turn("finish", json!({"summary": "first try"})),
            tool_turn("finish", json!({"summary": "fixed"})),
        ]);
        let out = run(&e, &b, Some(verify), limits()).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        assert!(out.report.contains("2/3 verify attempts"));
        let results = tool_results(&b.requests()[1]);
        assert!(results[0].contains("E0308"), "{results:?}");
    }

    #[tokio::test]
    async fn verify_exhausted_is_verify_failed() {
        let e = env();
        let mut script = edit_then_finish();
        script.push(tool_turn("finish", json!({"summary": "again"})));
        let b = ScriptedBackend::new(script);
        let mut l = limits();
        l.max_verify_attempts = 2;
        let out = run(&e, &b, Some("exit 1"), l).await;
        assert_eq!(out.status, TaskStatus::VerifyFailed, "{}", out.report);
        assert_eq!(
            std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
            "bye\n",
            "changes are kept"
        );
    }

    #[tokio::test]
    async fn round_limit_gives_up() {
        let e = env();
        let script = (0..10)
            .map(|_| tool_turn("read_file", json!({"path": "src/a.txt"})))
            .collect();
        let b = ScriptedBackend::new(script);
        let mut l = limits();
        l.max_tool_calls = 3;
        let out = run(&e, &b, None, l).await;
        assert_eq!(out.status, TaskStatus::GaveUp);
        assert_eq!(b.requests().len(), 3);
    }

    #[tokio::test]
    async fn llm_error_is_error_status() {
        let e = env();
        let b = ScriptedBackend::new(vec![Err(LlmError::Unreachable(
            "http://127.0.0.1:47831/v1".into(),
        ))]);
        let out = run(&e, &b, None, limits()).await;
        assert_eq!(out.status, TaskStatus::Error);
        assert!(out.report.contains("http://127.0.0.1:47831/v1"));
    }

    #[tokio::test]
    async fn non_git_project_is_error() {
        let e = env();
        std::fs::remove_dir(e.proj.path().join(".git")).unwrap();
        let b = ScriptedBackend::new(vec![]);
        let out = run(&e, &b, None, limits()).await;
        assert_eq!(out.status, TaskStatus::Error);
        assert!(out.report.contains("git"));
    }

    #[tokio::test]
    async fn cancel_stops_loop() {
        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        let cancel = CancellationToken::new();
        cancel.cancel();
        let out = run_task(
            &b,
            input(&e, None),
            &limits(),
            None,
            &e.store,
            &e.log,
            cancel,
            ProgressSink::new(Progress::default()).0,
        )
        .await;
        assert_eq!(out.status, TaskStatus::Cancelled);
        assert!(b.requests().is_empty());
    }

    #[tokio::test]
    async fn cancel_interrupts_verify() {
        let e = env();
        let b = ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "done"}))]);
        let slow = if cfg!(windows) {
            "ping -n 30 127.0.0.1 >nul"
        } else {
            "sleep 30"
        };
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            c2.cancel();
        });
        let start = Instant::now();
        let out = run_task(
            &b,
            input(&e, Some(slow)),
            &limits(),
            None,
            &e.store,
            &e.log,
            cancel,
            ProgressSink::new(Progress::default()).0,
        )
        .await;
        assert_eq!(out.status, TaskStatus::Cancelled, "{}", out.report);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn finish_in_same_batch_runs_after_other_calls() {
        let e = env();
        let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
            ("finish", json!({"summary": "done"})),
            (
                "edit_file",
                json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
            ),
        ])]);
        let out = run(&e, &b, None, limits()).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        assert_eq!(
            std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
            "bye\n"
        );
        assert!(out.report.contains("changed: src/a.txt"));
    }

    /// A check command that passes only when `src/a.txt` contains `bye`.
    fn check_wants_bye() -> &'static str {
        if cfg!(windows) {
            r"findstr bye src\a.txt >nul"
        } else {
            "grep -q bye src/a.txt"
        }
    }

    /// Appends a line to `calls.log` on every run, then exits 0.
    fn check_counts_calls() -> &'static str {
        if cfg!(windows) {
            "echo x>> calls.log"
        } else {
            "echo x >> calls.log"
        }
    }

    fn slow_command() -> &'static str {
        if cfg!(windows) {
            "ping -n 30 127.0.0.1 >nul"
        } else {
            "sleep 30"
        }
    }

    fn edit_call() -> serde_json::Value {
        json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"})
    }

    fn with_check(e: &Env, verify: Option<&str>, check: &str) -> TaskInput {
        let mut inp = input(e, verify);
        inp.check = Some(check.into());
        inp
    }

    #[tokio::test]
    async fn check_tool_is_offered_only_with_a_check_command() {
        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        run(&e, &b, None, limits()).await;
        assert!(
            b.tool_names
                .lock()
                .unwrap()
                .iter()
                .all(|names| !names.contains(&"run_check".to_string()))
        );
        assert!(!local_tool_defs().iter().any(|d| d.name == "run_check"));

        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        run_input(&e, &b, with_check(&e, None, "exit 0"), limits()).await;
        assert!(
            b.tool_names
                .lock()
                .unwrap()
                .iter()
                .all(|names| names.contains(&"run_check".to_string()))
        );
    }

    #[tokio::test]
    async fn prompt_mentions_run_check_only_when_available() {
        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        run(&e, &b, None, limits()).await;
        let plain = b.requests()[0][0].content.clone().unwrap();
        assert!(!plain.contains("run_check"));

        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        run_input(&e, &b, with_check(&e, None, "exit 0"), limits()).await;
        let with = b.requests()[0][0].content.clone().unwrap();
        assert!(with.contains("run_check"));
    }

    #[tokio::test]
    async fn run_check_failure_then_pass_then_finish_still_verifies() {
        let e = env();
        let check = if cfg!(windows) {
            "if exist ok.marker (exit 0) else (echo compile error E0308& echo.> ok.marker& exit 1)"
        } else {
            "test -f ok.marker || { echo compile error E0308; touch ok.marker; exit 1; }"
        };
        let b = ScriptedBackend::new(vec![
            tool_turn("edit_file", edit_call()),
            tool_turn("run_check", json!({})),
            tool_turn("run_check", json!({})),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let (out, _) = run_input(&e, &b, with_check(&e, Some("exit 0"), check), limits()).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        // The checks did not use up a verify attempt; finish ran the real verify once.
        assert!(out.report.contains("1/3 verify attempts"), "{}", out.report);
        assert!(
            out.report.contains("checks: 2 (last: passed)"),
            "{}",
            out.report
        );
        let reqs = b.requests();
        let first = tool_results(&reqs[2]);
        assert!(first.last().unwrap().contains("E0308"), "{first:?}");
        assert!(first.last().unwrap().starts_with("check failed (exit 1)"));
        let second = tool_results(&reqs[3]);
        assert_eq!(second.last().unwrap(), "check passed");
        assert_consistent(&saved(&e));
    }

    #[tokio::test]
    async fn run_check_runs_after_edits_in_the_same_batch() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            // run_check is listed first on purpose.
            crate::testing::multi_tool_turn(&[
                ("run_check", json!({})),
                ("edit_file", edit_call()),
            ]),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let (out, _) = run_input(&e, &b, with_check(&e, None, check_wants_bye()), limits()).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        let results = tool_results(&b.requests()[1]);
        assert!(results[0].starts_with("edited src/a.txt"), "{results:?}");
        assert_eq!(results[1], "check passed", "{results:?}");
        assert_consistent(&saved(&e));
    }

    #[tokio::test]
    async fn run_check_limit_blocks_the_command() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn("run_check", json!({})),
            tool_turn("run_check", json!({})),
            tool_turn("run_check", json!({})),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let mut l = limits();
        l.max_check_calls = 2;
        let (out, p) = run_input(&e, &b, with_check(&e, None, check_counts_calls()), l).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        let log = std::fs::read_to_string(e.proj.path().join("calls.log")).unwrap();
        assert_eq!(log.lines().count(), 2, "{log:?}");
        let third = tool_results(&b.requests()[3]);
        assert!(third.last().unwrap().contains("check limit reached"));
        // The refused call still counts as a tool call: 3 checks + finish.
        assert_eq!(p.tool_calls, 4);
        assert!(out.report.contains("checks: 3"), "{}", out.report);
    }

    #[tokio::test]
    async fn run_check_timeout_is_reported() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn("run_check", json!({})),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let mut l = limits();
        l.check_timeout_secs = 1;
        let (out, _) = run_input(&e, &b, with_check(&e, None, slow_command()), l).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        let results = tool_results(&b.requests()[1]);
        assert!(results[0].contains("timed out"), "{results:?}");
        assert!(
            out.report.contains("checks: 1 (last: failed)"),
            "{}",
            out.report
        );
    }

    #[tokio::test]
    async fn cancel_interrupts_run_check() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn("run_check", json!({})),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            c2.cancel();
        });
        let start = Instant::now();
        let out = run_task(
            &b,
            with_check(&e, None, slow_command()),
            &limits(),
            None,
            &e.store,
            &e.log,
            cancel,
            ProgressSink::new(Progress::default()).0,
        )
        .await;
        assert_eq!(out.status, TaskStatus::Cancelled, "{}", out.report);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        assert_consistent(&saved(&e));
    }

    #[tokio::test]
    async fn log_file_written() {
        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        run(&e, &b, None, limits()).await;
        let log = std::fs::read_to_string(&e.log).unwrap();
        assert_eq!(log.lines().count(), 3);
        let first: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        assert_eq!(first["cache_n"], 90);
        assert_eq!(first["tool_calls"][0]["name"], "read_file");
    }

    #[test]
    fn local_tools_are_defined() {
        let names: Vec<String> = local_tool_defs().into_iter().map(|d| d.name).collect();
        assert_eq!(
            names,
            [
                "read_file",
                "list_dir",
                "grep",
                "edit_file",
                "create_file",
                "delete_file",
                "move_file",
                "finish"
            ]
        );
    }

    #[tokio::test]
    async fn delete_file_through_the_loop() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn("delete_file", json!({"path": "src/a.txt"})),
            tool_turn("finish", json!({"summary": "removed"})),
        ]);
        let out = run(&e, &b, None, limits()).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        assert!(!e.proj.path().join("src/a.txt").exists());
        assert!(
            out.report.contains("changed: src/a.txt (deleted, -1)"),
            "{}",
            out.report
        );
        assert_eq!(tool_results(&b.requests()[1]), ["deleted src/a.txt"]);
    }

    #[tokio::test]
    async fn move_file_through_the_loop() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn("move_file", json!({"from": "src/a.txt", "to": "src/b.txt"})),
            tool_turn("finish", json!({"summary": "renamed"})),
        ]);
        let out = run(&e, &b, None, limits()).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        assert!(
            out.report.contains("src/a.txt (deleted, -1)"),
            "{}",
            out.report
        );
        assert!(out.report.contains("src/b.txt (new, +1)"), "{}", out.report);
        assert_eq!(
            std::fs::read_to_string(e.proj.path().join("src/b.txt")).unwrap(),
            "hello\n"
        );
    }

    #[tokio::test]
    async fn move_then_grep_old_path_then_edit() {
        let e = env();
        std::fs::write(e.proj.path().join("src/user.txt"), "see src/a.txt\n").unwrap();
        let b = ScriptedBackend::new(vec![
            tool_turn("move_file", json!({"from": "src/a.txt", "to": "src/b.txt"})),
            tool_turn("grep", json!({"pattern": "src/a.txt"})),
            tool_turn(
                "edit_file",
                json!({"path": "src/user.txt", "old_text": "src/a.txt", "new_text": "src/b.txt"}),
            ),
            tool_turn("finish", json!({"summary": "renamed and fixed refs"})),
        ]);
        let out = run(&e, &b, None, limits()).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        let results = tool_results(&b.requests()[2]);
        assert!(results[1].contains("src/user.txt"), "{results:?}");
        assert_eq!(
            std::fs::read_to_string(e.proj.path().join("src/user.txt")).unwrap(),
            "see src/b.txt\n"
        );
    }

    #[tokio::test]
    async fn deleted_files_revert_after_the_task() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn("delete_file", json!({"path": "src/a.txt"})),
            tool_turn("finish", json!({"summary": "removed"})),
        ]);
        run(&e, &b, None, limits()).await;
        assert!(!e.proj.path().join("src/a.txt").exists());
        let r = e.store.revert("t1", false).unwrap();
        assert_eq!(r.restored, vec!["src/a.txt".to_string()]);
        assert_eq!(
            std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
            "hello\n"
        );
    }

    #[tokio::test]
    async fn bad_arguments_for_delete_and_move_are_reported_as_errors() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn("delete_file", json!({})),
            tool_turn("move_file", json!({"from": "a"})),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let out = run(&e, &b, None, limits()).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        let r1 = tool_results(&b.requests()[1]);
        assert!(
            r1[0].starts_with("Error:") && r1[0].contains("path"),
            "{r1:?}"
        );
        let r2 = tool_results(&b.requests()[2]);
        assert!(
            r2[1].starts_with("Error:") && r2[1].contains("to"),
            "{r2:?}"
        );
    }

    #[test]
    fn tool_label_uses_from_when_there_is_no_path() {
        assert_eq!(
            tool_label("move_file", r#"{"from":"src/a.rs","to":"src/b.rs"}"#),
            "move_file src/a.rs"
        );
        assert_eq!(tool_label("read_file", r#"{"path":"x"}"#), "read_file x");
    }

    #[tokio::test]
    async fn task_reasoning_reaches_backend() {
        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        let mut inp = input(&e, None);
        inp.reasoning_effort = Some("low".into());
        run_input(&e, &b, inp, limits()).await;
        let efforts = b.efforts.lock().unwrap().clone();
        assert_eq!(efforts.len(), 3);
        assert!(
            efforts.iter().all(|x| x.as_deref() == Some("low")),
            "{efforts:?}"
        );
    }

    #[tokio::test]
    async fn cache_stats_are_summed_over_turns() {
        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
        // Three turns, each prompt 100 tokens with 90 cached.
        assert!(
            out.report
                .contains("prompt computed 30 tokens (cache hit 90%)"),
            "{}",
            out.report
        );
    }

    #[tokio::test]
    async fn cache_stats_are_omitted_when_a_turn_does_not_report() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            text_turn("thinking out loud"),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
        assert!(!out.report.contains("cache hit"), "{}", out.report);
    }

    #[tokio::test]
    async fn task_thinking_budget_reaches_backend() {
        let e = env();
        let b = ScriptedBackend::new(edit_then_finish());
        let mut inp = input(&e, None);
        inp.reasoning_effort = Some("low".into());
        inp.thinking_budget = Some(4096);
        run_input(&e, &b, inp, limits()).await;
        let budgets = b.budgets.lock().unwrap().clone();
        assert_eq!(budgets.len(), 3);
        assert!(budgets.iter().all(|x| *x == Some(4096)), "{budgets:?}");
    }

    #[tokio::test]
    async fn task_tool_limit_is_used() {
        let e = env();
        let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
        let b = ScriptedBackend::new(vec![
            read(),
            read(),
            read(),
            tool_turn("finish", json!({"summary": "x"})),
        ]);
        let mut l = limits();
        l.max_tool_calls = 2;
        let (out, _) = run_input(&e, &b, input(&e, None), l).await;
        assert_eq!(out.status, TaskStatus::GaveUp);
        assert_eq!(b.requests().len(), 2);
    }

    #[tokio::test]
    async fn progress_tracks_turns_and_tools() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn(
                "edit_file",
                json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
            ),
            tool_turn("finish", json!({"summary": "done"})),
        ]);
        let (out, p) = run_input(&e, &b, input(&e, Some("exit 0")), limits()).await;
        assert_eq!(out.status, TaskStatus::Success);
        assert_eq!(p.model_turns, 2);
        assert_eq!(p.tool_calls, 2);
        assert_eq!(p.verify_attempts, 1);
        assert_eq!(p.max_tool_calls, 40);
        assert_eq!(p.last_tool.as_deref(), Some("edit_file src/a.txt"));
        assert_eq!(p.turn_output_tokens, 2);
        assert_eq!(p.context_tokens, 100);
    }

    #[test]
    fn limit_reminder_thresholds() {
        let min = |m: u64| Duration::from_secs(m * 60);
        assert_eq!(limit_reminder(34, 40, min(1), min(30)), None);
        let r = limit_reminder(35, 40, min(1), min(30)).unwrap();
        assert!(r.contains("Only 5 tool calls left"), "{r}");
        let r = limit_reminder(0, 40, min(24), min(30)).unwrap();
        assert!(r.contains("about 6 minutes"), "{r}");
        assert_eq!(limit_reminder(0, 10, min(0), min(30)), None);
        // No tool calls left means no further turn: nothing to remind about (and the
        // saved conversation of a continued task should not end on a stale warning).
        assert_eq!(limit_reminder(40, 40, min(1), min(30)), None);
        assert_eq!(limit_reminder(40, 40, min(29), min(30)), None);
    }

    #[tokio::test]
    async fn reminder_appended_once_and_history_append_only() {
        let e = env();
        let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
        let b = ScriptedBackend::new(vec![
            read(),
            read(),
            read(),
            read(),
            read(),
            tool_turn("finish", json!({"summary": "x"})),
        ]);
        let mut l = limits();
        l.max_tool_calls = 6;
        let (out, _) = run_input(&e, &b, input(&e, None), l).await;
        assert_eq!(out.status, TaskStatus::Success);
        let reqs = b.requests();
        let last = reqs.last().unwrap();
        let reminders = last
            .iter()
            .filter(|m| {
                m.role == "user"
                    && m.content
                        .as_deref()
                        .is_some_and(|c| c.contains("tool calls left"))
            })
            .count();
        assert_eq!(reminders, 1);
        for pair in reqs.windows(2) {
            let (prev, next) = (&pair[0], &pair[1]);
            assert_eq!(&next[..prev.len()], &prev[..]);
        }
    }

    #[tokio::test]
    async fn tool_limit_with_changes_runs_verify() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn(
                "edit_file",
                json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
            ),
            tool_turn("read_file", json!({"path": "src/a.txt"})),
            tool_turn("read_file", json!({"path": "src/a.txt"})),
        ]);
        let mut l = limits();
        l.max_tool_calls = 2;
        let (out, p) = run_input(&e, &b, input(&e, Some("exit 0")), l).await;
        assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
        assert!(
            out.report
                .contains("passed (run after the tool-call limit)"),
            "{}",
            out.report
        );
        assert!(out.report.contains("never called finish"), "{}", out.report);
        assert_eq!(p.verify_attempts, 1);
    }

    fn failing_verify() -> &'static str {
        "exit 1"
    }

    #[tokio::test]
    async fn tool_limit_verify_failed_stays_gave_up() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn(
                "edit_file",
                json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
            ),
            tool_turn("read_file", json!({"path": "src/a.txt"})),
            tool_turn("read_file", json!({"path": "src/a.txt"})),
        ]);
        let mut l = limits();
        l.max_tool_calls = 2;
        let (out, _) = run_input(&e, &b, input(&e, Some(failing_verify())), l).await;
        assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
        assert!(!out.report.contains("never called finish"));
    }

    #[tokio::test]
    async fn tool_limit_without_verify_command_stays_gave_up() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn(
                "edit_file",
                json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
            ),
            tool_turn("read_file", json!({"path": "src/a.txt"})),
            tool_turn("read_file", json!({"path": "src/a.txt"})),
        ]);
        let mut l = limits();
        l.max_tool_calls = 2;
        let (out, _) = run_input(&e, &b, input(&e, None), l).await;
        assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
    }

    #[tokio::test]
    async fn cancel_during_post_limit_verify_is_cancelled() {
        let e = env();
        let b = ScriptedBackend::new(vec![
            tool_turn(
                "edit_file",
                json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
            ),
            tool_turn("read_file", json!({"path": "src/a.txt"})),
        ]);
        let slow = if cfg!(windows) {
            "ping -n 30 127.0.0.1 >nul"
        } else {
            "sleep 30"
        };
        let mut l = limits();
        l.max_tool_calls = 2;
        let mut inp = input(&e, Some(slow));
        inp.max_tool_calls = 2;
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(800)).await;
            c2.cancel();
        });
        let start = Instant::now();
        let out = run_task(
            &b,
            inp,
            &l,
            None,
            &e.store,
            &e.log,
            cancel,
            ProgressSink::new(Progress::default()).0,
        )
        .await;
        assert_eq!(out.status, TaskStatus::Cancelled, "{}", out.report);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn tool_limit_without_changes_skips_verify() {
        let e = env();
        let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
        let b = ScriptedBackend::new(vec![read(), read(), read()]);
        let mut l = limits();
        l.max_tool_calls = 2;
        let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), l).await;
        assert_eq!(out.status, TaskStatus::GaveUp);
        assert!(out.report.contains("not run"), "{}", out.report);
        assert!(!out.report.contains("after the tool-call limit"));
    }

    /// Review fix #1: a model turn that outlasts the task's time limit is cut off.
    #[tokio::test]
    async fn time_limit_applies_during_a_model_turn() {
        let e = env();
        let b = ScriptedBackend::new(edit_then_finish()).with_delay(Duration::from_secs(4));
        let mut l = limits();
        l.task_timeout_secs = 1;
        let start = Instant::now();
        let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), l).await;
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(out.status, TaskStatus::GaveUp);
        assert!(out.report.contains("time limit"), "{}", out.report);
    }
}
