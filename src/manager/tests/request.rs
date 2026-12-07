use super::*;
use crate::store::SavedInput;

fn fields(llm: &LlmConfig, requested: Option<&str>) -> (Option<String>, Option<u32>) {
    request_fields(llm, requested)
}

fn some(s: &str) -> Option<String> {
    Some(s.to_string())
}

#[test]
fn effective_limits_clamps() {
    let l = Limits {
        max_tool_calls: 40,
        task_timeout_secs: 1800,
        ..Limits::default()
    };
    assert_eq!(effective_limits(None, None, &l), (40, 1800));
    assert_eq!(effective_limits(Some(0), Some(5), &l), (1, 60));
    assert_eq!(effective_limits(Some(99), Some(99999), &l), (40, 1800));
    assert_eq!(effective_limits(Some(15), Some(600), &l), (15, 600));
    let tiny = Limits {
        task_timeout_secs: 30,
        ..l.clone()
    };
    assert_eq!(effective_limits(None, Some(120), &tiny), (40, 30));
}

#[test]
fn effective_thinking_budget_rules() {
    assert_eq!(effective_thinking_budget(Some("low"), 4096), Some(4096));
    assert_eq!(effective_thinking_budget(Some("medium"), 4096), Some(4096));
    assert_eq!(effective_thinking_budget(Some("high"), 4096), None);
    assert_eq!(effective_thinking_budget(Some("none"), 4096), None);
    assert_eq!(effective_thinking_budget(None, 4096), None);
    assert_eq!(effective_thinking_budget(Some("low"), 0), None);
}

#[test]
fn effective_reasoning_rules() {
    assert_eq!(
        effective_reasoning(Some("low"), "medium").as_deref(),
        Some("low")
    );
    assert_eq!(
        effective_reasoning(None, "medium").as_deref(),
        Some("medium")
    );
    assert_eq!(effective_reasoning(None, ""), None);
}

#[test]
fn request_fields_rules() {
    let strata = llm(ServerKind::Strata);
    assert_eq!(fields(&strata, Some("low")), (some("low"), Some(4096)));
    assert_eq!(fields(&strata, None), (some("medium"), Some(4096)));
    assert_eq!(fields(&strata, Some("high")), (some("high"), None));
    assert_eq!(fields(&strata, Some("none")), (some("none"), None));
    let no_cap = LlmConfig {
        thinking_budget: 0,
        ..strata.clone()
    };
    assert_eq!(fields(&no_cap, Some("low")), (some("low"), None));

    let ollama = llm(ServerKind::Ollama);
    assert_eq!(fields(&ollama, Some("low")), (None, None));
    let effort_on = LlmConfig {
        send_reasoning_effort: Some(true),
        ..ollama.clone()
    };
    assert_eq!(fields(&effort_on, Some("low")), (some("low"), None));
    let budget_on = LlmConfig {
        send_thinking_budget: Some(true),
        ..ollama.clone()
    };
    assert_eq!(fields(&budget_on, Some("low")), (None, Some(4096)));
    let effort_off = LlmConfig {
        send_reasoning_effort: Some(false),
        ..strata.clone()
    };
    assert_eq!(fields(&effort_off, Some("low")), (None, Some(4096)));
}

#[test]
fn override_cannot_send_an_empty_reasoning_effort() {
    let cfg = LlmConfig {
        send_reasoning_effort: Some(true),
        reasoning_effort: String::new(),
        ..llm(ServerKind::Ollama)
    };
    assert_eq!(fields(&cfg, None), (None, None));
    assert_eq!(fields(&cfg, Some("low")), (some("low"), None));
}

#[tokio::test]
async fn delegate_on_ollama_sends_no_reasoning_fields() {
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
    let e = env_with(
        b.clone(),
        Config {
            llm: llm(ServerKind::Ollama),
            ..Config::default()
        },
    );
    let p = git_project();
    let id = e
        .mgr
        .delegate(DelegateRequest {
            reasoning: some("low"),
            ..req(p.path())
        })
        .await
        .unwrap();
    assert_eq!(
        e.mgr.wait(&id, 5).await.unwrap().status,
        TaskStatus::Success
    );
    assert!(!b.efforts.lock().unwrap().is_empty());
    assert!(b.efforts.lock().unwrap().iter().all(Option::is_none));
    assert!(b.budgets.lock().unwrap().iter().all(Option::is_none));
}

