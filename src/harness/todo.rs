//! The model's own checklist: `todo_write` replaces the whole list each call.

use crate::llm::ChatMessage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Todo {
    pub content: String,
    pub status: TodoStatus,
}

const MAX_TODOS: usize = 15;
const MAX_TODO_CHARS: usize = 200;

/// The list of a `todo_write` call: a list of {content, status} objects (empty is allowed).
pub(super) fn parse_todos(args: &serde_json::Value) -> Result<Vec<Todo>, String> {
    let Some(items) = args.get("todos").and_then(|v| v.as_array()) else {
        return Err(
            "todo_write needs 'todos': a list of {content, status} objects (an empty list clears it)"
                .into(),
        );
    };
    if items.len() > MAX_TODOS {
        return Err(format!(
            "todo_write takes at most {MAX_TODOS} items, got {}",
            items.len()
        ));
    }
    let mut todos = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let item = item
            .as_object()
            .ok_or_else(|| format!("todos[{i}] must be an object with content and status"))?;
        let content = item
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("todos[{i}] needs a string content"))?;
        let chars = content.chars().count();
        if chars > MAX_TODO_CHARS {
            return Err(format!(
                "todos[{i}] content is {chars} characters, at most {MAX_TODO_CHARS}"
            ));
        }
        let status = item.get("status").and_then(|v| v.as_str()).ok_or_else(|| {
            format!("todos[{i}] needs a status: pending, in_progress or completed")
        })?;
        let status = match status {
            "pending" => TodoStatus::Pending,
            "in_progress" => TodoStatus::InProgress,
            "completed" => TodoStatus::Completed,
            other => {
                return Err(format!(
                    "todos[{i}] has an invalid status '{other}': use pending, in_progress or completed"
                ));
            }
        };
        todos.push(Todo {
            content: content.to_string(),
            status,
        });
    }
    Ok(todos)
}

/// The items that are not completed, for the near-limit reminder: at most 5, then `+N more`.
/// Empty when everything is done (or there is no list).
pub(super) fn unfinished_summary(todos: &[Todo]) -> String {
    let open: Vec<&str> = todos
        .iter()
        .filter(|t| t.status != TodoStatus::Completed)
        .map(|t| t.content.as_str())
        .collect();
    let mut shown: Vec<String> = open.iter().take(5).map(|s| s.to_string()).collect();
    if open.len() > 5 {
        shown.push(format!("+{} more", open.len() - 5));
    }
    shown.join("; ")
}

/// The list as it stood at the last `todo_write` call in a saved conversation that worked.
/// A call that would have been refused (bad JSON, bad status, too long) changed nothing then,
/// so it is skipped now too. No such call: an empty list.
pub(super) fn restore_from_history(history: &[ChatMessage]) -> Vec<Todo> {
    history
        .iter()
        .rev()
        .filter_map(|m| m.tool_calls.as_ref())
        .flat_map(|calls| calls.iter().rev())
        .filter(|c| c.function.name == "todo_write")
        .find_map(|c| {
            let args = serde_json::from_str::<serde_json::Value>(&c.function.arguments).ok()?;
            parse_todos(&args).ok()
        })
        .unwrap_or_default()
}

