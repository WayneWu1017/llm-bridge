use super::*;

#[test]
fn local_tools_are_defined() {
    let names: Vec<String> = local_tool_defs(false).into_iter().map(|d| d.name).collect();
    assert_eq!(
        names,
        [
            "read_file",
            "list_dir",
            "grep",
            "glob",
            "edit_file",
            "create_file",
            "delete_file",
            "move_file",
            "todo_write",
            "finish"
        ]
    );
}

#[tokio::test]
async fn delete_file_through_the_loop() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("delete_file", json!({"path": "src/a.txt"})),
        tool_turn("finish", json!({"summary": "removed"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(!e.proj.path().join("src/a.txt").exists());
    assert!(
        out.report.contains("changed: src/a.txt (deleted, -1)"),
        "{}",
        out.report
    );
    assert_eq!(tool_results(&b.requests()[1]), ["deleted src/a.txt"]);
}

#[tokio::test]
async fn move_file_through_the_loop() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("move_file", json!({"from": "src/a.txt", "to": "src/b.txt"})),
        tool_turn("finish", json!({"summary": "renamed"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(
        out.report.contains("src/a.txt (deleted, -1)"),
        "{}",
        out.report
    );
    assert!(out.report.contains("src/b.txt (new, +1)"), "{}", out.report);
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/b.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn move_then_grep_old_path_then_edit() {
    let e = env();
    std::fs::write(e.proj.path().join("src/user.txt"), "see src/a.txt\n").unwrap();
    let b = ScriptedBackend::new(vec![
        tool_turn("move_file", json!({"from": "src/a.txt", "to": "src/b.txt"})),
        tool_turn("grep", json!({"pattern": "src/a.txt"})),
        tool_turn(
            "edit_file",
            json!({"path": "src/user.txt", "old_text": "src/a.txt", "new_text": "src/b.txt"}),
        ),
        tool_turn("finish", json!({"summary": "renamed and fixed refs"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let results = tool_results(&b.requests()[2]);
    assert!(results[1].contains("src/user.txt"), "{results:?}");
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/user.txt")).unwrap(),
        "see src/b.txt\n"
    );
}

#[tokio::test]
async fn deleted_files_revert_after_the_task() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("delete_file", json!({"path": "src/a.txt"})),
        tool_turn("finish", json!({"summary": "removed"})),
    ]);
    run(&e, &b, None, limits()).await;
    assert!(!e.proj.path().join("src/a.txt").exists());
    let r = e.store.revert("t1", false).unwrap();
    assert_eq!(r.restored, vec!["src/a.txt".to_string()]);
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn bad_arguments_for_delete_and_move_are_reported_as_errors() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("delete_file", json!({})),
        tool_turn("move_file", json!({"from": "a"})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let r1 = tool_results(&b.requests()[1]);
    assert!(
        r1[0].starts_with("Error:") && r1[0].contains("path"),
        "{r1:?}"
    );
    let r2 = tool_results(&b.requests()[2]);
    assert!(
        r2[1].starts_with("Error:") && r2[1].contains("to"),
        "{r2:?}"
    );
}

#[tokio::test]
async fn glob_through_the_loop() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("glob", json!({"pattern": "*.txt"})),
        tool_turn("finish", json!({"summary": "found the file"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert_eq!(tool_results(&b.requests()[1]), ["src/a.txt"]);
}

#[tokio::test]
async fn edit_file_with_edits_through_the_loop() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "edits": [{"old_text": "hello", "new_text": "bye"}]}),
        ),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "bye\n"
    );
}

#[tokio::test]
async fn edit_file_rejects_both_forms() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye",
                   "edits": [{"old_text": "hello", "new_text": "bye"}]}),
        ),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    run(&e, &b, None, limits()).await;
    let r1 = tool_results(&b.requests()[1]);
    assert!(
        r1[0].starts_with("Error:") && r1[0].contains("either old_text and new_text, or edits"),
        "{r1:?}"
    );
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn edit_file_rejects_neither_form() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("edit_file", json!({"path": "src/a.txt"})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    run(&e, &b, None, limits()).await;
    let r1 = tool_results(&b.requests()[1]);
    assert!(
        r1[0].starts_with("Error:") && r1[0].contains("either old_text and new_text, or edits"),
        "{r1:?}"
    );
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn edit_file_edits_must_be_a_list_of_text_pairs() {
    let e = env();
    let bad = [
        json!({"path": "src/a.txt", "edits": "hello"}),
        json!({"path": "src/a.txt", "edits": []}),
        json!({"path": "src/a.txt", "edits": [{"old_text": "hello"}]}),
        json!({"path": "src/a.txt", "edits": [{"old_text": 1, "new_text": "bye"}]}),
    ];
    let turns: Vec<_> = bad
        .iter()
        .map(|a| tool_turn("edit_file", a.clone()))
        .chain(std::iter::once(tool_turn(
            "finish",
            json!({"summary": "done"}),
        )))
        .collect();
    let b = ScriptedBackend::new(turns);
    run(&e, &b, None, limits()).await;
    let r1 = tool_results(&b.requests()[1]);
    for (i, r) in r1.iter().enumerate() {
        assert!(r.contains("edits"), "bad {i}: {r}");
    }
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "hello\n"
    );
}

#[test]
fn tool_label_uses_from_when_there_is_no_path() {
    assert_eq!(
        tool_label("move_file", r#"{"from":"src/a.rs","to":"src/b.rs"}"#),
        "move_file src/a.rs"
    );
    assert_eq!(tool_label("read_file", r#"{"path":"x"}"#), "read_file x");
}
