use super::*;
use crate::store::SavedInput;

fn basalt(model: &str) -> Config {
    Config {
        llm: LlmConfig {
            model: model.into(),
            ..llm(ServerKind::Basalt)
        },
        ..Config::default()
    }
}

fn backend(
    script: Vec<Result<crate::llm::ChatOutcome, crate::llm::LlmError>>,
    models: &[&str],
) -> Arc<ScriptedBackend> {
    Arc::new(
        ScriptedBackend::new(script).with_models(models.iter().map(|m| m.to_string()).collect()),
    )
}

fn with_model(root: &std::path::Path, model: &str) -> DelegateRequest {
    DelegateRequest {
        model: Some(model.into()),
        ..req(root)
    }
}

/// True when any `state.json` exists under `dir`.
fn has_state_file(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let p = e.path();
            if p.is_dir() {
                has_state_file(&p)
            } else {
                p.file_name().is_some_and(|n| n == "state.json")
            }
        })
}

#[tokio::test]
async fn delegate_with_a_listed_model_sends_it_on_every_request() {
    let b = backend(edit_and_finish(), &["iq3_s", "qwen4"]);
    let e = env_with(b.clone(), basalt("iq3_s"));
    let p = git_project();
    let id = e.mgr.delegate(with_model(p.path(), "qwen4")).await.unwrap();
    assert_eq!(
        e.mgr.wait(&id, 5).await.unwrap().status,
        TaskStatus::Success
    );
    assert!(!b.models_used.lock().unwrap().is_empty());
    assert!(b.models_used.lock().unwrap().iter().all(|m| m == "qwen4"));
    let saved = e.store.load_input(&id).unwrap().unwrap();
    assert_eq!(saved.model.as_deref(), Some("qwen4"));
    assert_eq!(b.models_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn delegate_with_the_configured_model_never_lists_models() {
    let b = backend(edit_and_finish(), &["iq3_s"]);
    let e = env(b.clone());
    let p = git_project();
    let id = e.mgr.delegate(with_model(p.path(), "iq3_s")).await.unwrap();
    assert_eq!(
        e.mgr.wait(&id, 5).await.unwrap().status,
        TaskStatus::Success
    );
    assert_eq!(b.models_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn delegate_rejects_a_switch_on_an_engine_that_cannot() {
    let b = backend(edit_and_finish(), &["iq3_s", "qwen4"]);
    let e = env(b.clone());
    let p = git_project();
    let err = e
        .mgr
        .delegate(with_model(p.path(), "qwen4"))
        .await
        .unwrap_err();
    assert!(err.contains("strata"), "{err}");
    assert!(b.requests().is_empty());
    assert!(!has_state_file(e._data.path()));
    assert_eq!(b.models_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn delegate_rejects_an_unlisted_model_and_creates_no_task() {
    let b = backend(edit_and_finish(), &["iq3_s", "qwen4"]);
    let e = env_with(b.clone(), basalt("iq3_s"));
    let p = git_project();
    let err = e
        .mgr
        .delegate(with_model(p.path(), "nope"))
        .await
        .unwrap_err();
    assert!(err.contains("iq3_s, qwen4"), "{err}");
    assert!(!has_state_file(e._data.path()));
}

#[tokio::test]
async fn delegate_fails_cleanly_when_models_cannot_be_listed() {
    // No `with_models`: the backend's list call returns an error.
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
    let e = env_with(b.clone(), basalt("iq3_s"));
    let p = git_project();
    let err = e
        .mgr
        .delegate(with_model(p.path(), "qwen4"))
        .await
        .unwrap_err();
    assert!(err.contains("cannot list"), "{err}");
    assert!(!has_state_file(e._data.path()));
}

/// A task that gave up after one tool call, run on `qwen4` under Basalt.
async fn gave_up_on_qwen4() -> (Env, String, tempfile::TempDir) {
    let b = backend(
        vec![tool_turn("read_file", json!({"path": "src/a.txt"}))],
        &["iq3_s", "qwen4"],
    );
    let e = env_with(b, basalt("iq3_s"));
    let p = git_project();
    let id = e
        .mgr
        .delegate(DelegateRequest {
            max_tool_calls: Some(1),
            ..with_model(p.path(), "qwen4")
        })
        .await
        .unwrap();
    assert_eq!(e.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);
    (e, id, p)
}

#[tokio::test]
async fn continue_uses_the_saved_model_after_the_config_model_changed() {
    let (e, id, _p) = gave_up_on_qwen4().await;
    let b2 = backend(
        vec![
            edit_turn("hello", "bye"),
            tool_turn("finish", json!({"summary": "done"})),
        ],
        &["flash-next", "qwen4"],
    );
    let again = TaskManager::new(
        b2.clone(),
        basalt("flash-next"),
        e.store.clone(),
        CodegraphPool::new(None),
        e._data.path().join("logs"),
    );
    again.continue_task(cont(&id, Some(5))).await.unwrap();
    assert_eq!(
        again.wait(&id, 5).await.unwrap().status,
        TaskStatus::Success
    );
    assert!(!b2.models_used.lock().unwrap().is_empty());
    assert!(b2.models_used.lock().unwrap().iter().all(|m| m == "qwen4"));
    let saved: SavedInput = e.store.load_input(&id).unwrap().unwrap();
    assert_eq!(saved.model.as_deref(), Some("qwen4"));
}

#[tokio::test]
async fn continue_refuses_when_the_engine_can_no_longer_switch() {
    let (e, id, _p) = gave_up_on_qwen4().await;
    let before = e.store.load(&id).unwrap().unwrap();
    let b2 = backend(vec![], &["iq3_s", "qwen4"]);
    let strata = TaskManager::new(
        b2.clone(),
        Config::default(),
        e.store.clone(),
        CodegraphPool::new(None),
        e._data.path().join("logs"),
    );
    let err = strata.continue_task(cont(&id, Some(5))).await.unwrap_err();
    assert!(err.contains("strata"), "{err}");
    // It names the model the task started on and what to do about it.
    assert!(err.contains("'qwen4'"), "{err}");
    assert!(err.contains("delegate_task"), "{err}");
    let after = e.store.load(&id).unwrap().unwrap();
    assert_eq!(after.runs, before.runs);
    assert_eq!(after.status, before.status);
    assert!(b2.requests().is_empty());
}

#[tokio::test]
async fn continue_refuses_when_the_saved_model_is_no_longer_listed() {
    let (e, id, _p) = gave_up_on_qwen4().await;
    let before = e.store.load(&id).unwrap().unwrap();
    let b2 = backend(vec![], &["iq3_s"]);
    let again = TaskManager::new(
        b2.clone(),
        basalt("iq3_s"),
        e.store.clone(),
        CodegraphPool::new(None),
        e._data.path().join("logs"),
    );
    let err = again.continue_task(cont(&id, Some(5))).await.unwrap_err();
    assert!(err.contains("qwen4") && err.contains("iq3_s"), "{err}");
    let after = e.store.load(&id).unwrap().unwrap();
    assert_eq!((after.runs, after.status), (before.runs, before.status));
    assert!(b2.requests().is_empty());
}

fn read_then_account() -> Vec<Result<crate::llm::ChatOutcome, crate::llm::LlmError>> {
    vec![
        tool_turn("read_file", serde_json::json!({"path": "src/a.txt"})),
        text_turn("Not done: all"),
    ]
}

async fn report_of(e: &Env, root: &std::path::Path) -> (TaskStatus, String) {
    let id = e.mgr.delegate(req(root)).await.unwrap();
    let s = e.mgr.wait(&id, 5).await.unwrap();
    (s.status, s.report.unwrap())
}

#[tokio::test]
async fn the_context_window_the_server_reports_reaches_the_task() {
    let b = Arc::new(ScriptedBackend::new(read_then_account()).with_context_length(120));
    let e = env(b);
    let p = git_project();
    let (status, report) = report_of(&e, p.path()).await;
    assert_eq!(status, TaskStatus::GaveUp, "{report}");
    assert!(report.contains("120 token context"), "{report}");
}

#[tokio::test]
async fn a_configured_context_length_wins_over_the_server() {
    let b = Arc::new(ScriptedBackend::new(read_then_account()).with_context_length(1_000_000));
    let mut config = Config::default();
    config.llm.context_length = 120;
    let e = env_with(b, config);
    let p = git_project();
    let (status, report) = report_of(&e, p.path()).await;
    assert_eq!(status, TaskStatus::GaveUp, "{report}");
    assert!(report.contains("120 token context"), "{report}");
}
