use super::*;

fn failing_verify() -> &'static str {
    "exit 1"
}

#[tokio::test]
async fn task_tool_limit_is_used() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![
        read(),
        read(),
        read(),
        tool_turn("finish", json!({"summary": "x"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp);
    // Two turns that used the tools, then the one tool-less turn that asks what is left.
    assert_eq!(b.requests().len(), 3);
}

#[tokio::test]
async fn tool_limit_asks_what_is_done_and_what_is_not() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![
        read(),
        read(),
        text_turn("Done: read src/a.txt.\nNot done: the edit and the test."),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp);
    assert!(
        out.report.contains(
            "note: stopped after 2 tool calls without finishing\nthe model's own account of the work (llm-bridge has not checked it):\nDone: read src/a.txt.\nNot done: the edit and the test."
        ),
        "{}",
        out.report
    );
    // The extra turn is counted like any other.
    assert!(out.report.contains("3 model turns"), "{}", out.report);
    let reqs = b.requests();
    assert_eq!(reqs.len(), 3);
    let ask = reqs[2].last().unwrap();
    assert_eq!(ask.role, "user");
    let text = ask.content.as_deref().unwrap();
    assert!(
        text.contains("Done:") && text.contains("Not done:"),
        "{text}"
    );
    // No tools on that turn, so the model can only answer.
    assert!(b.tool_names.lock().unwrap()[2].is_empty());
    assert!(!b.tool_names.lock().unwrap()[0].is_empty());
}

#[tokio::test]
async fn tool_limit_without_an_answer_keeps_the_plain_note() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    // The script ends after two turns, so the extra turn fails.
    let b = ScriptedBackend::new(vec![read(), read()]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp);
    assert!(
        out.report
            .contains("note: stopped after 2 tool calls without finishing"),
        "{}",
        out.report
    );
    assert!(!out.report.contains("own account"), "{}", out.report);
    assert!(out.report.contains("2 model turns"), "{}", out.report);
}

#[tokio::test]
async fn tool_limit_account_follows_the_verify_note() {
    let e = env();
    // A model that edited, ran out of calls, but whose code passes verify.
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        text_turn("Done: edited the file.\nNot done: nothing that I know of."),
    ]);
    let mut l = limits();
    l.max_tool_calls = 1;
    let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), l).await;
    assert_eq!(out.status, TaskStatus::Success);
    let note_at = out.report.find("note: stopped after 1 tool calls").unwrap();
    let verify_at = out
        .report
        .find("verify passed, but the model never called finish")
        .unwrap();
    let account_at = out.report.find("the model's own account").unwrap();
    assert!(
        note_at < verify_at && verify_at < account_at,
        "{}",
        out.report
    );
}

#[tokio::test]
async fn time_limit_does_not_ask_for_an_account() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![read(), text_turn("Done: nothing.")])
        .with_delay(Duration::from_millis(1500));
    let mut l = limits();
    l.task_timeout_secs = 1;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp);
    assert!(!out.report.contains("own account"), "{}", out.report);
    assert_eq!(b.requests().len(), 1);
}

#[test]
fn limit_reminder_thresholds() {
    let min = |m: u64| Duration::from_secs(m * 60);
    assert_eq!(limit_reminder(34, 40, min(1), min(30), ""), None);
    let r = limit_reminder(35, 40, min(1), min(30), "").unwrap();
    assert!(r.contains("Only 5 tool calls left"), "{r}");
    let r = limit_reminder(0, 40, min(24), min(30), "").unwrap();
    assert!(r.contains("about 6 minutes"), "{r}");
    assert_eq!(limit_reminder(0, 10, min(0), min(30), ""), None);
    // No tool calls left means no further turn: nothing to remind about (and the
    // saved conversation of a continued task should not end on a stale warning).
    assert_eq!(limit_reminder(40, 40, min(1), min(30), ""), None);
    assert_eq!(limit_reminder(40, 40, min(29), min(30), ""), None);
}

