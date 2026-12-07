use super::recorder::*;
use super::*;
use crate::llm::ChatMessage;
use std::path::Path;

fn setup() -> (tempfile::TempDir, tempfile::TempDir, TaskStore) {
    let data = tempfile::tempdir().unwrap();
    let proj = tempfile::tempdir().unwrap();
    let store = TaskStore::new(data.path()).unwrap();
    (data, proj, store)
}

fn state(id: &str, root: &Path) -> TaskState {
    TaskState {
        id: id.into(),
        project_root: root.into(),
        task: "do it".into(),
        status: TaskStatus::Running,
        report: None,
        pid: 7,
        created_at: 1,
        heartbeat_at: 0,
        progress: None,
        runs: 1,
    }
}

#[test]
fn old_state_without_heartbeat_loads_and_is_stale() {
    let (d, p, store) = setup();
    let dir = d.path().join("tasks/old1");
    std::fs::create_dir_all(&dir).unwrap();
    let json = serde_json::json!({
        "id": "old1", "project_root": p.path(), "task": "x",
        "status": "running", "report": null, "pid": 7, "created_at": 1
    });
    std::fs::write(dir.join("state.json"), json.to_string()).unwrap();
    let s = store.load("old1").unwrap().unwrap();
    assert_eq!(s.heartbeat_at, 0);
    assert!(s.progress.is_none());
    assert!(is_stale(&s, now_secs()));
}

#[test]
fn new_task_lives_in_the_project() {
    let (d, p, store) = setup();
    store.save(&state("t1", p.path())).unwrap();
    assert!(p.path().join(".llm-bridge/tasks/t1/state.json").is_file());
    assert_eq!(
        std::fs::read_to_string(p.path().join(".llm-bridge/.gitignore")).unwrap(),
        "*
"
    );
    assert!(!d.path().join("tasks").exists());
}

#[test]
fn gitignore_is_not_overwritten() {
    let (_d, p, store) = setup();
    std::fs::create_dir_all(p.path().join(".llm-bridge")).unwrap();
    std::fs::write(p.path().join(".llm-bridge/.gitignore"), "custom\n").unwrap();
    store.save(&state("t1", p.path())).unwrap();
    assert_eq!(
        std::fs::read_to_string(p.path().join(".llm-bridge/.gitignore")).unwrap(),
        "custom
"
    );
}

#[test]
fn other_store_finds_task_through_the_index() {
    let (d, p, a) = setup();
    a.save(&state("t2", p.path())).unwrap();
    let b = TaskStore::new(d.path()).unwrap();
    assert_eq!(b.load("t2").unwrap().unwrap().id, "t2");
}

#[test]
fn legacy_global_task_is_found_and_updated_in_place() {
    let (d, p, store) = setup();
    let dir = d.path().join("tasks/leg1");
    std::fs::create_dir_all(&dir).unwrap();
    let json = serde_json::json!({
        "id": "leg1", "project_root": p.path(), "task": "x",
        "status": "running", "report": null, "pid": 7, "created_at": 1
    });
    std::fs::write(dir.join("state.json"), json.to_string()).unwrap();
    let s = store.load("leg1").unwrap().unwrap();
    store.interrupt(s).unwrap();
    let raw = std::fs::read_to_string(dir.join("state.json")).unwrap();
    assert!(raw.contains("interrupted"), "{raw}");
    assert!(!p.path().join(".llm-bridge").exists());
}

#[test]
fn search_from_finds_project_state_without_index() {
    let (_d, p, a) = setup();
    a.save(&state("t3", p.path())).unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let sub = p.path().join("sub/dir");
    std::fs::create_dir_all(&sub).unwrap();
    let b = TaskStore::new(elsewhere.path())
        .unwrap()
        .with_search_from(&sub);
    assert_eq!(b.load("t3").unwrap().unwrap().id, "t3");
    let plain = TaskStore::new(elsewhere.path()).unwrap();
    assert!(plain.load("t3").unwrap().is_none());
}