#[tokio::test]
async fn continue_after_switching_server_follows_the_current_config() {
    let b = Arc::new(ScriptedBackend::new(vec![tool_turn(
        "read_file",
        json!({"path": "src/a.txt"}),
    )]));
    let e = env(b.clone());
    let p = git_project();
    let id = e
        .mgr
        .delegate(DelegateRequest {
            reasoning: some("low"),
            ..limited(p.path(), 1)
        })
        .await
        .unwrap();
    assert_eq!(e.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);
    assert_eq!(b.efforts.lock().unwrap()[0], some("low"));
    assert_eq!(b.budgets.lock().unwrap()[0], Some(4096));

    let b2 = Arc::new(ScriptedBackend::new(vec![
        edit_turn("hello", "bye"),
        tool_turn("finish", json!({"summary": "done"})),
    ]));
    let ollama = TaskManager::new(
        b2.clone(),
        Config {
            llm: llm(ServerKind::Ollama),
            ..Config::default()
        },
        e.store.clone(),
        CodegraphPool::new(None),
        e._data.path().join("logs"),
    );
    ollama.continue_task(cont(&id, Some(5))).await.unwrap();
    assert_eq!(
        ollama.wait(&id, 5).await.unwrap().status,
        TaskStatus::Success
    );
    assert!(!b2.efforts.lock().unwrap().is_empty());
    assert!(b2.efforts.lock().unwrap().iter().all(Option::is_none));
    assert!(b2.budgets.lock().unwrap().iter().all(Option::is_none));
    // The saved level is not filtered, so switching back still has it.
    let saved = e.store.load_input(&id).unwrap().unwrap();
    assert_eq!(saved.reasoning_effort, some("low"));
}

#[tokio::test]
async fn delegate_names_the_configured_model_on_every_request() {
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
    let e = env(b.clone());
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    assert_eq!(
        e.mgr.wait(&id, 5).await.unwrap().status,
        TaskStatus::Success
    );
    let configured = LlmConfig::default().model;
    assert!(!b.models_used.lock().unwrap().is_empty());
    assert!(
        b.models_used
            .lock()
            .unwrap()
            .iter()
            .all(|m| *m == configured)
    );
    let saved = e.store.load_input(&id).unwrap().unwrap();
    assert_eq!(saved.model, Some(configured));
}

#[tokio::test]
async fn continue_without_a_saved_model_uses_the_config_model() {
    let b = Arc::new(ScriptedBackend::new(vec![tool_turn(
        "read_file",
        json!({"path": "src/a.txt"}),
    )]));
    let e = env(b);
    let p = git_project();
    let id = e.mgr.delegate(limited(p.path(), 1)).await.unwrap();
    assert_eq!(e.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);
    // An input.json written before `model` existed.
    let old = SavedInput {
        model: None,
        ..e.store.load_input(&id).unwrap().unwrap()
    };
    e.store.save_input(&id, &old).unwrap();

    let b2 = Arc::new(ScriptedBackend::new(vec![
        edit_turn("hello", "bye"),
        tool_turn("finish", json!({"summary": "done"})),
    ]));
    let again = TaskManager::new(
        b2.clone(),
        Config::default(),
        e.store.clone(),
        CodegraphPool::new(None),
        e._data.path().join("logs"),
    );
    again.continue_task(cont(&id, Some(5))).await.unwrap();
    assert_eq!(
        again.wait(&id, 5).await.unwrap().status,
        TaskStatus::Success
    );
    let configured = LlmConfig::default().model;
    assert!(
        b2.models_used
            .lock()
            .unwrap()
            .iter()
            .all(|m| *m == configured)
    );
    let saved = e.store.load_input(&id).unwrap().unwrap();
    assert_eq!(saved.model, Some(configured));
}

fn basalt_with(model: &str) -> LlmConfig {
    LlmConfig {
        model: model.into(),
        ..llm(ServerKind::Basalt)
    }
}

#[test]
fn plan_model_rules() {
    let strata = llm(ServerKind::Strata);
    for same in [None, Some(""), Some("  "), Some("iq3_s"), Some(" iq3_s ")] {
        assert_eq!(plan_model(&strata, same), Ok(None), "{same:?}");
    }
    let err = plan_model(&strata, Some("qwen4")).unwrap_err();
    assert!(err.contains("strata"), "{err}");

    let basalt = basalt_with("flash-next");
    assert_eq!(
        plan_model(&basalt, Some(" qwen4 ")),
        Ok(Some("qwen4".to_string()))
    );
    assert_eq!(plan_model(&basalt, Some("flash-next")), Ok(None));
    assert_eq!(plan_model(&basalt, Some("   ")), Ok(None));

    let ollama_on = LlmConfig {
        model_switch: Some(true),
        ..llm(ServerKind::Ollama)
    };
    assert_eq!(
        plan_model(&ollama_on, Some("qwen4")),
        Ok(Some("qwen4".to_string()))
    );
    let basalt_off = LlmConfig {
        model_switch: Some(false),
        ..basalt
    };
    assert!(plan_model(&basalt_off, Some("qwen4")).is_err());
}

#[test]
fn check_listed_rules() {
    let listed = vec!["flash-next".to_string(), "qwen4".to_string()];
    assert_eq!(check_listed("qwen4", &listed), Ok(()));
    let err = check_listed("Qwen4", &listed).unwrap_err();
    assert!(err.contains("flash-next, qwen4"), "{err}");
    assert!(err.contains("Qwen4"), "{err}");
}
