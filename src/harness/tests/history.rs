use super::*;

#[tokio::test]
async fn conversation_is_saved_after_each_batch() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::Success);
    let msgs = saved(&e);
    let roles: Vec<&str> = msgs.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(
        roles,
        ["system", "user", "assistant", "tool", "assistant", "tool"]
    );
    assert_eq!(msgs.last().unwrap().content.as_deref(), Some("finished"));
    assert_consistent(&msgs);
}

#[tokio::test]
async fn saved_history_has_no_dangling_tool_calls() {
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let fin = || tool_turn("finish", json!({"summary": "done"}));
    // Tool-call limit.
    let e = env();
    let mut l = limits();
    l.max_tool_calls = 2;
    run_input(
        &e,
        &ScriptedBackend::new(vec![read(), read(), read()]),
        input(&e, None),
        l,
    )
    .await;
    assert_consistent(&saved(&e));
    // Verify attempts used up: the last finish gets the failure text as its result.
    let e = env();
    let (out, _) = run_input(
        &e,
        &ScriptedBackend::new(vec![fin(), fin(), fin()]),
        input(&e, Some("exit 1")),
        limits(),
    )
    .await;
    assert_eq!(out.status, TaskStatus::VerifyFailed);
    let msgs = saved(&e);
    assert_consistent(&msgs);
    assert!(
        msgs.last()
            .unwrap()
            .content
            .as_deref()
            .unwrap()
            .contains("failed")
    );
    // The model server fails on the second turn.
    let e = env();
    let b = ScriptedBackend::new(vec![read(), Err(LlmError::Timeout)]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::Error);
    assert_consistent(&saved(&e));
    // Parallel calls with finish in the same batch.
    let e = env();
    let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
        ("read_file", json!({"path": "src/a.txt"})),
        ("finish", json!({"summary": "done"})),
    ])]);
    run_input(&e, &b, input(&e, None), limits()).await;
    assert_consistent(&saved(&e));
}

/// Review fix #6: every call of the batch is answered even when `finish` ends the task.
#[tokio::test]
async fn two_finish_calls_in_one_batch_are_both_answered() {
    let e = env();
    let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
        ("finish", json!({"summary": "first"})),
        ("finish", json!({"summary": "second"})),
    ])]);
    let (out, p) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::Success);
    let msgs = saved(&e);
    assert_consistent(&msgs);
    let tools: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role == "tool")
        .map(|m| m.content.as_deref().unwrap())
        .collect();
    assert_eq!(tools.len(), 2, "{tools:?}");
    assert_eq!(tools[0], "finished");
    assert!(tools[1].contains("ignored"), "{tools:?}");
    // The ignored call is not work: only the first finish counts as a tool call.
    assert_eq!(p.tool_calls, 1);
}

/// Review focus 1: a turn cut off while its tools run leaves no half-answered batch.
#[tokio::test]
async fn cancel_mid_batch_does_not_save_the_batch() {
    let e = env();
    let cancel = CancellationToken::new();
    let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
        ("read_file", json!({"path": "src/a.txt"})),
        ("read_file", json!({"path": "src/a.txt"})),
    ])])
    .with_cancel_after_call(cancel.clone());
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
    let roles: Vec<String> = saved(&e).into_iter().map(|m| m.role).collect();
    assert_eq!(roles, ["system", "user"]);
}

#[tokio::test]
async fn resume_appends_instruction_and_keeps_history_identical() {
    let e = env();
    let b1 = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (first, _) = run_input(&e, &b1, input(&e, None), l).await;
    assert_eq!(first.status, TaskStatus::GaveUp);
    let history = saved(&e);

    let b2 = ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "done"}))]);
    let mut inp = input(&e, None);
    inp.resume = Some(Resume {
        history: history.clone(),
        instruction: "keep going".into(),
        run: 2,
        previous_status: TaskStatus::GaveUp,
    });
    let (second, _) = run_input(&e, &b2, inp, limits()).await;
    assert_eq!(second.status, TaskStatus::Success, "{}", second.report);
    let first_request = b2.requests()[0].clone();
    assert_eq!(&first_request[..history.len()], &history[..]);
    assert_eq!(first_request.len(), history.len() + 1);
    assert_eq!(
        first_request.last().unwrap(),
        &ChatMessage::user("keep going")
    );
    // Counted from zero for this run, and labelled as a continuation.
    assert!(
        second
            .report
            .contains("run: 2 (continued; run 1 ended gave_up)"),
        "{}",
        second.report
    );
    assert!(
        second.report.contains("1/40 tool calls"),
        "{}",
        second.report
    );
    // The saved conversation now holds both runs.
    assert_consistent(&saved(&e));
    assert!(saved(&e).len() > history.len());
}

#[tokio::test]
async fn history_is_append_only() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run(&e, &b, None, limits()).await;
    let reqs = b.requests();
    assert_eq!(reqs.len(), 3);
    for pair in reqs.windows(2) {
        let (prev, next) = (&pair[0], &pair[1]);
        assert!(next.len() > prev.len());
        assert_eq!(&next[..prev.len()], &prev[..]);
    }
}

/// A resumed run whose second run reads twice and runs out of calls again.
async fn gave_up_again_after_resume(e: &Env, history: Vec<ChatMessage>) -> HarnessOutcome {
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![read(), read(), text_turn("Done: nothing.")]);
    let mut inp = input(e, None);
    inp.resume = Some(Resume {
        history,
        instruction: "keep going".into(),
        run: 2,
        previous_status: TaskStatus::GaveUp,
    });
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(e, &b, inp, l).await;
    out
}

#[tokio::test]
async fn continue_restores_the_todo_list_from_history() {
    let e = env();
    let list = json!({"todos": [
        {"content": "first-step", "status": "completed"},
        {"content": "second-step", "status": "in_progress"}
    ]});
    let b1 = ScriptedBackend::new(vec![
        tool_turn("todo_write", list),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        text_turn("Done: nothing."),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (first, _) = run_input(&e, &b1, input(&e, None), l).await;
    assert_eq!(first.status, TaskStatus::GaveUp, "{}", first.report);
    let second = gave_up_again_after_resume(&e, saved(&e)).await;
    assert_eq!(second.status, TaskStatus::GaveUp, "{}", second.report);
    assert!(
        second
            .report
            .contains("[x] first-step\n[>] second-step\n(1 of 2 done)"),
        "{}",
        second.report
    );
}

#[tokio::test]
async fn continue_skips_a_broken_todo_call() {
    let e = env();
    let b1 = ScriptedBackend::new(vec![
        tool_turn(
            "todo_write",
            json!({"todos": [{"content": "good-step", "status": "pending"}]}),
        ),
        tool_turn(
            "todo_write",
            json!({"todos": [{"content": "bad-step", "status": "done"}]}),
        ),
        text_turn("Done: nothing."),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (first, _) = run_input(&e, &b1, input(&e, None), l).await;
    assert_eq!(first.status, TaskStatus::GaveUp, "{}", first.report);
    let second = gave_up_again_after_resume(&e, saved(&e)).await;
    assert!(second.report.contains("[ ] good-step"), "{}", second.report);
    assert!(!second.report.contains("bad-step"), "{}", second.report);
}