#[test]
fn searched_places_names_every_lookup() {
    let (d, p, _s) = setup();
    let sub = p.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let store = TaskStore::new(d.path()).unwrap().with_search_from(&sub);
    let places: Vec<String> = store
        .searched_places("zz")
        .iter()
        .map(|x| x.display().to_string())
        .collect();
    let text = places.join("\n");
    assert!(text.contains(".llm-bridge"), "{text}");
    assert!(text.contains("index"), "{text}");
    assert!(text.contains("tasks"), "{text}");
}

#[test]
fn recorder_writes_into_the_project() {
    let (_d, p, store) = setup();
    store.save(&state("t4", p.path())).unwrap();
    let f = p.path().join("a.txt");
    std::fs::write(&f, "one").unwrap();
    let rec = store.recorder("t4", p.path()).unwrap();
    rec.before_write(&f).unwrap();
    assert!(
        p.path()
            .join(".llm-bridge/tasks/t4/manifest.json")
            .is_file()
    );
    assert!(p.path().join(".llm-bridge/tasks/t4/snapshots/0").is_file());
}

#[test]
fn staleness_rules() {
    let (_d, p, _store) = setup();
    let now = 10_000;
    let mut s = state("t", p.path());
    s.heartbeat_at = now - STALE_SECS;
    assert!(!is_stale(&s, now));
    s.heartbeat_at = now - STALE_SECS - 1;
    assert!(is_stale(&s, now));
    s.status = TaskStatus::Success;
    assert!(!is_stale(&s, now));
}

/// Review fix #2: the owner wrote again after we read: do not overwrite its state.
#[test]
fn interrupt_if_unchanged_skips_a_changed_state() {
    let (_d, p, store) = setup();
    let mut seen = state("t8", p.path());
    seen.heartbeat_at = 100;
    store.save(&seen).unwrap();
    let mut fresh = seen.clone();
    fresh.heartbeat_at = 200;
    store.save(&fresh).unwrap();
    let out = store.interrupt_if_unchanged(&seen).unwrap();
    assert_eq!(out.status, TaskStatus::Running);
    assert_eq!(out.heartbeat_at, 200);
    assert_eq!(
        store.load("t8").unwrap().unwrap().status,
        TaskStatus::Running
    );
    // Unchanged since we read it: now it is interrupted.
    let out = store.interrupt_if_unchanged(&fresh).unwrap();
    assert_eq!(out.status, TaskStatus::Interrupted);
}

#[test]
fn stale_watch_needs_a_steady_stale_heartbeat() {
    let (_d, p, _store) = setup();
    let now = 10_000;
    let mut s = state("t", p.path());
    s.heartbeat_at = now - 120;
    let mut quick = StaleWatch::new(std::time::Duration::ZERO);
    assert!(quick.dead(&s, now));
    let mut slow = StaleWatch::new(std::time::Duration::from_millis(150));
    assert!(!slow.dead(&s, now));
    std::thread::sleep(std::time::Duration::from_millis(200));
    // A new heartbeat restarts the observation, even if it is stale too.
    let mut moved = s.clone();
    moved.heartbeat_at = now - 100;
    assert!(!slow.dead(&moved, now));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(slow.dead(&moved, now));
    // A fresh heartbeat is never dead.
    moved.heartbeat_at = now;
    assert!(!slow.dead(&moved, now));
}

