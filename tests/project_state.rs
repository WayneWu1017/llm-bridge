//! The project-local `.llm-bridge/` folder against a real git repository.

use std::process::Command;

use llm_bridge::store::{TaskState, TaskStatus, TaskStore};

#[test]
fn bridge_dir_is_invisible_to_git() {
    let proj = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(proj.path())
            .output()
    };
    match git(&["init", "-q"]) {
        Ok(o) if o.status.success() => {}
        _ => {
            eprintln!("skipping: git is not available");
            return;
        }
    }
    let data = tempfile::tempdir().unwrap();
    let store = TaskStore::new(data.path()).unwrap();
    let state = TaskState {
        id: "t1".into(),
        project_root: proj.path().into(),
        task: "x".into(),
        status: TaskStatus::Running,
        report: None,
        pid: 1,
        created_at: 0,
        heartbeat_at: 0,
        progress: None,
        runs: 1,
    };
    store.save(&state).unwrap();
    let rec = store.recorder("t1", proj.path()).unwrap();
    let f = proj.path().join("a.txt");
    std::fs::write(&f, "one").unwrap();
    rec.before_write(&f).unwrap();

    let out = git(&["status", "--porcelain", "--untracked-files=all"]).unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("a.txt"), "{text}");
    assert!(!text.contains(".llm-bridge"), "{text}");
}
