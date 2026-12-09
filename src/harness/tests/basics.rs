use super::*;

#[tokio::test]
async fn happy_path_edit_then_finish() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    let out = run(&e, &b, Some("exit 0"), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "bye\n"
    );
    assert!(out.report.contains("changed: src/a.txt (+1 -1)"));
    assert!(out.report.contains("verify: `exit 0` passed"));
    assert!(out.report.contains("note: Replaced hello with bye."));
    // The first request carries the system prompt and the task with file hints.
    let first = &b.requests()[0];
    assert_eq!(first[0].role, "system");
    assert!(first[1].content.as_deref().unwrap().contains("- src/a.txt"));
}

#[tokio::test]
async fn malformed_arguments_are_returned_as_error() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        raw_tool_turn("read_file", "{not json"),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success);
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].starts_with("Error:"), "{results:?}");
}

#[tokio::test]
async fn missing_required_argument_is_error() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("read_file", json!({})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    run(&e, &b, None, limits()).await;
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].contains("path"), "{results:?}");
    assert!(results[0].starts_with("Error:"));
}

#[tokio::test]
async fn unknown_tool_is_returned_as_error() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("run_shell", json!({"cmd": "rm -rf /"})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success);
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].contains("unknown tool"), "{results:?}");
    assert!(results[0].contains("delete_file"), "{results:?}");
    assert!(results[0].contains("move_file"), "{results:?}");
}

#[tokio::test]
async fn text_reply_gets_nudged() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        text_turn("I think I am done?"),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    run(&e, &b, None, limits()).await;
    let second = &b.requests()[1];
    assert_eq!(second.last().unwrap().role, "user");
    assert_eq!(second.last().unwrap().content.as_deref(), Some(NUDGE));
}

#[tokio::test]
async fn verify_failure_feeds_back_then_succeeds() {
    let e = env();
    let verify = if cfg!(windows) {
        "if exist ok.marker (exit 0) else (echo compile error E0308& echo.> ok.marker& exit 1)"
    } else {
        "test -f ok.marker || { echo compile error E0308; touch ok.marker; exit 1; }"
    };
    let b = ScriptedBackend::new(vec![
        tool_turn("finish", json!({"summary": "first try"})),
        tool_turn("finish", json!({"summary": "fixed"})),
    ]);
    let out = run(&e, &b, Some(verify), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(out.report.contains("2/3 verify attempts"));
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].contains("E0308"), "{results:?}");
}

#[tokio::test]
async fn verify_exhausted_is_verify_failed() {
    let e = env();
    let mut script = edit_then_finish();
    script.push(tool_turn("finish", json!({"summary": "again"})));
    let b = ScriptedBackend::new(script);
    let mut l = limits();
    l.max_verify_attempts = 2;
    let out = run(&e, &b, Some("exit 1"), l).await;
    assert_eq!(out.status, TaskStatus::VerifyFailed, "{}", out.report);
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "bye\n",
        "changes are kept"
    );
}

#[tokio::test]
async fn round_limit_gives_up() {
    let e = env();
    let script = (0..10)
        .map(|_| tool_turn("read_file", json!({"path": "src/a.txt"})))
        .collect();
    let b = ScriptedBackend::new(script);
    let mut l = limits();
    l.max_tool_calls = 3;
    let out = run(&e, &b, None, l).await;
    assert_eq!(out.status, TaskStatus::GaveUp);
    // Three turns that used tools, then the tool-less one that asks what is left.
    assert_eq!(b.requests().len(), 4);
}

#[tokio::test]
async fn llm_error_is_error_status() {
    let e = env();
    let b = ScriptedBackend::new(vec![Err(LlmError::Unreachable(
        "http://127.0.0.1:47831/v1".into(),
    ))]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Error);
    assert!(out.report.contains("http://127.0.0.1:47831/v1"));
}

#[tokio::test]
async fn non_git_project_is_error() {
    let e = env();
    std::fs::remove_dir(e.proj.path().join(".git")).unwrap();
    let b = ScriptedBackend::new(vec![]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Error);
    assert!(out.report.contains("git"));
}

#[tokio::test]
async fn cancel_stops_loop() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = run_task(
        &b,
        input(&e, None),
        &limits(),
        None,
        &e.store,
        &e.log,
        cancel,
        ProgressSink::new(Progress::default()).0,
    )
    .await;
    assert_eq!(out.status, TaskStatus::Cancelled);
    assert!(b.requests().is_empty());
}

#[tokio::test]
async fn cancel_interrupts_verify() {
    let e = env();
    let b = ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "done"}))]);
    let slow = if cfg!(windows) {
        "ping -n 30 127.0.0.1 >nul"
    } else {
        "sleep 30"
    };
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        c2.cancel();
    });
    let start = Instant::now();
    let out = run_task(
        &b,
        input(&e, Some(slow)),
        &limits(),
        None,
        &e.store,
        &e.log,
        cancel,
        ProgressSink::new(Progress::default()).0,
    )
    .await;
    assert_eq!(out.status, TaskStatus::Cancelled, "{}", out.report);
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn finish_in_same_batch_runs_after_other_calls() {
    let e = env();
    let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
        ("finish", json!({"summary": "done"})),
        (
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
    ])]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "bye\n"
    );
    assert!(out.report.contains("changed: src/a.txt"));
}

#[tokio::test]
async fn log_file_written() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run(&e, &b, None, limits()).await;
    let log = std::fs::read_to_string(&e.log).unwrap();
    assert_eq!(log.lines().count(), 3);
    let first: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(first["cache_n"], 90);
    assert_eq!(first["tool_calls"][0]["name"], "read_file");
}

#[tokio::test]
async fn task_reasoning_reaches_backend() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    let mut inp = input(&e, None);
    inp.reasoning_effort = Some("low".into());
    run_input(&e, &b, inp, limits()).await;
    let efforts = b.efforts.lock().unwrap().clone();
    assert_eq!(efforts.len(), 3);
    assert!(
        efforts.iter().all(|x| x.as_deref() == Some("low")),
        "{efforts:?}"
    );
}

#[tokio::test]
async fn cache_stats_are_summed_over_turns() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    // Three turns, each prompt 100 tokens with 90 cached.
    assert!(
        out.report
            .contains("prompt computed 30 tokens (cache hit 90%)"),
        "{}",
        out.report
    );
}

#[tokio::test]
async fn cache_stats_are_omitted_when_a_turn_does_not_report() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        text_turn("thinking out loud"),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert!(!out.report.contains("cache hit"), "{}", out.report);
}

#[tokio::test]
async fn task_thinking_budget_reaches_backend() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    let mut inp = input(&e, None);
    inp.reasoning_effort = Some("low".into());
    inp.thinking_budget = Some(4096);
    run_input(&e, &b, inp, limits()).await;
    let budgets = b.budgets.lock().unwrap().clone();
    assert_eq!(budgets.len(), 3);
    assert!(budgets.iter().all(|x| *x == Some(4096)), "{budgets:?}");
}

#[tokio::test]
async fn progress_tracks_turns_and_tools() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let (out, p) = run_input(&e, &b, input(&e, Some("exit 0")), limits()).await;
    assert_eq!(out.status, TaskStatus::Success);
    assert_eq!(p.model_turns, 2);
    assert_eq!(p.tool_calls, 2);
    assert_eq!(p.verify_attempts, 1);
    assert_eq!(p.max_tool_calls, 40);
    assert_eq!(p.last_tool.as_deref(), Some("edit_file src/a.txt"));
    assert_eq!(p.turn_output_tokens, 2);
    assert_eq!(p.context_tokens, 100);
}