#[test]
fn limit_reminder_lists_unfinished_items() {
    let min = |m: u64| Duration::from_secs(m * 60);
    let r = limit_reminder(35, 40, min(1), min(30), "a; b").unwrap();
    assert!(r.contains("Only 5 tool calls left"), "{r}");
    assert!(r.ends_with("\nUnfinished: a; b"), "{r}");
}

#[test]
fn limit_reminder_without_unfinished_is_unchanged() {
    let min = |m: u64| Duration::from_secs(m * 60);
    let r = limit_reminder(35, 40, min(1), min(30), "").unwrap();
    assert!(!r.contains("Unfinished"), "{r}");
    assert_eq!(
        r,
        "Only 5 tool calls left (about 29 minutes). \
Stop exploring: make the remaining edits now and call finish."
    );
}

#[tokio::test]
async fn reminder_appended_once_and_history_append_only() {
    let e = env();
    // Distinct arguments: five identical reads would trip the repeat guard.
    let read = |n: u32| tool_turn("read_file", json!({"path": "src/a.txt", "start_line": n}));
    let b = ScriptedBackend::new(vec![
        read(1),
        read(2),
        read(3),
        read(4),
        read(5),
        tool_turn("finish", json!({"summary": "x"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 6;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::Success);
    let reqs = b.requests();
    let last = reqs.last().unwrap();
    let reminders = last
        .iter()
        .filter(|m| {
            m.role == "user"
                && m.content
                    .as_deref()
                    .is_some_and(|c| c.contains("tool calls left"))
        })
        .count();
    assert_eq!(reminders, 1);
    for pair in reqs.windows(2) {
        let (prev, next) = (&pair[0], &pair[1]);
        assert_eq!(&next[..prev.len()], &prev[..]);
    }
}

#[tokio::test]
async fn tool_limit_with_changes_runs_verify() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, p) = run_input(&e, &b, input(&e, Some("exit 0")), l).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(
        out.report
            .contains("passed (run after the tool-call limit)"),
        "{}",
        out.report
    );
    assert!(out.report.contains("never called finish"), "{}", out.report);
    assert_eq!(p.verify_attempts, 1);
}

#[tokio::test]
async fn tool_limit_verify_failed_stays_gave_up() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, Some(failing_verify())), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
    assert!(!out.report.contains("never called finish"));
}

#[tokio::test]
async fn tool_limit_without_verify_command_stays_gave_up() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
}

#[tokio::test]
async fn cancel_during_post_limit_verify_is_cancelled() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
    ]);
    let slow = if cfg!(windows) {
        "ping -n 30 127.0.0.1 >nul"
    } else {
        "sleep 30"
    };
    let mut l = limits();
    l.max_tool_calls = 2;
    let mut inp = input(&e, Some(slow));
    inp.max_tool_calls = 2;
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(800)).await;
        c2.cancel();
    });
    let start = Instant::now();
    let out = run_task(
        &b,
        inp,
        &l,
        None,
        &e.store,
        &e.log,
        cancel,
        ProgressSink::new(Progress::default()).0,
    )
    .await;
    assert_eq!(out.status, TaskStatus::Cancelled, "{}", out.report);
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn tool_limit_without_changes_skips_verify() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![read(), read(), read()]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp);
    assert!(out.report.contains("not run"), "{}", out.report);
    assert!(!out.report.contains("after the tool-call limit"));
}

/// Review fix #1: a model turn that outlasts the task's time limit is cut off.
#[tokio::test]
async fn time_limit_applies_during_a_model_turn() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish()).with_delay(Duration::from_secs(4));
    let mut l = limits();
    l.task_timeout_secs = 1;
    let start = Instant::now();
    let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), l).await;
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(out.status, TaskStatus::GaveUp);
    assert!(out.report.contains("time limit"), "{}", out.report);
}