/// Review fix #3: an edit made by someone else between two runs stays a revert conflict.
#[test]
fn outside_edit_between_runs_is_still_a_revert_conflict() {
    let (_d, p, store) = setup();
    let (hand, task) = (p.path().join("hand.txt"), p.path().join("task.txt"));
    std::fs::write(&hand, "before").unwrap();
    std::fs::write(&task, "before").unwrap();
    let rec = store.recorder("t1", p.path()).unwrap();
    rec.before_write(&hand).unwrap();
    rec.before_write(&task).unwrap();
    std::fs::write(&hand, "run 1").unwrap();
    std::fs::write(&task, "run 1").unwrap();
    rec.finalize().unwrap();
    // The cloud agent fixes one file by hand before continuing.
    std::fs::write(&hand, "hand fix").unwrap();
    let rec2 = store.recorder("t1", p.path()).unwrap();
    std::fs::write(&task, "run 2").unwrap();
    rec2.finalize().unwrap();

    let r = store.revert("t1", false).unwrap();
    assert_eq!(r.skipped_conflicts, vec!["hand.txt".to_string()], "{r:?}");
    assert_eq!(r.restored, vec!["task.txt".to_string()], "{r:?}");
    assert_eq!(std::fs::read_to_string(&hand).unwrap(), "hand fix");
    assert_eq!(std::fs::read_to_string(&task).unwrap(), "before");
    let r = store.revert("t1", true).unwrap();
    assert!(r.restored.contains(&"hand.txt".to_string()), "{r:?}");
    assert_eq!(std::fs::read_to_string(&hand).unwrap(), "before");
}

#[test]
fn claim_run_is_exclusive_and_can_be_released() {
    let (_d, p, store) = setup();
    store.save(&state("c1", p.path())).unwrap();
    assert!(store.claim_run("c1", 2).unwrap());
    assert!(!store.claim_run("c1", 2).unwrap());
    assert!(store.claim_run("c1", 3).unwrap());
    store.release_run("c1", 2);
    assert!(store.claim_run("c1", 2).unwrap());
}

#[test]
fn messages_roundtrip_and_append() {
    let (_d, p, store) = setup();
    store.save(&state("m1", p.path())).unwrap();
    assert!(store.load_messages("m1").unwrap().is_none());
    store
        .append_messages("m1", &[ChatMessage::system("s"), ChatMessage::user("u")])
        .unwrap();
    store
        .append_messages(
            "m1",
            &[tool_call_msg("c1"), ChatMessage::tool_result("c1", "r")],
        )
        .unwrap();
    let got = store.load_messages("m1").unwrap().unwrap();
    assert_eq!(
        got,
        vec![
            ChatMessage::system("s"),
            ChatMessage::user("u"),
            tool_call_msg("c1"),
            ChatMessage::tool_result("c1", "r")
        ]
    );
}

fn tool_call_msg(id: &str) -> ChatMessage {
    ChatMessage {
        role: "assistant".into(),
        content: None,
        tool_calls: Some(vec![crate::llm::ToolCall {
            id: id.into(),
            kind: "function".into(),
            function: crate::llm::FunctionCall {
                name: "read_file".into(),
                arguments: "{}".into(),
            },
        }]),
        tool_call_id: None,
    }
}

fn write_lines(store: &TaskStore, id: &str, raw: &str) {
    std::fs::write(store.locate(id).unwrap().join("messages.jsonl"), raw).unwrap();
}

fn line(m: &ChatMessage) -> String {
    format!(
        "{}
",
        serde_json::to_string(m).unwrap()
    )
}

/// Review fix #4: a crash can leave half a line at the end of the saved conversation.
#[test]
fn load_messages_ignores_a_partial_last_line() {
    let (_d, p, store) = setup();
    store.save(&state("p1", p.path())).unwrap();
    let raw = format!(
        "{}{}{{\"role\":\"assi",
        line(&ChatMessage::system("s")),
        line(&ChatMessage::user("u"))
    );
    write_lines(&store, "p1", &raw);
    let got = store.load_messages("p1").unwrap().unwrap();
    assert_eq!(got, vec![ChatMessage::system("s"), ChatMessage::user("u")]);
}

