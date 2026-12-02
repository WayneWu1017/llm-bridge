//! `llm-bridge wait <task_id>` through the real binary, against a hand-written state file.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Write `<data>/tasks/<id>/state.json` the way llm-bridge stores it.
fn write_state(data: &Path, id: &str, status: &str, report: Option<&str>, heartbeat_at: u64) {
    write_state_in(
        &data.join("tasks").join(id),
        data,
        id,
        status,
        report,
        heartbeat_at,
    );
}

/// Same, into an explicit task folder (the project's `.llm-bridge/tasks/<id>`).
fn write_state_in(
    dir: &Path,
    data: &Path,
    id: &str,
    status: &str,
    report: Option<&str>,
    heartbeat_at: u64,
) {
    std::fs::create_dir_all(dir).unwrap();
    let state = serde_json::json!({
        "id": id, "project_root": data, "task": "x", "status": status,
        "report": report, "pid": 1, "created_at": 0, "heartbeat_at": heartbeat_at
    });
    let tmp = dir.join("state.json.tmp");
    std::fs::write(&tmp, state.to_string()).unwrap();
    std::fs::rename(&tmp, dir.join("state.json")).unwrap();
}

fn wait_cmd(data: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_llm-bridge"));
    c.arg("wait")
        .args(args)
        .env("LLM_BRIDGE_DATA_DIR", data)
        .env("LLM_BRIDGE_WAIT_POLL_MS", "50")
        .env("LLM_BRIDGE_WAIT_CONFIRM_MS", "0")
        .current_dir(data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

const REPORT: &str = "task: t1\nstatus: success";

#[test]
fn wait_prints_report_when_finished() {
    let d = tempfile::tempdir().unwrap();
    write_state(d.path(), "t1", "running", None, now());
    let child = wait_cmd(d.path(), &["t1"]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    write_state(d.path(), "t1", "success", Some(REPORT), now());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{REPORT}\n"));
}

#[test]
fn wait_is_silent_until_done() {
    let d = tempfile::tempdir().unwrap();
    write_state(d.path(), "t1", "running", None, now());
    let mut child = wait_cmd(d.path(), &["t1"]).spawn().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 64];
        let n = stdout.read(&mut buf).unwrap_or(0);
        let _ = tx.send(n);
    });
    // Nothing may be printed while the task is still running.
    assert!(rx.recv_timeout(Duration::from_millis(400)).is_err());
    write_state(d.path(), "t1", "success", Some(REPORT), now());
    let n = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(n > 0);
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

#[test]
fn wait_stale_heartbeat_is_interrupted() {
    let d = tempfile::tempdir().unwrap();
    write_state(d.path(), "t1", "running", None, now() - 120);
    let out = wait_cmd(d.path(), &["t1"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("status: interrupted"), "{stdout}");
}

#[test]
fn wait_unknown_id_exits_2() {
    let d = tempfile::tempdir().unwrap();
    let out = wait_cmd(d.path(), &["nope"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown task id"), "{stderr}");
    // A sandboxed agent (Antigravity) cannot see the data dir: say where we looked.
    assert!(stderr.contains("sandbox"), "{stderr}");
    assert!(stderr.contains("Looked in"), "{stderr}");
    assert!(stderr.contains("project directory"), "{stderr}");
    assert!(stderr.contains(&d.path().display().to_string()), "{stderr}");
    assert!(out.stdout.is_empty());
}

#[test]
fn wait_timeout_exits_3() {
    let d = tempfile::tempdir().unwrap();
    write_state(d.path(), "t1", "running", None, now() + 3600);
    let out = wait_cmd(d.path(), &["t1", "--timeout-secs", "1"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("status: running"), "{stdout}");
}

/// Review fix #2: a stale heartbeat that resumes within the confirm window is not "dead".
#[test]
fn wait_does_not_interrupt_when_heartbeat_resumes() {
    let d = tempfile::tempdir().unwrap();
    write_state(d.path(), "t1", "running", None, now() - 120);
    let child = wait_cmd(d.path(), &["t1"])
        .env("LLM_BRIDGE_WAIT_CONFIRM_MS", "2000")
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    write_state(d.path(), "t1", "running", None, now());
    std::thread::sleep(Duration::from_millis(500));
    write_state(d.path(), "t1", "success", Some(REPORT), now());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{REPORT}\n"));
}

/// The state lives in the project, so a sandboxed agent that cannot see the data dir
/// can still wait: the command only needs to run somewhere inside the project.
#[test]
fn wait_finds_state_in_project_from_subdir() {
    let data = tempfile::tempdir().unwrap();
    let proj = tempfile::tempdir().unwrap();
    let task_dir = proj.path().join(".llm-bridge/tasks/p1");
    write_state_in(&task_dir, proj.path(), "p1", "success", Some(REPORT), now());
    let sub = proj.path().join("web/src");
    std::fs::create_dir_all(&sub).unwrap();
    let out = wait_cmd(data.path(), &["p1"])
        .current_dir(&sub)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!(
            "{REPORT}
"
        )
    );
}
