use super::*;
use crate::deps::DepRoots;
use crate::deps::test_support::{fake_home, lock_for};
use std::sync::Arc;

/// `input` plus a `foo 1.0.0` dependency whose source is on this machine.
fn with_deps(e: &Env) -> TaskInput {
    let pkgs = [("foo", "1.0.0")];
    let home = fake_home(e._data.path(), &pkgs);
    std::fs::write(e.proj.path().join("Cargo.lock"), lock_for(&pkgs)).unwrap();
    let mut inp = input(e, None);
    inp.deps = Arc::new(DepRoots::discover_in(e.proj.path(), Some(&home)));
    assert!(!inp.deps.is_empty());
    inp
}

fn dep_description_mentions(defs: &[crate::llm::ToolDef], name: &str) -> bool {
    defs.iter()
        .find(|d| d.name == name)
        .unwrap()
        .parameters
        .to_string()
        .contains("dep:")
}

#[test]
fn dep_hint_in_tool_descriptions_only_with_deps() {
    let with = local_tool_defs(true);
    for name in ["read_file", "list_dir", "grep", "glob"] {
        assert!(dep_description_mentions(&with, name), "{name}");
    }
    let without = serde_json::to_string(&local_tool_defs(false)).unwrap();
    assert!(!without.contains("dep:"), "{without}");
}

#[tokio::test]
async fn dependency_source_through_the_loop() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("list_dir", json!({"path": "dep:"})),
        tool_turn("read_file", json!({"path": "dep:foo/src/lib.rs"})),
        tool_turn("grep", json!({"pattern": "marker", "path": "dep:foo"})),
        tool_turn("finish", json!({"summary": "looked"})),
    ]);
    let out = run_input(&e, &b, with_deps(&e), limits()).await.0;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let results = tool_results(&b.requests()[3]);
    assert_eq!(results[0], "foo@1.0.0", "{results:?}");
    assert!(results[1].contains("1│pub fn marker() {}"), "{results:?}");
    assert!(
        results[2].contains("dep:foo@1.0.0/src/lib.rs:1:"),
        "{results:?}"
    );
    let system = b.requests()[0][0].content.clone().unwrap();
    assert!(system.contains("dep:<package>"), "{system}");
    let names = b.tool_names.lock().unwrap().clone();
    assert!(!names.is_empty());
}

#[tokio::test]
async fn writing_to_a_dependency_is_refused_and_the_task_continues() {
    let e = env();
    let inp = with_deps(&e);
    let lib = fake_home(e._data.path(), &[("foo", "1.0.0")])
        .join("registry/src/index.crates.io-abc/foo-1.0.0/src/lib.rs");
    let p = "dep:foo/src/lib.rs";
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": p, "old_text": "marker", "new_text": "x"}),
        ),
        tool_turn(
            "create_file",
            json!({"path": "dep:foo/new.rs", "content": "x"}),
        ),
        tool_turn("delete_file", json!({"path": p})),
        tool_turn("move_file", json!({"from": p, "to": "src/x.rs"})),
        tool_turn("finish", json!({"summary": "tried"})),
    ]);
    let out = run_input(&e, &b, inp, limits()).await.0;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let results = tool_results(&b.requests()[4]);
    assert_eq!(results.len(), 4, "{results:?}");
    for r in &results {
        assert!(r.starts_with("Error:") && r.contains("read-only"), "{r}");
    }
    assert_eq!(
        std::fs::read_to_string(lib).unwrap(),
        "pub fn marker() {}\n"
    );
}

#[tokio::test]
async fn no_deps_means_no_dep_hints() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("read_file", json!({"path": "dep:foo/x"})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    run(&e, &b, None, limits()).await;
    let system = b.requests()[0][0].content.clone().unwrap();
    assert!(!system.contains("dep:"), "{system}");
    let results = tool_results(&b.requests()[1]);
    assert!(
        results[0].starts_with("Error:") && results[0].contains("list_dir"),
        "{results:?}"
    );
}
