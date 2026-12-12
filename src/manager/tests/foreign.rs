use super::*;

/// A running task as another llm-bridge process would have saved it.
fn foreign(store: &TaskStore, id: &str, root: &std::path::Path, heartbeat_at: u64) {
    store
        .save(&TaskState {
            id: id.into(),
            project_root: root.into(),
            task: "x".into(),
            status: TaskStatus::Running,
            report: None,
            pid: std::process::id() + 1,
            created_at: 0,
            heartbeat_at,
            progress: None,
            runs: 1,
        })
        .unwrap();
}

#[tokio::test]
async fn foreign_running_state_is_interrupted() {
    let e = env(Arc::new(ScriptedBackend::new(vec![])));
    let p = git_project();
    foreign(&e.store, "deadbeef", p.path(), now_secs() - 120);
    let e = Env {
        mgr: e.mgr.with_stale_confirm(Duration::ZERO),
        ..e
    };
    let s = e.mgr.wait("deadbeef", 1).await.unwrap();
    assert_eq!(s.status, TaskStatus::Interrupted);
    assert!(s.report.unwrap().contains("revert_task"));
    assert_eq!(
        e.store.load("deadbeef").unwrap().unwrap().status,
        TaskStatus::Interrupted
    );
}

#[tokio::test]
async fn fresh_foreign_task_is_not_interrupted() {
    let e = env(Arc::new(ScriptedBackend::new(vec![])));
    let p = git_project();
    foreign(&e.store, "f1", p.path(), now_secs());
    let s = e.mgr.wait("f1", 0).await.unwrap();
    assert_eq!(s.status, TaskStatus::Running);
    assert_eq!(
        e.store.load("f1").unwrap().unwrap().status,
        TaskStatus::Running
    );
}

#[tokio::test]
async fn await_foreign_task_until_it_finishes() {
    let e = env(Arc::new(ScriptedBackend::new(vec![])));
    let p = git_project();
    foreign(&e.store, "f2", p.path(), now_secs());
    let store = e.store.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let mut s = store.load("f2").unwrap().unwrap();
        s.status = TaskStatus::Success;
        s.report = Some("done".into());
        store.save(&s).unwrap();
    });
    let start = std::time::Instant::now();
    let s = e.mgr.wait("f2", 10).await.unwrap();
    assert_eq!(s.status, TaskStatus::Success);
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn heartbeat_never_overwrites_finished_state() {
    let b = Arc::new(
        ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "a"}))])
            .with_delay(Duration::from_millis(300)),
    );
    let mut e = env(b);
    e.mgr = e.mgr.with_heartbeat(Duration::from_millis(50));
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    e.mgr.wait(&id, 10).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let s = e.store.load(&id).unwrap().unwrap();
    assert_eq!(s.status, TaskStatus::Success);
    assert!(s.heartbeat_at > 0);
}

#[tokio::test]
async fn heartbeat_persists_progress() {
    // The model never answers in time, so the task stays busy until it is cancelled.
    let b = Arc::new(
        ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "a"}))])
            .with_delay(Duration::from_secs(60)),
    );
    let mut e = env(b);
    e.mgr = e.mgr.with_heartbeat(Duration::from_millis(50));
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    // Wait for the write instead of a fixed time: on a slow machine the task can hold
    // the runtime's only thread while it starts.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let s = loop {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let s = e.store.load(&id).unwrap().unwrap();
        let asking_model = s
            .progress
            .as_ref()
            .is_some_and(|p| matches!(p.phase, Phase::ModelThinking | Phase::ModelWriting));
        if asking_model {
            break s;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no progress on disk: {:?}",
            s.progress
        );
    };
    assert_eq!(s.status, TaskStatus::Running);
    assert!(now_secs() - s.heartbeat_at <= 2);
    e.mgr.cancel(&id).await.unwrap();
}

#[tokio::test]
async fn cancel_fresh_foreign_is_other_session() {
    let e = env(Arc::new(ScriptedBackend::new(vec![])));
    let p = git_project();
    foreign(&e.store, "f3", p.path(), now_secs());
    assert!(matches!(
        e.mgr.cancel("f3").await.unwrap(),
        CancelOutcome::OtherSession
    ));
}

#[tokio::test]
async fn cancel_stale_foreign_marks_interrupted() {
    let e = env(Arc::new(ScriptedBackend::new(vec![])));
    let p = git_project();
    foreign(&e.store, "f4", p.path(), now_secs() - 120);
    match e.mgr.cancel("f4").await.unwrap() {
        CancelOutcome::AlreadyFinished(s) => assert_eq!(s.status, TaskStatus::Interrupted),
        other => panic!("{other:?}"),
    }
}

