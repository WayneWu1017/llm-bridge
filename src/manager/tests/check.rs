use super::*;

fn offers_run_check(b: &ScriptedBackend, request: usize) -> bool {
    b.tool_names.lock().unwrap()[request].contains(&"run_check".to_string())
}

#[tokio::test]
async fn delegate_offers_run_check_when_project_has_check() {
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
    let e = env(b.clone());
    let p = git_project();
    std::fs::write(
        p.path().join(".llm-bridge.toml"),
        "check = \"exit 0\"
",
    )
    .unwrap();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    e.mgr.wait(&id, 5).await.unwrap();
    assert!(offers_run_check(&b, 0));
}

#[tokio::test]
async fn delegate_falls_back_to_verify_for_check() {
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
    let e = env(b.clone());
    let p = git_project();
    let id = e
        .mgr
        .delegate(DelegateRequest {
            verify: Some("exit 0".into()),
            ..req(p.path())
        })
        .await
        .unwrap();
    e.mgr.wait(&id, 5).await.unwrap();
    assert!(offers_run_check(&b, 0));
}

#[tokio::test]
async fn delegate_without_any_command_has_no_run_check() {
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
    let e = env(b.clone());
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    e.mgr.wait(&id, 5).await.unwrap();
    assert!(!offers_run_check(&b, 0));
}

#[tokio::test]
async fn continue_task_resolves_check_again() {
    let b = Arc::new(ScriptedBackend::new(vec![
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("finish", json!({"summary": "done"})),
    ]));
    let e = env(b.clone());
    let p = git_project();
    let toml = p.path().join(".llm-bridge.toml");
    std::fs::write(
        &toml,
        "check = \"exit 0\"
",
    )
    .unwrap();
    let id = e.mgr.delegate(limited(p.path(), 1)).await.unwrap();
    assert_eq!(e.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);
    assert!(offers_run_check(&b, 0));
    // The check is gone from the project, and the task had no verify command.
    std::fs::remove_file(&toml).unwrap();
    e.mgr.continue_task(cont(&id, Some(5))).await.unwrap();
    e.mgr.wait(&id, 5).await.unwrap();
    let n = b.tool_names.lock().unwrap().len();
    assert!(!offers_run_check(&b, n - 1));
}

#[tokio::test]
async fn saved_input_has_no_check_key() {
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
    let e = env(b);
    let p = git_project();
    std::fs::write(
        p.path().join(".llm-bridge.toml"),
        "check = \"exit 0\"
",
    )
    .unwrap();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    e.mgr.wait(&id, 5).await.unwrap();
    let saved = e.store.load_input(&id).unwrap().unwrap();
    let v = serde_json::to_value(&saved).unwrap();
    assert!(v.get("check").is_none(), "{v}");
}