/// The list as text the model sees back: one line per item plus a done count.
pub(super) fn render_todos(todos: &[Todo]) -> String {
    if todos.is_empty() {
        return "(no items)".into();
    }
    let done = todos
        .iter()
        .filter(|t| t.status == TodoStatus::Completed)
        .count();
    let mut out = String::new();
    for t in todos {
        let mark = match t.status {
            TodoStatus::Completed => "[x]",
            TodoStatus::InProgress => "[>]",
            TodoStatus::Pending => "[ ]",
        };
        out.push_str(&format!("{mark} {}\n", t.content));
    }
    out.push_str(&format!("({done} of {} done)", todos.len()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{FunctionCall, ToolCall};
    use serde_json::json;

    fn item(content: &str, status: &str) -> serde_json::Value {
        json!({"content": content, "status": status})
    }

    #[test]
    fn parse_accepts_the_three_statuses() {
        let args = json!({"todos": [
            item("a", "pending"),
            item("b", "in_progress"),
            item("c", "completed")
        ]});
        assert_eq!(
            parse_todos(&args).unwrap(),
            vec![
                Todo {
                    content: "a".into(),
                    status: TodoStatus::Pending
                },
                Todo {
                    content: "b".into(),
                    status: TodoStatus::InProgress
                },
                Todo {
                    content: "c".into(),
                    status: TodoStatus::Completed
                },
            ]
        );
    }

    #[test]
    fn parse_rejects_a_bad_status() {
        let args = json!({"todos": [item("a", "done")]});
        let e = parse_todos(&args).unwrap_err();
        assert!(e.contains("status"), "{e}");
        assert!(
            e.contains("pending") && e.contains("in_progress") && e.contains("completed"),
            "{e}"
        );
    }

    #[test]
    fn parse_rejects_more_than_15_items() {
        let items: Vec<_> = (0..16).map(|i| item(&format!("t{i}"), "pending")).collect();
        let e = parse_todos(&json!({"todos": items})).unwrap_err();
        assert!(e.contains("15"), "{e}");
    }

    #[test]
    fn parse_rejects_content_over_200_chars() {
        let long = "x".repeat(201);
        let e = parse_todos(&json!({"todos": [item(&long, "pending")]})).unwrap_err();
        assert!(e.contains("200"), "{e}");
        // exactly 200 is fine
        assert!(parse_todos(&json!({"todos": [item(&"x".repeat(200), "pending")]})).is_ok());
    }

    #[test]
    fn parse_accepts_several_in_progress() {
        let args = json!({"todos": [item("a", "in_progress"), item("b", "in_progress")]});
        assert_eq!(parse_todos(&args).unwrap().len(), 2);
    }

    #[test]
    fn parse_accepts_an_empty_list() {
        assert_eq!(parse_todos(&json!({"todos": []})).unwrap(), vec![]);
    }

    #[test]
    fn parse_rejects_todos_that_is_not_a_list() {
        for bad in [
            json!({}),
            json!({"todos": "hello"}),
            json!({"todos": {"content": "a"}}),
        ] {
            assert!(parse_todos(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn render_marks_each_status_and_counts_done() {
        let todos = vec![
            Todo {
                content: "a".into(),
                status: TodoStatus::Completed,
            },
            Todo {
                content: "b".into(),
                status: TodoStatus::InProgress,
            },
            Todo {
                content: "c".into(),
                status: TodoStatus::Pending,
            },
        ];
        assert_eq!(render_todos(&todos), "[x] a\n[>] b\n[ ] c\n(1 of 3 done)");
    }

    #[test]
    fn render_of_an_empty_list() {
        assert_eq!(render_todos(&[]), "(no items)");
    }

    fn todo(content: &str, status: TodoStatus) -> Todo {
        Todo {
            content: content.into(),
            status,
        }
    }

    #[test]
    fn unfinished_lists_at_most_five_then_more() {
        let list: Vec<Todo> = (1..=7)
            .map(|i| todo(&format!("t{i}"), TodoStatus::Pending))
            .collect();
        assert_eq!(unfinished_summary(&list), "t1; t2; t3; t4; t5; +2 more");
    }

    #[test]
    fn unfinished_skips_completed_items() {
        let list = [
            todo("done", TodoStatus::Completed),
            todo("a", TodoStatus::Pending),
            todo("b", TodoStatus::InProgress),
        ];
        assert_eq!(unfinished_summary(&list), "a; b");
    }

    #[test]
    fn unfinished_is_empty_when_all_done() {
        assert_eq!(unfinished_summary(&[todo("x", TodoStatus::Completed)]), "");
        assert_eq!(unfinished_summary(&[]), "");
    }

    fn call_msg(args: &str) -> ChatMessage {
        ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(vec![ToolCall {
                id: "c".into(),
                kind: "function".into(),
                function: FunctionCall {
                    name: "todo_write".into(),
                    arguments: args.into(),
                },
            }]),
            tool_call_id: None,
        }
    }

    const LIST_A: &str = r#"{"todos":[{"content":"a","status":"pending"}]}"#;
    const LIST_B: &str = r#"{"todos":[{"content":"b","status":"in_progress"}]}"#;

    #[test]
    fn restore_takes_the_last_valid_todo_write() {
        let history = [call_msg(LIST_A), call_msg(LIST_B)];
        assert_eq!(
            restore_from_history(&history),
            vec![todo("b", TodoStatus::InProgress)]
        );
    }

    #[test]
    fn restore_skips_a_broken_todo_write() {
        let history = [
            call_msg(LIST_A),
            call_msg("{not json"),
            call_msg(r#"{"todos":[{"content":"x","status":"done"}]}"#),
        ];
        assert_eq!(
            restore_from_history(&history),
            vec![todo("a", TodoStatus::Pending)]
        );
    }

    #[test]
    fn restore_is_empty_without_any_todo_write() {
        assert!(restore_from_history(&[]).is_empty());
        assert!(restore_from_history(&[ChatMessage::user("hi")]).is_empty());
    }
}
