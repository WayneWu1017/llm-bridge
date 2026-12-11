use super::*;
use crate::testing::multi_tool_turn;

fn ask(q: &str) -> Result<ChatOutcome, LlmError> {
    tool_turn("ask_cloud", json!({"question": q}))
}

fn finish() -> Result<ChatOutcome, LlmError> {
    tool_turn("finish", json!({"summary": "ok"}))
}

#[tokio::test]
async fn a_question_pauses_the_task_without_verify() {
    let e = env();
    let edit = tool_turn(
        "edit_file",
        json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
    );
    let b = ScriptedBackend::new(vec![edit, ask("default or error?")]);
    let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), limits()).await;
    assert_eq!(out.status, TaskStatus::NeedsInput, "{}", out.report);
    for part in [
        "status: needs_input",
        "question: default or error?",
        "continue_task",
        "verify: `exit 0` not run",
        "src/a.txt",
    ] {
        assert!(out.report.contains(part), "{part}: {}", out.report);
    }
    assert_eq!(b.requests().len(), 2);
    assert_consistent(&saved(&e));
}

#[tokio::test]
async fn finish_in_the_same_batch_waits_for_the_answer() {
    let e = env();
    let batch = multi_tool_turn(&[
        ("finish", json!({"summary": "ok"})),
        ("ask_cloud", json!({"question": "which?"})),
    ]);
    let b = ScriptedBackend::new(vec![batch]);
    let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), limits()).await;
    assert_eq!(out.status, TaskStatus::NeedsInput, "{}", out.report);
    assert!(out.report.contains("not run"), "{}", out.report);
    assert_consistent(&saved(&e));
}

#[tokio::test]
async fn an_empty_question_is_refused_and_not_counted() {
    let e = env();
    let b = ScriptedBackend::new(vec![ask("  "), ask("real?")]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::NeedsInput, "{}", out.report);
    assert!(out.report.contains("question: real?"), "{}", out.report);
}

#[tokio::test]
async fn the_limit_counts_the_whole_task() {
    let e = env();
    let b = ScriptedBackend::new(vec![ask("first?")]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::NeedsInput);

    let mut resumed = input(&e, None);
    resumed.resume = Some(Resume {
        history: saved(&e),
        instruction: "A".into(),
        run: 2,
        previous_status: TaskStatus::NeedsInput,
    });
    let b = ScriptedBackend::new(vec![ask("second?"), finish()]);
    let (out, _) = run_input(&e, &b, resumed, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(saved(&e).iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|c| c.contains("no more questions"))
    }));
}

#[tokio::test]
async fn zero_questions_hides_the_tool() {
    for (max, offered) in [(0, false), (1, true)] {
        let e = env();
        let b = ScriptedBackend::new(vec![finish()]);
        let mut l = limits();
        l.max_questions = max;
        run_input(&e, &b, input(&e, None), l).await;
        let names = b.tool_names.lock().unwrap()[0].clone();
        assert_eq!(names.iter().any(|n| n == "ask_cloud"), offered, "{max}");
    }
}

#[tokio::test]
async fn a_full_context_wins_over_a_question() {
    let e = env();
    let b = ScriptedBackend::new(vec![ask("more?"), text_turn("Not done: all")]);
    let mut i = input(&e, None);
    i.context_window = Some(120);
    let (out, _) = run_input(&e, &b, i, limits()).await;
    assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
    assert!(!out.report.contains("question:"), "{}", out.report);
    assert!(
        out.report.contains("Do not use continue_task"),
        "{}",
        out.report
    );
}
