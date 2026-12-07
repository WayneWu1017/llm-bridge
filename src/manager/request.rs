//! The requests `delegate_task` and `continue_task` take, and how their fields are resolved.

use std::path::PathBuf;

use crate::config::{Limits, LlmConfig};

#[derive(Debug, Clone, Default)]
pub struct DelegateRequest {
    pub project_root: PathBuf,
    pub task: String,
    pub files: Vec<String>,
    pub verify: Option<String>,
    /// `none` / `low` / `medium` / `high`; None = the config default.
    pub reasoning: Option<String>,
    /// The model to run on; None = the configured one.
    pub model: Option<String>,
    pub max_tool_calls: Option<u32>,
    pub timeout_secs: Option<u64>,
}

/// The task's tool-call and time limits: requested values clamped to the global ones.
pub fn effective_limits(
    req_calls: Option<u32>,
    req_secs: Option<u64>,
    limits: &Limits,
) -> (u32, u64) {
    let calls = req_calls.map_or(limits.max_tool_calls, |c| {
        c.clamp(1, limits.max_tool_calls.max(1))
    });
    let floor = 60.min(limits.task_timeout_secs);
    let secs = req_secs.map_or(limits.task_timeout_secs, |s| {
        s.clamp(floor, limits.task_timeout_secs)
    });
    (calls, secs)
}

/// The task's level, else the config's; an empty config value means "send nothing".
pub fn effective_reasoning(req: Option<&str>, config: &str) -> Option<String> {
    req.map(String::from)
        .or_else(|| (!config.is_empty()).then(|| config.to_string()))
}

/// Sent as the instruction when `continue_task` is given none.
pub(super) const DEFAULT_CONTINUE: &str =
    "Continue where you stopped. Finish the task, then call finish.";

#[derive(Debug, Clone, Default)]
pub struct ContinueRequest {
    pub task_id: String,
    pub instruction: Option<String>,
    /// Tool calls for this run; default: what the previous run had. Clamped to the global limit.
    pub extra_tool_calls: Option<u32>,
}

/// The per-turn thinking cap to send: only with `low` / `medium` effort, never with
/// `high`, `none` or no effort (measured: a cap on high effort lowers quality).
pub fn effective_thinking_budget(effort: Option<&str>, config_budget: u32) -> Option<u32> {
    (config_budget > 0 && matches!(effort, Some("low" | "medium"))).then_some(config_budget)
}

/// The `(reasoning_effort, thinking_budget)` to put on this task's requests. `requested`
/// is the level the task asked for (or, for `continue_task`, the level saved with it).
/// The level always follows the config; whether it is *sent* follows the server kind and
/// the `send_*` overrides. The budget depends on the level, not on whether the effort is sent.
pub fn request_fields(llm: &LlmConfig, requested: Option<&str>) -> (Option<String>, Option<u32>) {
    let level = effective_reasoning(requested, &llm.reasoning_effort);
    let budget = if llm.sends_thinking_budget() {
        effective_thinking_budget(level.as_deref(), llm.thinking_budget)
    } else {
        None
    };
    let effort = if llm.sends_reasoning_effort() {
        level
    } else {
        None
    };
    (effort, budget)
}

/// What a task's requested model means on this server: `Ok(None)` = run on the configured
/// model (nothing requested, or the same name); `Ok(Some(name))` = a switch the server
/// kind allows (still to be checked against the server's list); `Err` = it cannot switch.
pub fn plan_model(llm: &LlmConfig, requested: Option<&str>) -> Result<Option<String>, String> {
    let name = requested.map(str::trim).unwrap_or_default();
    if name.is_empty() || name == llm.model {
        return Ok(None);
    }
    if !llm.switches_models() {
        return Err(format!(
            "this server ({}) cannot switch models per task; change `model` in the llm-bridge config and restart the client",
            llm.server.as_str()
        ));
    }
    Ok(Some(name.to_string()))
}

/// `name` must be one of the names the server lists (exact match).
pub fn check_listed(name: &str, listed: &[String]) -> Result<(), String> {
    if listed.iter().any(|m| m == name) {
        Ok(())
    } else {
        Err(format!(
            "model '{name}' is not offered by the server; available: {}",
            listed.join(", ")
        ))
    }
}