/// Review fix #3: a final state whose save failed is written by the next heartbeat.
#[tokio::test]
async fn heartbeat_retries_unsaved_final_state() {
    let mut e = env(Arc::new(ScriptedBackend::new(vec![])));
    e.mgr = e.mgr.with_heartbeat(Duration::from_millis(50));
    let mgr = e.mgr.clone();
    let p = git_project();
    let state = TaskState {
        id: "u1".into(),
        project_root: p.path().into(),
        task: "x".into(),
        status: TaskStatus::Success,
        report: Some("done".into()),
        pid: std::process::id(),
        created_at: 0,
        heartbeat_at: now_secs(),
        progress: None,
        runs: 1,
    };
    let slot: Slot = Arc::new(Mutex::new(Persisted {
        state,
        saved: false,
    }));
    let (sink, _rx) = ProgressSink::new(Progress::default());
    let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    tokio::spawn(heartbeat(mgr.inner.clone(), slot.clone(), sink, retired));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let disk = e.store.load("u1").unwrap().expect("final state written");
    assert_eq!(disk.status, TaskStatus::Success);
    assert!(slot.lock().unwrap().saved);
}

/// Review fix #5: once a task is continued, the previous run's heartbeat must stop
/// retrying its old final state over the new one.
#[tokio::test]
async fn superseded_heartbeat_does_not_overwrite_the_new_run() {
    let mut e = env(Arc::new(ScriptedBackend::new(vec![])));
    e.mgr = e.mgr.with_heartbeat(Duration::from_millis(50));
    let p = git_project();
    let base = TaskState {
        id: "u2".into(),
        project_root: p.path().into(),
        task: "x".into(),
        status: TaskStatus::Success,
        report: Some("old report".into()),
        pid: std::process::id(),
        created_at: 0,
        heartbeat_at: now_secs(),
        progress: None,
        runs: 1,
    };
    let slot: Slot = Arc::new(Mutex::new(Persisted {
        state: base.clone(),
        saved: false,
    }));
    let (sink, _rx) = ProgressSink::new(Progress::default());
    let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    tokio::spawn(heartbeat(e.mgr.inner.clone(), slot, sink, retired.clone()));
    // The task is continued: run 2 is on disk, and the old run is retired.
    retired.store(true, std::sync::atomic::Ordering::SeqCst);
    e.store
        .save(&TaskState {
            status: TaskStatus::Running,
            report: None,
            runs: 2,
            ..base
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let disk = e.store.load("u2").unwrap().unwrap();
    assert_eq!((disk.runs, disk.status), (2, TaskStatus::Running));
    assert!(disk.report.is_none());
}

/// Review fix #2: this session still holds the finished handle of a task that
/// another session has since continued; the disk is the truth.
#[tokio::test]
async fn stale_finished_handle_defers_to_a_newer_run_on_disk() {
    let e = env(Arc::new(ScriptedBackend::new(edit_and_finish())));
    let p = git_project();
    let id = e.mgr.delegate(req(p.path())).await.unwrap();
    assert_eq!(
        e.mgr.wait(&id, 5).await.unwrap().status,
        TaskStatus::Success
    );
    // Another process continues it: run 2 is now live on disk.
    let mut disk = e.store.load(&id).unwrap().unwrap();
    disk.runs = 2;
    disk.status = TaskStatus::Running;
    disk.report = None;
    disk.heartbeat_at = now_secs();
    disk.pid = std::process::id() + 1;
    e.store.save(&disk).unwrap();

    let err = e.mgr.revert(&id, false).unwrap_err();
    assert!(err.contains("still"), "{err}");
    let err = e.mgr.continue_task(cont(&id, None)).await.unwrap_err();
    assert!(err.contains("still"), "{err}");
    let s = e.mgr.wait(&id, 0).await.unwrap();
    assert_eq!(s.status, TaskStatus::Running);
    assert!(matches!(
        e.mgr.cancel(&id).await.unwrap(),
        CancelOutcome::OtherSession
    ));
}

/// Review fix #2: a heartbeat that resumes (e.g. after sleep) keeps the task alive.
#[tokio::test]
async fn await_foreign_survives_resumed_heartbeat() {
    let mut e = env(Arc::new(ScriptedBackend::new(vec![])));
    e.mgr = e.mgr.with_stale_confirm(Duration::from_secs(1));
    let p = git_project();
    foreign(&e.store, "f5", p.path(), now_secs() - 120);
    let store = e.store.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut s = store.load("f5").unwrap().unwrap();
        s.heartbeat_at = now_secs();
        store.save(&s).unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        s.status = TaskStatus::Success;
        s.report = Some("done".into());
        store.save(&s).unwrap();
    });
    let s = e.mgr.wait("f5", 10).await.unwrap();
    assert_eq!(s.status, TaskStatus::Success);
}
