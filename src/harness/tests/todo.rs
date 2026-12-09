use super::*;
use crate::harness::todo::{parse_todos, render_todos};

fn todos(list: [&str; 3]) -> serde_json::Value {
    json!({"todos": [
        {"content": list[0], "status": "completed"},
        {"content": list[1], "status": "in_progress"},
        {"content": list[2], "status": "pending"}
    ]})
}

#[tokio::test]
async fn todo_write_replaces_the_list_and_echoes_it() {
    let e = env();
    let first = todos(["read", "write", "test"]);
    let second = todos(["find", "edit", "verify"]);
    let b = ScriptedBackend::new(vec![
        tool_turn("todo_write", first.clone()),
        tool_turn("todo_write", second.clone()),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let results = tool_results(&b.requests()[2]);
    let expected = render_todos(&parse_todos(&second).unwrap());
    assert_eq!(results[1], expected, "{results:?}");
    assert!(expected.contains("[>]") && expected.contains("(1 of 3 done)"));
}

#[tokio::test]
async fn todo_write_counts_as_a_tool_call() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("todo_write", todos(["a", "b", "c"])),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(out.report.contains("2/40 tool calls"), "{}", out.report);
}

#[tokio::test]
async fn todo_write_invalid_call_returns_an_error() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "todo_write",
            json!({"todos": [{"content": "a", "status": "done"}]}),
        ),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let r1 = tool_results(&b.requests()[1]);
    assert!(r1[0].starts_with("Error:"), "{r1:?}");
    assert!(r1[0].contains("status"), "{r1:?}");
}

#[tokio::test]
async fn reminder_names_the_unfinished_items() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![
        tool_turn("todo_write", todos(["done-step", "mid-step", "last-step"])),
        read(),
        read(),
        read(),
        tool_turn("finish", json!({"summary": "x"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 6;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let reqs = b.requests();
    let reminder = reqs
        .last()
        .unwrap()
        .iter()
        .filter_map(|m| m.content.as_deref())
        .find(|c| c.contains("tool calls left"))
        .expect("a reminder was sent");
    assert!(
        reminder.ends_with("\nUnfinished: mid-step; last-step"),
        "{reminder}"
    );
}

const TODO_HEADER: &str =
    "todo list at the end (the model's own claim; llm-bridge has not checked it):";

#[tokio::test]
async fn report_shows_the_todo_list_when_not_successful() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![
        tool_turn("todo_write", todos(["done-step", "mid-step", "last-step"])),
        read(),
        text_turn("Done: nothing much."),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
    assert!(out.report.contains(TODO_HEADER), "{}", out.report);
    assert!(
        out.report
            .contains("[x] done-step\n[>] mid-step\n[ ] last-step\n(1 of 3 done)"),
        "{}",
        out.report
    );
}

#[tokio::test]
async fn report_keeps_the_last_valid_list_after_a_bad_call() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("todo_write", todos(["done-step", "mid-step", "last-step"])),
        tool_turn(
            "todo_write",
            json!({"todos": [{"content": "broken-step", "status": "done"}]}),
        ),
        text_turn("Done: nothing."),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
    assert!(out.report.contains("[>] mid-step"), "{}", out.report);
    assert!(!out.report.contains("broken-step"), "{}", out.report);
}

#[tokio::test]
async fn report_omits_the_todo_list_on_success() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("todo_write", todos(["a", "b", "c"])),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(!out.report.contains(TODO_HEADER), "{}", out.report);
}

#[tokio::test]
async fn report_has_no_todo_section_without_todo_write() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![read(), read(), text_turn("Done: nothing.")]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
    assert!(!out.report.contains("todo list"), "{}", out.report);
}
