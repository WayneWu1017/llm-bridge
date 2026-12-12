//! The MCP surface the cloud agent sees: delegate / await / cancel / revert / status.

use std::path::PathBuf;
use std::time::Duration;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use serde::Deserialize;

use crate::llm::LlmClient;
use crate::manager::{CancelOutcome, ContinueRequest, DelegateRequest, TaskManager};
use crate::progress::{state_text, status_line};
use crate::store::now_secs;

pub const DEFAULT_WAIT_SECS: u64 = 45;
pub const MAX_WAIT_SECS: u64 = 50;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DelegateParams {
    /// Absolute path of the git repository to work in.
    pub project_root: String,
    /// What to change, with a clear definition of done.
    pub task: String,
    /// Files or symbols the local model should look at first.
    #[serde(default)]
    pub files: Option<Vec<String>>,
    /// Build/test command to verify the change; overrides the project's .llm-bridge.toml.
    /// It already runs under `cmd /C` on Windows and `sh -c` elsewhere:
    /// do not wrap it in another shell.
    #[serde(default)]
    pub verify: Option<String>,
    /// Seconds to wait for the result before returning "running" (default 45).
    #[serde(default)]
    pub wait_secs: Option<u64>,
    /// How long the local model thinks before acting. "low" for small, fully specified
    /// changes; "medium" (default) otherwise; "high" only for tricky logic. Avoid "none":
    /// in tests it made noticeably more mistakes. Ignored when the local server does not
    /// accept this field.
    #[serde(default)]
    pub reasoning: Option<Reasoning>,
    /// Only set this when bridge_status says model switching is supported; naming a model
    /// other than the default on a server that cannot switch returns an error.
    #[serde(default)]
    pub model: Option<String>,
    /// Tool-call budget for this task (default and maximum: the server's limit, 120).
    /// 30 for a change in one file; otherwise leave it unset. A budget that is too small
    /// only ends the task early.
    #[serde(default)]
    pub max_tool_calls: Option<u32>,
    /// Time limit for this task in seconds (60 up to the server's limit, default 3600).
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Reasoning {
    None,
    Low,
    Medium,
    High,
}

impl Reasoning {
    pub fn as_str(self) -> &'static str {
        match self {
            Reasoning::None => "none",
            Reasoning::Low => "low",
            Reasoning::Medium => "medium",
            Reasoning::High => "high",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AwaitParams {
    /// Task id from delegate_task.
    pub task_id: String,
    /// Seconds to wait before returning "running" again (default 45).
    #[serde(default)]
    pub wait_secs: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ContinueParams {
    /// Task id from delegate_task.
    pub task_id: String,
    /// What to do next, e.g. "also handle the empty list" (default: finish the task).
    /// Also how you answer a task that ended needs_input: pass the answer as instruction
    /// (required then).
    #[serde(default)]
    pub instruction: Option<String>,
    /// Tool calls for this run (default: same as the task's last run; at most the server's limit).
    #[serde(default)]
    pub extra_tool_calls: Option<u32>,
    /// Seconds to wait for the result before returning "running" (default 45).
    #[serde(default)]
    pub wait_secs: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TaskIdParams {
    /// Task id from delegate_task.
    pub task_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RevertParams {
    /// Task id from delegate_task.
    pub task_id: String,
    /// Also overwrite files that were changed after the task ended (default false).
    #[serde(default)]
    pub force: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EmptyParams {}

#[derive(Clone)]
pub struct Bridge {
    manager: TaskManager,
    llm: LlmClient,
    tool_router: ToolRouter<Self>,
}

fn ok(text: impl Into<String>) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
}

fn fail(text: impl Into<String>) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::error(vec![ContentBlock::text(text)]))
}

#[tool_router]
impl Bridge {
    pub fn new(manager: TaskManager, llm: LlmClient) -> Self {
        Bridge {
            manager,
            llm,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "Delegate a coding task to the local model. Suited to any task bigger than a small edit (about 40 lines) whose completion a verify command can check (not only that it compiles), including features spanning several files. It reads the repo, edits files directly, runs the verify command and returns a compact report (status, changed files, verify result, note). The task can also end needs_input, carrying a question for you; answer it with continue_task. It cannot change files that run commands or instruct agents (.llm-bridge.toml, .mcp.json and .vscode/ in the root; .claude/, .codex/, .agents/, CLAUDE.md, CLAUDE.local.md, AGENTS.md, AGENTS.override.md, GEMINI.md anywhere): edit those yourself and leave them out of the task. Returns 'running' with a task id if not done within wait_secs."
    )]
    async fn delegate_task(
        &self,
        Parameters(p): Parameters<DelegateParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let req = DelegateRequest {
            project_root: PathBuf::from(&p.project_root),
            task: p.task,
            files: p.files.unwrap_or_default(),
            verify: p.verify,
            reasoning: p.reasoning.map(|r| r.as_str().to_string()),
            model: p.model,
            max_tool_calls: p.max_tool_calls,
            timeout_secs: p.timeout_secs,
        };
        let id = match self.manager.delegate(req).await {
            Ok(id) => id,
            Err(e) => return fail(e),
        };
        self.wait_text(&id, p.wait_secs).await
    }

    #[tool(
        description = "Resume a finished task from where it stopped: same task id, keeps the files it changed and what the local model already read. Use it after gave_up or verify_failed when the changes head the right way, or to ask for a follow-up change after success. Also how you answer a task that ended needs_input: pass the answer as instruction (required then). Returns 'running' with the task id if not done within wait_secs."
    )]
    async fn continue_task(
        &self,
        Parameters(p): Parameters<ContinueParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let req = ContinueRequest {
            task_id: p.task_id,
            instruction: p.instruction,
            extra_tool_calls: p.extra_tool_calls,
        };
        let id = match self.manager.continue_task(req).await {
            Ok(id) => id,
            Err(e) => return fail(e),
        };
        self.wait_text(&id, p.wait_secs).await
    }

    #[tool(description = "Keep waiting for a delegated task; returns its report when done.")]
    async fn await_task(
        &self,
        Parameters(p): Parameters<AwaitParams>,
    ) -> Result<CallToolResult, ErrorData> {
        self.wait_text(&p.task_id, p.wait_secs).await
    }

    #[tool(description = "Stop a running delegated task. Changes made so far are kept.")]
    async fn cancel_task(
        &self,
        Parameters(p): Parameters<TaskIdParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = &p.task_id;
        match self.manager.cancel(id).await {
            Ok(CancelOutcome::AlreadyFinished(s)) => ok(format!(
                "task: {id}\nstatus: {}\nnote: already finished; nothing to cancel",
                s.status.as_str()
            )),
            Ok(CancelOutcome::Stopped(s)) => ok(s
                .report
                .unwrap_or_else(|| format!("task: {id}\nstatus: {}", s.status.as_str()))),
            Ok(CancelOutcome::Stopping) => {
                ok(format!("task: {id}\ncancel requested; still stopping"))
            }
            Ok(CancelOutcome::OtherSession) => fail(format!(
                "task '{id}' runs in another llm-bridge session (another client); cancel it from there"
            )),
            Err(e) => fail(e),
        }
    }

    #[tool(
        description = "Undo a finished task's file changes. Files changed by someone else after the task ended are skipped unless force is true."
    )]
    async fn revert_task(
        &self,
        Parameters(p): Parameters<RevertParams>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.manager.revert(&p.task_id, p.force.unwrap_or(false)) {
            Ok(r) => {
                let list = |v: &[String]| {
                    if v.is_empty() {
                        "(none)".to_string()
                    } else {
                        v.join(", ")
                    }
                };
                ok(format!(
                    "restored: {}\ndeleted: {}\nskipped (changed since task ended; use force=true to overwrite): {}",
                    list(&r.restored),
                    list(&r.deleted),
                    list(&r.skipped_conflicts)
                ))
            }
            Err(e) => fail(e),
        }
    }

    #[tool(
        description = "Check whether the local model server is reachable and list running tasks and tasks waiting for an answer."
    )]
    async fn bridge_status(
        &self,
        Parameters(_): Parameters<EmptyParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let models = tokio::time::timeout(Duration::from_secs(5), self.llm.list_models()).await;
        let reach = match models {
            Ok(Ok(m)) => format!("reachable: yes\nmodels: {}", m.join(", ")),
            Ok(Err(e)) => format!("reachable: no ({e})"),
            Err(_) => "reachable: no (no answer within 5s)".to_string(),
        };
        let active = self.manager.active();
        let tasks = if active.is_empty() {
            "active tasks: (none)".to_string()
        } else {
            let now = now_secs();
            let lines: Vec<String> = active.iter().map(|s| status_line(s, now)).collect();
            format!("active tasks:\n{}", lines.join("\n"))
        };
        let paused = self.manager.paused();
        let tasks = if paused.is_empty() {
            tasks
        } else {
            let now = now_secs();
            let lines: Vec<String> = paused.iter().map(|s| status_line(s, now)).collect();
            format!(
                "{tasks}\nwaiting for your answer (await_task shows the question, continue_task answers):\n{}",
                lines.join("\n")
            )
        };
        let llm = self.manager.llm_config();
        ok(format!(
            "llm-bridge: {}\nlocal model: {}\n{}\ndefault model: {}\n{}\n{}\n{reach}\n{tasks}",
            crate::version::build_id(),
            self.llm.base_url(),
            llm.sends_line(),
            llm.model,
            llm.switching_line(),
            self.manager.web_line()
        ))
    }

    async fn wait_text(
        &self,
        id: &str,
        wait_secs: Option<u64>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.manager.wait(id, effective_wait(wait_secs)).await {
            Ok(state) => ok(state_text(&state, now_secs())),
            Err(e) => fail(e),
        }
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "llm-bridge",
    instructions = "Delegates coding work to a local model to save cloud quota.\nGood fits: any task where you can say what done looks like and a command can check it, not only that it compiles (a feature across several files, a new module, a long test suite, a compile-and-fix loop). Put the definition of done and the decisions already made in `task`, known files/symbols in `files`.\nKeep for yourself what no command can judge: requirements, design, how a screen looks, cross-system behaviour no test exercises, the final review.\nPoor fits: edits of about 40 lines or less (do them yourself, the round trip costs more) and splitting test and implementation into two delegations (hand over both in one task).\nSize it: `reasoning: \"low\"` for small, fully specified changes; default `medium`; `high` only for tricky logic; avoid `none`. `max_tool_calls`: 30 for one file, otherwise leave it unset (limit 120 by default).\nIf the result says status: running, wait without polling: run `llm-bridge wait <task_id> [<task_id> ...]` as a background command (see AGENTS.md / CLAUDE.md), or call await_task.\nTo compare local models, pass `model` to delegate_task, but only when bridge_status says model switching is supported.\nOn gave_up or verify_failed with a diff that heads the right way, call continue_task instead of starting over.\nOn needs_input, answer the question with continue_task (instruction); answer it yourself only when that follows from what the user asked, the code or decisions already made, otherwise ask the user first.\nThe report is compact on purpose: spot-check with `git diff` on the listed files instead of re-reading everything. A passing verify covers only what it runs: read tests the local model wrote.\nIf the change is wrong, call revert_task, or fix it yourself."
)]
impl ServerHandler for Bridge {}

/// Long-poll seconds actually used. Capped so a call never outlives a client's
/// tool timeout (Codex defaults to about 60s).
pub fn effective_wait(wait_secs: Option<u64>) -> u64 {
    wait_secs.unwrap_or(DEFAULT_WAIT_SECS).min(MAX_WAIT_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_is_defaulted_and_capped() {
        assert_eq!(effective_wait(None), DEFAULT_WAIT_SECS);
        assert_eq!(effective_wait(Some(0)), 0);
        assert_eq!(effective_wait(Some(30)), 30);
        assert_eq!(effective_wait(Some(600)), MAX_WAIT_SECS);
        const { assert!(MAX_WAIT_SECS < 60) };
    }
}
