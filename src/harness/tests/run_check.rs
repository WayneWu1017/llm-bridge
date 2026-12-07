use super::*;

/// A check command that passes only when `src/a.txt` contains `bye`.
fn check_wants_bye() -> &'static str {
    if cfg!(windows) {
        r"findstr bye src\a.txt >nul"
    } else {
        "grep -q bye src/a.txt"
    }
}

/// Appends a line to `calls.log` on every run, then exits 0.
fn check_counts_calls() -> &'static str {
    if cfg!(windows) {
        "echo x>> calls.log"
    } else {
        "echo x >> calls.log"
    }
}

fn slow_command() -> &'static str {
    if cfg!(windows) {
        "ping -n 30 127.0.0.1 >nul"
    } else {
        "sleep 30"
    }
}

fn edit_call() -> serde_json::Value {
    json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"})
}

fn with_check(e: &Env, verify: Option<&str>, check: &str) -> TaskInput {
    let mut inp = input(e, verify);
    inp.check = Some(check.into());
    inp
}

#[tokio::test]
async fn check_tool_is_offered_only_with_a_check_command() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run(&e, &b, None, limits()).await;
    assert!(
        b.tool_names
            .lock()
            .unwrap()
            .iter()
            .all(|names| !names.contains(&"run_check".to_string()))
    );
    assert!(!local_tool_defs(false).iter().any(|d| d.name == "run_check"));

    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run_input(&e, &b, with_check(&e, None, "exit 0"), limits()).await;
    assert!(
        b.tool_names
            .lock()
            .unwrap()
            .iter()
            .all(|names| names.contains(&"run_check".to_string()))
    );
}

#[tokio::test]
async fn prompt_mentions_run_check_only_when_available() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run(&e, &b, None, limits()).await;
    let plain = b.requests()[0][0].content.clone().unwrap();
    assert!(!plain.contains("run_check"));

    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run_input(&e, &b, with_check(&e, None, "exit 0"), limits()).await;
    let with = b.requests()[0][0].content.clone().unwrap();
    assert!(with.contains("run_check"));
}

#[tokio::test]
async fn run_check_failure_then_pass_then_finish_still_verifies() {
    let e = env();
    let check = if cfg!(windows) {
        "if exist ok.marker (exit 0) else (echo compile error E0308& echo.> ok.marker& exit 1)"
    } else {
        "test -f ok.marker || { echo compile error E0308; touch ok.marker; exit 1; }"
    };
    let b = ScriptedBackend::new(vec![
        tool_turn("edit_file", edit_call()),
        tool_turn("run_check", json!({})),
        tool_turn("run_check", json!({})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let (out, _) = run_input(&e, &b, with_check(&e, Some("exit 0"), check), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    // The checks did not use up a verify attempt; finish ran the real verify once.
    assert!(out.report.contains("1/3 verify attempts"), "{}", out.report);
    assert!(
        out.report.contains("checks: 2 (last: passed)"),
        "{}",
        out.report
    );
    let reqs = b.requests();
    let first = tool_results(&reqs[2]);
    assert!(first.last().unwrap().contains("E0308"), "{first:?}");
    assert!(first.last().unwrap().starts_with("check failed (exit 1)"));
    let second = tool_results(&reqs[3]);
    assert_eq!(second.last().unwrap(), "check passed");
    assert_consistent(&saved(&e));
}

#[tokio::test]
async fn run_check_runs_after_edits_in_the_same_batch() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        // run_check is listed first on purpose.
        crate::testing::multi_tool_turn(&[("run_check", json!({})), ("edit_file", edit_call())]),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let (out, _) = run_input(&e, &b, with_check(&e, None, check_wants_bye()), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].starts_with("edited src/a.txt"), "{results:?}");
    assert_eq!(results[1], "check passed", "{results:?}");
    assert_consistent(&saved(&e));
}

#[tokio::test]
async fn run_check_limit_blocks_the_command() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("run_check", json!({})),
        tool_turn("run_check", json!({})),
        tool_turn("run_check", json!({})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let mut l = limits();
    l.max_check_calls = 2;
    let (out, p) = run_input(&e, &b, with_check(&e, None, check_counts_calls()), l).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let log = std::fs::read_to_string(e.proj.path().join("calls.log")).unwrap();
    assert_eq!(log.lines().count(), 2, "{log:?}");
    let third = tool_results(&b.requests()[3]);
    assert!(third.last().unwrap().contains("check limit reached"));
    // The refused call still counts as a tool call: 3 checks + finish.
    assert_eq!(p.tool_calls, 4);
    assert!(out.report.contains("checks: 3"), "{}", out.report);
}

#[tokio::test]
async fn run_check_timeout_is_reported() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("run_check", json!({})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let mut l = limits();
    l.check_timeout_secs = 1;
    let (out, _) = run_input(&e, &b, with_check(&e, None, slow_command()), l).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].contains("timed out"), "{results:?}");
    assert!(
        out.report.contains("checks: 1 (last: failed)"),
        "{}",
        out.report
    );
}

#[tokio::test]
async fn cancel_interrupts_run_check() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("run_check", json!({})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        c2.cancel();
    });
    let start = Instant::now();
    let out = run_task(
        &b,
        with_check(&e, None, slow_command()),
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
    assert_consistent(&saved(&e));
}
