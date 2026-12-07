use super::*;

#[tokio::test]
async fn delegate_rejects_non_git() {
    let e = env(Arc::new(ScriptedBackend::new(vec![])));
    let d = tempfile::tempdir().unwrap();
    let err = e.mgr.delegate(req(d.path())).await.unwrap_err();
    assert!(err.contains("git"), "{err}");
}

#[tokio::test]
async fn wait_returns_running_after_timeout() {
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()).with_delay(Duration::from_secs(1)));
    let e = env(b);
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    let s = e.mgr.wait(&id, 0).await.unwrap();
    assert!(
        matches!(s.status, TaskStatus::Queued | TaskStatus::Running),
        "{:?}",
        s.status
    );
}

#[tokio::test]
async fn wait_returns_final() {
    let e = env(Arc::new(ScriptedBackend::new(edit_and_finish())));
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    let s = e.mgr.wait(&id, 5).await.unwrap();
    assert_eq!(s.status, TaskStatus::Success);
    assert!(s.report.unwrap().contains("changed: src/a.txt"));
    // Persisted for other processes / later sessions.
    assert_eq!(
        e.store.load(&id).unwrap().unwrap().status,
        TaskStatus::Success
    );
}

#[tokio::test]
async fn same_project_runs_serially() {
    let b = Arc::new(
        ScriptedBackend::new(vec![
            tool_turn("finish", json!({"summary": "a"})),
            tool_turn("finish", json!({"summary": "b"})),
        ])
        .with_delay(Duration::from_millis(300)),
    );
    let e = env(b.clone());
    let p = git_project();
    let a = e.mgr.delegate(req(p.path())).await.unwrap();
    let c = e.mgr.delegate(req(p.path())).await.unwrap();
    e.mgr.wait(&a, 10).await.unwrap();
    e.mgr.wait(&c, 10).await.unwrap();
    assert_eq!(b.max_active.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn different_projects_run_concurrently() {
    let b = Arc::new(
        ScriptedBackend::new(vec![
            tool_turn("finish", json!({"summary": "a"})),
            tool_turn("finish", json!({"summary": "b"})),
        ])
        .with_delay(Duration::from_millis(300)),
    );
    let e = env(b.clone());
    let (p1, p2) = (git_project(), git_project());
    let a = e.mgr.delegate(req(p1.path())).await.unwrap();
    let c = e.mgr.delegate(req(p2.path())).await.unwrap();
    e.mgr.wait(&a, 10).await.unwrap();
    e.mgr.wait(&c, 10).await.unwrap();
    assert_eq!(b.max_active.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn cancel_running_task() {
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()).with_delay(Duration::from_secs(5)));
    let e = env(b);
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    match e.mgr.cancel(&id).await.unwrap() {
        CancelOutcome::Stopped(s) => assert_eq!(s.status, TaskStatus::Cancelled),
        other => panic!("{other:?}"),
    }
    assert!(e.mgr.active().is_empty());
}

#[tokio::test]
async fn wait_unknown_id_is_error() {
    let e = env(Arc::new(ScriptedBackend::new(vec![])));
    assert!(e.mgr.wait("nope", 0).await.is_err());
}

#[tokio::test]
async fn revert_after_finish() {
    let e = env(Arc::new(ScriptedBackend::new(edit_and_finish())));
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    e.mgr.wait(&id, 5).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(p.path().join("src/a.txt")).unwrap(),
        "bye\n"
    );
    let r = e.mgr.revert(&id, false).unwrap();
    assert_eq!(r.restored, vec!["src/a.txt".to_string()]);
    assert_eq!(
        std::fs::read_to_string(p.path().join("src/a.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn revert_running_task_is_refused() {
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()).with_delay(Duration::from_secs(5)));
    let e = env(b);
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    assert!(e.mgr.revert(&id, false).is_err());
    e.mgr.cancel(&id).await.unwrap();
}

#[tokio::test]
async fn verify_from_project_config_is_used() {
    let e = env(Arc::new(ScriptedBackend::new(edit_and_finish())));
    let p = git_project();
    std::fs::write(p.path().join(".llm-bridge.toml"), "verify = \"exit 0\"\n").unwrap();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    let s = e.mgr.wait(&id, 10).await.unwrap();
    assert!(s.report.unwrap().contains("verify: `exit 0` passed"));
}

#[tokio::test]
async fn panicking_task_ends_as_error() {
    let data = tempfile::tempdir().unwrap();
    let store = TaskStore::new(data.path()).unwrap();
    let mgr = TaskManager::new(
        Arc::new(crate::testing::PanickingBackend),
        Config::default(),
        store.clone(),
        CodegraphPool::new(None),
        data.path().join("logs"),
    );
    let p = git_project();
    let id = mgr.delegate(req(p.path())).await.unwrap();
    let s = mgr.wait(&id, 5).await.unwrap();
    assert_eq!(s.status, TaskStatus::Error);
    assert!(s.report.unwrap().contains("internal error"));
    assert_eq!(store.load(&id).unwrap().unwrap().status, TaskStatus::Error);
    assert!(mgr.active().is_empty());
}

#[tokio::test]
async fn queued_task_shows_queued_phase() {
    let b = Arc::new(
        ScriptedBackend::new(vec![
            tool_turn("finish", json!({"summary": "a"})),
            tool_turn("finish", json!({"summary": "b"})),
        ])
        .with_delay(Duration::from_millis(400)),
    );
    let e = env(b);
    let p = git_project();
    let a = e.mgr.delegate(req(p.path())).await.unwrap();
    let c = e.mgr.delegate(req(p.path())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(e.mgr.progress(&c).unwrap().phase, Phase::Queued);
    assert!(e.mgr.progress(&a).unwrap().started_at > 0);
    e.mgr.wait(&a, 10).await.unwrap();
    e.mgr.wait(&c, 10).await.unwrap();
}

#[tokio::test]
async fn wait_fills_progress_while_running() {
    let b = Arc::new(
        ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "a"}))])
            .with_delay(Duration::from_millis(500)),
    );
    let e = env(b);
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    let s = e.mgr.wait(&id, 0).await.unwrap();
    assert!(s.progress.is_some());
    assert!(e.mgr.active()[0].progress.is_some());
    e.mgr.wait(&id, 10).await.unwrap();
}

#[tokio::test]
async fn cancel_finished_reports_status() {
    let b = Arc::new(ScriptedBackend::new(vec![tool_turn(
        "finish",
        json!({"summary": "a"}),
    )]));
    let e = env(b);
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    e.mgr.wait(&id, 10).await.unwrap();
    match e.mgr.cancel(&id).await.unwrap() {
        CancelOutcome::AlreadyFinished(s) => assert_eq!(s.status, TaskStatus::Success),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn cancel_unknown_is_error() {
    let e = env(Arc::new(ScriptedBackend::new(vec![])));
    assert!(e.mgr.cancel("nope").await.is_err());
}

#[tokio::test]
async fn delegate_without_cargo_lock_has_no_dep_hints() {
    let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
    let e = env(b.clone());
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    e.mgr.wait(&id, 5).await.unwrap();
    let system = b.requests()[0][0].content.clone().unwrap();
    assert!(!system.contains("dep:"), "{system}");
}
