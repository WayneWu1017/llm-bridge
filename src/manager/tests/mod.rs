use super::*;
use crate::config::{Limits, LlmConfig};
use crate::progress::Phase;
use crate::server_kind::ServerKind;
use crate::store::TaskStatus;
use crate::testing::{ScriptedBackend, git_project, text_turn, tool_turn};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;

mod check;
mod continuing;
mod foreign;
mod lifecycle;
mod model;
mod request;

struct Env {
    _data: tempfile::TempDir,
    mgr: TaskManager,
    store: TaskStore,
}

fn env(backend: Arc<ScriptedBackend>) -> Env {
    env_with(backend, Config::default())
}

fn env_with(backend: Arc<ScriptedBackend>, config: Config) -> Env {
    let data = tempfile::tempdir().unwrap();
    let store = TaskStore::new(data.path()).unwrap();
    let mgr = TaskManager::new(
        backend,
        config,
        store.clone(),
        CodegraphPool::new(None),
        data.path().join("logs"),
    );
    Env {
        _data: data,
        mgr,
        store,
    }
}

fn req(root: &std::path::Path) -> DelegateRequest {
    DelegateRequest {
        project_root: root.into(),
        task: "change hello".into(),
        files: vec![],
        verify: None,
        ..Default::default()
    }
}

fn edit_and_finish() -> Vec<Result<crate::llm::ChatOutcome, crate::llm::LlmError>> {
    vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("finish", json!({"summary": "done"})),
    ]
}

fn llm(server: ServerKind) -> LlmConfig {
    LlmConfig {
        server,
        ..LlmConfig::default()
    }
}

fn edit_turn(from: &str, to: &str) -> Result<crate::llm::ChatOutcome, crate::llm::LlmError> {
    tool_turn(
        "edit_file",
        json!({"path": "src/a.txt", "old_text": from, "new_text": to}),
    )
}

fn limited(root: &std::path::Path, calls: u32) -> DelegateRequest {
    DelegateRequest {
        max_tool_calls: Some(calls),
        ..req(root)
    }
}

fn cont(id: &str, extra: Option<u32>) -> ContinueRequest {
    ContinueRequest {
        task_id: id.into(),
        instruction: None,
        extra_tool_calls: extra,
    }
}