#[test]
fn load_messages_cuts_back_to_a_consistent_point() {
    let (_d, p, store) = setup();
    store.save(&state("p2", p.path())).unwrap();
    let raw = format!(
        "{}{}{}{}{}",
        line(&ChatMessage::system("s")),
        line(&ChatMessage::user("u")),
        line(&tool_call_msg("c1")),
        line(&ChatMessage::tool_result("c1", "r")),
        line(&tool_call_msg("c2")), // its result never made it to disk
    );
    write_lines(&store, "p2", &raw);
    let got = store.load_messages("p2").unwrap().unwrap();
    assert_eq!(got.len(), 4, "{got:?}");
    assert_eq!(got.last().unwrap().role, "tool");
}

#[test]
fn load_messages_still_fails_on_a_bad_line_in_the_middle() {
    let (_d, p, store) = setup();
    store.save(&state("p3", p.path())).unwrap();
    let raw = format!(
        "{}garbage
{}",
        line(&ChatMessage::system("s")),
        line(&ChatMessage::user("u"))
    );
    write_lines(&store, "p3", &raw);
    assert!(store.load_messages("p3").is_err());
}

#[test]
fn append_after_a_partial_line_does_not_glue_onto_it() {
    let (_d, p, store) = setup();
    store.save(&state("p4", p.path())).unwrap();
    let raw = format!("{}{{\"role\":\"use", line(&ChatMessage::system("s")));
    write_lines(&store, "p4", &raw);
    store
        .append_messages("p4", &[ChatMessage::user("u")])
        .unwrap();
    let got = store.load_messages("p4").unwrap().unwrap();
    assert_eq!(got, vec![ChatMessage::system("s"), ChatMessage::user("u")]);
}

#[test]
fn input_roundtrip() {
    let (_d, p, store) = setup();
    store.save(&state("i1", p.path())).unwrap();
    assert!(store.load_input("i1").unwrap().is_none());
    let input = SavedInput {
        task: "t".into(),
        files: vec!["a".into()],
        verify: Some("make".into()),
        reasoning_effort: Some("low".into()),
        model: Some("qwen4".into()),
        max_tool_calls: 15,
        timeout_secs: 600,
    };
    store.save_input("i1", &input).unwrap();
    assert_eq!(store.load_input("i1").unwrap(), Some(input));
}

#[test]
fn saved_input_without_model_still_loads() {
    let json = r#"{"task":"t","files":[],"verify":null,"reasoning_effort":"low","max_tool_calls":5,"timeout_secs":60}"#;
    let input: SavedInput = serde_json::from_str(json).unwrap();
    assert_eq!(input.model, None);
}

#[test]
fn old_state_without_runs_reads_as_one() {
    let (d, p, store) = setup();
    let dir = d.path().join("tasks/r1");
    std::fs::create_dir_all(&dir).unwrap();
    let json = serde_json::json!({
        "id": "r1", "project_root": p.path(), "task": "x",
        "status": "success", "report": "r", "pid": 7, "created_at": 1
    });
    std::fs::write(dir.join("state.json"), json.to_string()).unwrap();
    assert_eq!(store.load("r1").unwrap().unwrap().runs, 1);
}

#[test]
fn recorder_reopen_unfinalizes() {
    let (_d, p, store) = setup();
    let f = p.path().join("a.txt");
    std::fs::write(&f, "before").unwrap();
    let rec = store.recorder("t1", p.path()).unwrap();
    rec.before_write(&f).unwrap();
    std::fs::write(&f, "run 1 edit").unwrap();
    rec.finalize().unwrap();
    // A second run starts and changes the file again, then dies without finalizing.
    let _rec2 = store.recorder("t1", p.path()).unwrap();
    std::fs::write(&f, "run 2 edit").unwrap();
    let r = store.revert("t1", false).unwrap();
    assert_eq!(r.restored, vec!["a.txt".to_string()], "{r:?}");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "before");
}

#[test]
fn interrupt_marks_and_saves() {
    let (_d, p, store) = setup();
    let s = state("t9", p.path());
    store.save(&s).unwrap();
    let out = store.interrupt(s).unwrap();
    assert_eq!(out.status, TaskStatus::Interrupted);
    assert!(out.report.as_deref().unwrap().contains("revert_task"));
    assert_eq!(
        store.load("t9").unwrap().unwrap().status,
        TaskStatus::Interrupted
    );
}

