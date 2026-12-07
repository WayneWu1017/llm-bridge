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
mod tests;
