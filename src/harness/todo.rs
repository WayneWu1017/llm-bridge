//! The model's own checklist: `todo_write` replaces the whole list each call.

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
}
