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
