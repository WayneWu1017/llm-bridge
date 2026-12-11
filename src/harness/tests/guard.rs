use super::*;
use crate::testing::multi_tool_turn;

const NUDGE_TEXT: &str = "same list_dir call 3 times";

fn list() -> Result<ChatOutcome, LlmError> {
    tool_turn("list_dir", json!({"path": "src"}))
}

fn edit(old: &str) -> Result<ChatOutcome, LlmError> {
    tool_turn(
        "edit_file",
        json!({"path": "src/a.txt", "old_text": old, "new_text": "bye"}),
    )
}

fn finish() -> Result<ChatOutcome, LlmError> {
    tool_turn("finish", json!({"summary": "ok"}))
}

fn nudges(e: &Env) -> usize {
    saved(e)
        .iter()
        .filter(|m| {
            m.role == "user" && m.content.as_deref().is_some_and(|c| c.contains(NUDGE_TEXT))
        })
        .count()
}

#[tokio::test]
async fn nudged_at_three_and_stopped_at_five() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        list(),
        list(),
        list(),
        list(),
        list(),
        text_turn("Done: none"),
    ]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
    assert!(out.report.contains("repeated 5 times"), "{}", out.report);
    assert!(out.report.contains("Done: none"), "{}", out.report);
    assert_eq!(nudges(&e), 1);
    assert_consistent(&saved(&e));
}

#[tokio::test]
async fn a_successful_edit_resets_the_count() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        list(),
        list(),
        edit("hello"),
        list(),
        list(),
        finish(),
    ]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert_eq!(nudges(&e), 0);
}

#[tokio::test]
async fn a_failed_edit_does_not_reset_and_the_nudge_follows_the_whole_batch() {
    let e = env();
    let call = ("list_dir", json!({"path": "src"}));
    let batch = multi_tool_turn(&[call.clone(), call.clone(), call.clone(), call]);
    let b = ScriptedBackend::new(vec![edit("nope"), batch, finish()]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert_eq!(nudges(&e), 1);
    assert_consistent(&saved(&e));
}

#[tokio::test]
async fn verify_runs_after_a_repeat_stop() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        edit("hello"),
        list(),
        list(),
        list(),
        list(),
        list(),
        text_turn("Done"),
    ]);
    let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(
        out.report.contains("(run after the task was stopped)"),
        "{}",
        out.report
    );
}

#[tokio::test]
async fn finish_in_the_batch_of_the_fifth_repeat_still_finishes() {
    let e = env();
    let call = ("list_dir", json!({"path": "src"}));
    let batch = multi_tool_turn(&[
        call.clone(),
        call.clone(),
        call.clone(),
        call.clone(),
        call,
        ("finish", json!({"summary": "ok"})),
    ]);
    let b = ScriptedBackend::new(vec![edit("hello"), batch]);
    let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(
        !out.report.contains("never called finish"),
        "{}",
        out.report
    );
    assert!(out.report.contains("1/3 verify attempts"), "{}", out.report);
}
