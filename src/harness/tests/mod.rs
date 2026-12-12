use super::tools::tool_label;
use super::*;
use crate::config::Limits;
use crate::llm::{ChatOutcome, LlmError};
use crate::progress::{Progress, ProgressSink};
use crate::store::TaskStore;
use crate::testing::{ScriptedBackend, git_project, raw_tool_turn, text_turn, tool_turn};
use serde_json::json;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

mod ask;
mod basics;
mod deps;
mod files;
mod guard;
mod history;
mod limits;
mod run_check;
mod todo;
mod web;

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
        deps: Default::default(),
        reasoning_effort: None,
        thinking_budget: None,
        model: "iq3_s".into(),
        server: "strata",
        max_tool_calls: 40,
        timeout_secs: 60,
        resume: None,
        context_window: None,
        web: None,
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

fn limits() -> Limits {
    Limits {
        max_tool_calls: 40,
        max_verify_attempts: 3,
        max_check_calls: 6,
        max_questions: 1,
        max_web_searches: 5,
        max_web_fetches: 5,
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