#[test]
fn save_load_roundtrip() {
    let (_d, p, store) = setup();
    let mut s = state("t1", p.path());
    store.save(&s).unwrap();
    s.status = TaskStatus::Success;
    s.report = Some("ok".into());
    store.save(&s).unwrap();
    let back = store.load("t1").unwrap().unwrap();
    assert_eq!(back.status, TaskStatus::Success);
    assert_eq!(back.report.as_deref(), Some("ok"));
    assert!(store.load("missing").unwrap().is_none());
}

#[test]
fn before_write_snapshots_once() {
    let (_d, p, store) = setup();
    let f = p.path().join("a.txt");
    std::fs::write(&f, "original").unwrap();
    let rec = store.recorder("t1", p.path()).unwrap();
    rec.before_write(&f).unwrap();
    std::fs::write(&f, "first edit").unwrap();
    rec.before_write(&f).unwrap();
    std::fs::write(&f, "second edit").unwrap();
    rec.finalize().unwrap();
    let r = store.revert("t1", false).unwrap();
    assert_eq!(r.restored, vec!["a.txt".to_string()]);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "original");
}

#[test]
fn revert_restores_and_deletes_new() {
    let (_d, p, store) = setup();
    let changed = p.path().join("a.txt");
    let created = p.path().join("sub/new.txt");
    std::fs::write(&changed, "before").unwrap();
    let rec = store.recorder("t1", p.path()).unwrap();
    rec.before_write(&changed).unwrap();
    std::fs::write(&changed, "after").unwrap();
    rec.before_write(&created).unwrap();
    std::fs::create_dir_all(created.parent().unwrap()).unwrap();
    std::fs::write(&created, "new").unwrap();
    rec.finalize().unwrap();

    let touched = rec.touched();
    assert_eq!(touched.len(), 2);
    assert_eq!(touched[0].2.as_deref(), Some(b"before".as_slice()));
    assert!(!touched[1].1);

    let r = store.revert("t1", false).unwrap();
    assert_eq!(r.restored, vec!["a.txt".to_string()]);
    assert_eq!(r.deleted, vec!["sub/new.txt".to_string()]);
    assert_eq!(std::fs::read_to_string(&changed).unwrap(), "before");
    assert!(!created.exists());
}

#[test]
fn revert_skips_files_changed_after_finalize() {
    let (_d, p, store) = setup();
    let f = p.path().join("a.txt");
    std::fs::write(&f, "before").unwrap();
    let rec = store.recorder("t1", p.path()).unwrap();
    rec.before_write(&f).unwrap();
    std::fs::write(&f, "task edit").unwrap();
    rec.finalize().unwrap();
    std::fs::write(&f, "someone else").unwrap();
    let r = store.revert("t1", false).unwrap();
    assert_eq!(r.skipped_conflicts, vec!["a.txt".to_string()]);
    assert!(r.restored.is_empty());
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "someone else");
}

#[test]
fn revert_force_overwrites_conflicts() {
    let (_d, p, store) = setup();
    let f = p.path().join("a.txt");
    std::fs::write(&f, "before").unwrap();
    let rec = store.recorder("t1", p.path()).unwrap();
    rec.before_write(&f).unwrap();
    std::fs::write(&f, "task edit").unwrap();
    rec.finalize().unwrap();
    std::fs::write(&f, "someone else").unwrap();
    let r = store.revert("t1", true).unwrap();
    assert_eq!(r.restored, vec!["a.txt".to_string()]);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "before");
}

#[test]
fn revert_without_snapshots_is_empty() {
    let (_d, p, store) = setup();
    store.save(&state("t1", p.path())).unwrap();
    assert_eq!(store.revert("t1", false).unwrap(), RevertReport::default());
}
