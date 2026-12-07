use super::tools::tool_label;
use super::*;
use crate::config::Limits;
use crate::llm::{ChatOutcome, LlmError};
use crate::progress::{Progress, ProgressSink};
use crate::store::TaskStore;
use crate::testing::{ScriptedBackend, git_project, raw_tool_turn, text_turn, tool_turn};
use serde_json::json;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

struct Env {
    proj: tempfile::TempDir,
    _data: tempfile::TempDir,
    store: TaskStore,
    log: PathBuf,
}

fn env() -> Env {
    let proj = git_project();
    let data = tempfile::tempdir().unwrap();
    let store = TaskStore::new(data.path()).unwrap();
    let log = data.path().join("t1.jsonl");
    Env {
        proj,
        _data: data,
        store,
        log,
    }
}

fn input(e: &Env, verify: Option<&str>) -> TaskInput {
    TaskInput {
        id: "t1".into(),
        project_root: e.proj.path().into(),
        task: "change hello to bye".into(),
        files: vec!["src/a.txt".into()],
        verify: verify.map(String::from),
        verify_env: Vec::new(),
        check: None,
        reasoning_effort: None,
        thinking_budget: None,
        max_tool_calls: 40,
        timeout_secs: 60,
        resume: None,
    }
}

/// Every assistant tool call has its tool result before anything else follows.
fn assert_consistent(msgs: &[ChatMessage]) {
    let mut pending: Vec<String> = Vec::new();
    for m in msgs {
        match m.role.as_str() {
            "tool" => {
                let id = m.tool_call_id.clone().unwrap();
                let at = pending.iter().position(|p| *p == id);
                assert!(at.is_some(), "tool result {id} without a call: {msgs:#?}");
                pending.remove(at.unwrap());
            }
            role => {
                assert!(
                    pending.is_empty(),
                    "{pending:?} unanswered before a {role} message"
                );
                if let Some(calls) = &m.tool_calls {
                    pending = calls.iter().map(|c| c.id.clone()).collect();
                }
            }
        }
    }
    assert!(
        pending.is_empty(),
        "unanswered tool calls at the end: {pending:?}"
    );
}

fn saved(e: &Env) -> Vec<ChatMessage> {
    e.store.load_messages("t1").unwrap().unwrap_or_default()
}

#[tokio::test]
async fn conversation_is_saved_after_each_batch() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::Success);
    let msgs = saved(&e);
    let roles: Vec<&str> = msgs.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(
        roles,
        ["system", "user", "assistant", "tool", "assistant", "tool"]
    );
    assert_eq!(msgs.last().unwrap().content.as_deref(), Some("finished"));
    assert_consistent(&msgs);
}

#[tokio::test]
async fn saved_history_has_no_dangling_tool_calls() {
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let fin = || tool_turn("finish", json!({"summary": "done"}));
    // Tool-call limit.
    let e = env();
    let mut l = limits();
    l.max_tool_calls = 2;
    run_input(
        &e,
        &ScriptedBackend::new(vec![read(), read(), read()]),
        input(&e, None),
        l,
    )
    .await;
    assert_consistent(&saved(&e));
    // Verify attempts used up: the last finish gets the failure text as its result.
    let e = env();
    let (out, _) = run_input(
        &e,
        &ScriptedBackend::new(vec![fin(), fin(), fin()]),
        input(&e, Some("exit 1")),
        limits(),
    )
    .await;
    assert_eq!(out.status, TaskStatus::VerifyFailed);
    let msgs = saved(&e);
    assert_consistent(&msgs);
    assert!(
        msgs.last()
            .unwrap()
            .content
            .as_deref()
            .unwrap()
            .contains("failed")
    );
    // The model server fails on the second turn.
    let e = env();
    let b = ScriptedBackend::new(vec![read(), Err(LlmError::Timeout)]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::Error);
    assert_consistent(&saved(&e));
    // Parallel calls with finish in the same batch.
    let e = env();
    let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
        ("read_file", json!({"path": "src/a.txt"})),
        ("finish", json!({"summary": "done"})),
    ])]);
    run_input(&e, &b, input(&e, None), limits()).await;
    assert_consistent(&saved(&e));
}

/// Review fix #6: every call of the batch is answered even when `finish` ends the task.
#[tokio::test]
async fn two_finish_calls_in_one_batch_are_both_answered() {
    let e = env();
    let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
        ("finish", json!({"summary": "first"})),
        ("finish", json!({"summary": "second"})),
    ])]);
    let (out, p) = run_input(&e, &b, input(&e, None), limits()).await;
    assert_eq!(out.status, TaskStatus::Success);
    let msgs = saved(&e);
    assert_consistent(&msgs);
    let tools: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role == "tool")
        .map(|m| m.content.as_deref().unwrap())
        .collect();
    assert_eq!(tools.len(), 2, "{tools:?}");
    assert_eq!(tools[0], "finished");
    assert!(tools[1].contains("ignored"), "{tools:?}");
    // The ignored call is not work: only the first finish counts as a tool call.
    assert_eq!(p.tool_calls, 1);
}

/// Review focus 1: a turn cut off while its tools run leaves no half-answered batch.
#[tokio::test]
async fn cancel_mid_batch_does_not_save_the_batch() {
    let e = env();
    let cancel = CancellationToken::new();
    let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
        ("read_file", json!({"path": "src/a.txt"})),
        ("read_file", json!({"path": "src/a.txt"})),
    ])])
    .with_cancel_after_call(cancel.clone());
    let out = run_task(
        &b,
        input(&e, None),
        &limits(),
        None,
        &e.store,
        &e.log,
        cancel,
        ProgressSink::new(Progress::default()).0,
    )
    .await;
    assert_eq!(out.status, TaskStatus::Cancelled);
    let roles: Vec<String> = saved(&e).into_iter().map(|m| m.role).collect();
    assert_eq!(roles, ["system", "user"]);
}

#[tokio::test]
async fn resume_appends_instruction_and_keeps_history_identical() {
    let e = env();
    let b1 = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (first, _) = run_input(&e, &b1, input(&e, None), l).await;
    assert_eq!(first.status, TaskStatus::GaveUp);
    let history = saved(&e);

    let b2 = ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "done"}))]);
    let mut inp = input(&e, None);
    inp.resume = Some(Resume {
        history: history.clone(),
        instruction: "keep going".into(),
        run: 2,
        previous_status: TaskStatus::GaveUp,
    });
    let (second, _) = run_input(&e, &b2, inp, limits()).await;
    assert_eq!(second.status, TaskStatus::Success, "{}", second.report);
    let first_request = b2.requests()[0].clone();
    assert_eq!(&first_request[..history.len()], &history[..]);
    assert_eq!(first_request.len(), history.len() + 1);
    assert_eq!(
        first_request.last().unwrap(),
        &ChatMessage::user("keep going")
    );
    // Counted from zero for this run, and labelled as a continuation.
    assert!(
        second
            .report
            .contains("run: 2 (continued; run 1 ended gave_up)"),
        "{}",
        second.report
    );
    assert!(
        second.report.contains("1/40 tool calls"),
        "{}",
        second.report
    );
    // The saved conversation now holds both runs.
    assert_consistent(&saved(&e));
    assert!(saved(&e).len() > history.len());
}

fn limits() -> Limits {
    Limits {
        max_tool_calls: 40,
        max_verify_attempts: 3,
        max_check_calls: 6,
        check_timeout_secs: 60,
        task_timeout_secs: 60,
        request_timeout_secs: 60,
    }
}

async fn run(
    e: &Env,
    backend: &ScriptedBackend,
    verify: Option<&str>,
    limits: Limits,
) -> HarnessOutcome {
    run_input(e, backend, input(e, verify), limits).await.0
}

/// Runs `input` with the task limits taken from `limits`; returns the final progress too.
async fn run_input(
    e: &Env,
    backend: &ScriptedBackend,
    mut input: TaskInput,
    limits: Limits,
) -> (HarnessOutcome, Progress) {
    input.max_tool_calls = limits.max_tool_calls;
    input.timeout_secs = limits.task_timeout_secs;
    let (sink, _rx) = ProgressSink::new(Progress::default());
    let out = run_task(
        backend,
        input,
        &limits,
        None,
        &e.store,
        &e.log,
        CancellationToken::new(),
        sink.clone(),
    )
    .await;
    (out, sink.get())
}

fn edit_then_finish() -> Vec<Result<ChatOutcome, LlmError>> {
    vec![
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("finish", json!({"summary": "Replaced hello with bye."})),
    ]
}

fn tool_results(msgs: &[crate::llm::ChatMessage]) -> Vec<String> {
    msgs.iter()
        .filter(|m| m.role == "tool")
        .map(|m| m.content.clone().unwrap_or_default())
        .collect()
}

#[tokio::test]
async fn happy_path_edit_then_finish() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    let out = run(&e, &b, Some("exit 0"), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "bye\n"
    );
    assert!(out.report.contains("changed: src/a.txt (+1 -1)"));
    assert!(out.report.contains("verify: `exit 0` passed"));
    assert!(out.report.contains("note: Replaced hello with bye."));
    // The first request carries the system prompt and the task with file hints.
    let first = &b.requests()[0];
    assert_eq!(first[0].role, "system");
    assert!(first[1].content.as_deref().unwrap().contains("- src/a.txt"));
}

#[tokio::test]
async fn history_is_append_only() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run(&e, &b, None, limits()).await;
    let reqs = b.requests();
    assert_eq!(reqs.len(), 3);
    for pair in reqs.windows(2) {
        let (prev, next) = (&pair[0], &pair[1]);
        assert!(next.len() > prev.len());
        assert_eq!(&next[..prev.len()], &prev[..]);
    }
}

#[tokio::test]
async fn malformed_arguments_are_returned_as_error() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        raw_tool_turn("read_file", "{not json"),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success);
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].starts_with("Error:"), "{results:?}");
}

#[tokio::test]
async fn missing_required_argument_is_error() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("read_file", json!({})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    run(&e, &b, None, limits()).await;
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].contains("path"), "{results:?}");
    assert!(results[0].starts_with("Error:"));
}

#[tokio::test]
async fn unknown_tool_is_returned_as_error() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("run_shell", json!({"cmd": "rm -rf /"})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success);
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].contains("unknown tool"), "{results:?}");
    assert!(results[0].contains("delete_file"), "{results:?}");
    assert!(results[0].contains("move_file"), "{results:?}");
}

#[tokio::test]
async fn text_reply_gets_nudged() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        text_turn("I think I am done?"),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    run(&e, &b, None, limits()).await;
    let second = &b.requests()[1];
    assert_eq!(second.last().unwrap().role, "user");
    assert_eq!(second.last().unwrap().content.as_deref(), Some(NUDGE));
}

#[tokio::test]
async fn verify_failure_feeds_back_then_succeeds() {
    let e = env();
    let verify = if cfg!(windows) {
        "if exist ok.marker (exit 0) else (echo compile error E0308& echo.> ok.marker& exit 1)"
    } else {
        "test -f ok.marker || { echo compile error E0308; touch ok.marker; exit 1; }"
    };
    let b = ScriptedBackend::new(vec![
        tool_turn("finish", json!({"summary": "first try"})),
        tool_turn("finish", json!({"summary": "fixed"})),
    ]);
    let out = run(&e, &b, Some(verify), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(out.report.contains("2/3 verify attempts"));
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].contains("E0308"), "{results:?}");
}

#[tokio::test]
async fn verify_exhausted_is_verify_failed() {
    let e = env();
    let mut script = edit_then_finish();
    script.push(tool_turn("finish", json!({"summary": "again"})));
    let b = ScriptedBackend::new(script);
    let mut l = limits();
    l.max_verify_attempts = 2;
    let out = run(&e, &b, Some("exit 1"), l).await;
    assert_eq!(out.status, TaskStatus::VerifyFailed, "{}", out.report);
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "bye\n",
        "changes are kept"
    );
}

#[tokio::test]
async fn round_limit_gives_up() {
    let e = env();
    let script = (0..10)
        .map(|_| tool_turn("read_file", json!({"path": "src/a.txt"})))
        .collect();
    let b = ScriptedBackend::new(script);
    let mut l = limits();
    l.max_tool_calls = 3;
    let out = run(&e, &b, None, l).await;
    assert_eq!(out.status, TaskStatus::GaveUp);
    assert_eq!(b.requests().len(), 3);
}

#[tokio::test]
async fn llm_error_is_error_status() {
    let e = env();
    let b = ScriptedBackend::new(vec![Err(LlmError::Unreachable(
        "http://127.0.0.1:47831/v1".into(),
    ))]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Error);
    assert!(out.report.contains("http://127.0.0.1:47831/v1"));
}

#[tokio::test]
async fn non_git_project_is_error() {
    let e = env();
    std::fs::remove_dir(e.proj.path().join(".git")).unwrap();
    let b = ScriptedBackend::new(vec![]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Error);
    assert!(out.report.contains("git"));
}

#[tokio::test]
async fn cancel_stops_loop() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = run_task(
        &b,
        input(&e, None),
        &limits(),
        None,
        &e.store,
        &e.log,
        cancel,
        ProgressSink::new(Progress::default()).0,
    )
    .await;
    assert_eq!(out.status, TaskStatus::Cancelled);
    assert!(b.requests().is_empty());
}

#[tokio::test]
async fn cancel_interrupts_verify() {
    let e = env();
    let b = ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "done"}))]);
    let slow = if cfg!(windows) {
        "ping -n 30 127.0.0.1 >nul"
    } else {
        "sleep 30"
    };
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        c2.cancel();
    });
    let start = Instant::now();
    let out = run_task(
        &b,
        input(&e, Some(slow)),
        &limits(),
        None,
        &e.store,
        &e.log,
        cancel,
        ProgressSink::new(Progress::default()).0,
    )
    .await;
    assert_eq!(out.status, TaskStatus::Cancelled, "{}", out.report);
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn finish_in_same_batch_runs_after_other_calls() {
    let e = env();
    let b = ScriptedBackend::new(vec![crate::testing::multi_tool_turn(&[
        ("finish", json!({"summary": "done"})),
        (
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
    ])]);
    let out = run(&e, &b, None, limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert_eq!(
        std::fs::read_to_string(e.proj.path().join("src/a.txt")).unwrap(),
        "bye\n"
    );
    assert!(out.report.contains("changed: src/a.txt"));
}

/// A check command that passes only when `src/a.txt` contains `bye`.
fn check_wants_bye() -> &'static str {
    if cfg!(windows) {
        r"findstr bye src\a.txt >nul"
    } else {
        "grep -q bye src/a.txt"
    }
}

/// Appends a line to `calls.log` on every run, then exits 0.
fn check_counts_calls() -> &'static str {
    if cfg!(windows) {
        "echo x>> calls.log"
    } else {
        "echo x >> calls.log"
    }
}

fn slow_command() -> &'static str {
    if cfg!(windows) {
        "ping -n 30 127.0.0.1 >nul"
    } else {
        "sleep 30"
    }
}

fn edit_call() -> serde_json::Value {
    json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"})
}

fn with_check(e: &Env, verify: Option<&str>, check: &str) -> TaskInput {
    let mut inp = input(e, verify);
    inp.check = Some(check.into());
    inp
}

#[tokio::test]
async fn check_tool_is_offered_only_with_a_check_command() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run(&e, &b, None, limits()).await;
    assert!(
        b.tool_names
            .lock()
            .unwrap()
            .iter()
            .all(|names| !names.contains(&"run_check".to_string()))
    );
    assert!(!local_tool_defs().iter().any(|d| d.name == "run_check"));

    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run_input(&e, &b, with_check(&e, None, "exit 0"), limits()).await;
    assert!(
        b.tool_names
            .lock()
            .unwrap()
            .iter()
            .all(|names| names.contains(&"run_check".to_string()))
    );
}

#[tokio::test]
async fn prompt_mentions_run_check_only_when_available() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run(&e, &b, None, limits()).await;
    let plain = b.requests()[0][0].content.clone().unwrap();
    assert!(!plain.contains("run_check"));

    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run_input(&e, &b, with_check(&e, None, "exit 0"), limits()).await;
    let with = b.requests()[0][0].content.clone().unwrap();
    assert!(with.contains("run_check"));
}

#[tokio::test]
async fn run_check_failure_then_pass_then_finish_still_verifies() {
    let e = env();
    let check = if cfg!(windows) {
        "if exist ok.marker (exit 0) else (echo compile error E0308& echo.> ok.marker& exit 1)"
    } else {
        "test -f ok.marker || { echo compile error E0308; touch ok.marker; exit 1; }"
    };
    let b = ScriptedBackend::new(vec![
        tool_turn("edit_file", edit_call()),
        tool_turn("run_check", json!({})),
        tool_turn("run_check", json!({})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let (out, _) = run_input(&e, &b, with_check(&e, Some("exit 0"), check), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    // The checks did not use up a verify attempt; finish ran the real verify once.
    assert!(out.report.contains("1/3 verify attempts"), "{}", out.report);
    assert!(
        out.report.contains("checks: 2 (last: passed)"),
        "{}",
        out.report
    );
    let reqs = b.requests();
    let first = tool_results(&reqs[2]);
    assert!(first.last().unwrap().contains("E0308"), "{first:?}");
    assert!(first.last().unwrap().starts_with("check failed (exit 1)"));
    let second = tool_results(&reqs[3]);
    assert_eq!(second.last().unwrap(), "check passed");
    assert_consistent(&saved(&e));
}

#[tokio::test]
async fn run_check_runs_after_edits_in_the_same_batch() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        // run_check is listed first on purpose.
        crate::testing::multi_tool_turn(&[("run_check", json!({})), ("edit_file", edit_call())]),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let (out, _) = run_input(&e, &b, with_check(&e, None, check_wants_bye()), limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].starts_with("edited src/a.txt"), "{results:?}");
    assert_eq!(results[1], "check passed", "{results:?}");
    assert_consistent(&saved(&e));
}

#[tokio::test]
async fn run_check_limit_blocks_the_command() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("run_check", json!({})),
        tool_turn("run_check", json!({})),
        tool_turn("run_check", json!({})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let mut l = limits();
    l.max_check_calls = 2;
    let (out, p) = run_input(&e, &b, with_check(&e, None, check_counts_calls()), l).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let log = std::fs::read_to_string(e.proj.path().join("calls.log")).unwrap();
    assert_eq!(log.lines().count(), 2, "{log:?}");
    let third = tool_results(&b.requests()[3]);
    assert!(third.last().unwrap().contains("check limit reached"));
    // The refused call still counts as a tool call: 3 checks + finish.
    assert_eq!(p.tool_calls, 4);
    assert!(out.report.contains("checks: 3"), "{}", out.report);
}

#[tokio::test]
async fn run_check_timeout_is_reported() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("run_check", json!({})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let mut l = limits();
    l.check_timeout_secs = 1;
    let (out, _) = run_input(&e, &b, with_check(&e, None, slow_command()), l).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    let results = tool_results(&b.requests()[1]);
    assert!(results[0].contains("timed out"), "{results:?}");
    assert!(
        out.report.contains("checks: 1 (last: failed)"),
        "{}",
        out.report
    );
}

#[tokio::test]
async fn cancel_interrupts_run_check() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn("run_check", json!({})),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        c2.cancel();
    });
    let start = Instant::now();
    let out = run_task(
        &b,
        with_check(&e, None, slow_command()),
        &limits(),
        None,
        &e.store,
        &e.log,
        cancel,
        ProgressSink::new(Progress::default()).0,
    )
    .await;
    assert_eq!(out.status, TaskStatus::Cancelled, "{}", out.report);
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    assert_consistent(&saved(&e));
}

#[tokio::test]
async fn log_file_written() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    run(&e, &b, None, limits()).await;
    let log = std::fs::read_to_string(&e.log).unwrap();
    assert_eq!(log.lines().count(), 3);
    let first: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(first["cache_n"], 90);
    assert_eq!(first["tool_calls"][0]["name"], "read_file");
}

#[test]
fn local_tools_are_defined() {
    let names: Vec<String> = local_tool_defs().into_iter().map(|d| d.name).collect();
    assert_eq!(
        names,
        [
            "read_file",
            "list_dir",
            "grep",
            "edit_file",
            "create_file",
            "delete_file",
            "move_file",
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

#[test]
fn tool_label_uses_from_when_there_is_no_path() {
    assert_eq!(
        tool_label("move_file", r#"{"from":"src/a.rs","to":"src/b.rs"}"#),
        "move_file src/a.rs"
    );
    assert_eq!(tool_label("read_file", r#"{"path":"x"}"#), "read_file x");
}

#[tokio::test]
async fn task_reasoning_reaches_backend() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    let mut inp = input(&e, None);
    inp.reasoning_effort = Some("low".into());
    run_input(&e, &b, inp, limits()).await;
    let efforts = b.efforts.lock().unwrap().clone();
    assert_eq!(efforts.len(), 3);
    assert!(
        efforts.iter().all(|x| x.as_deref() == Some("low")),
        "{efforts:?}"
    );
}

#[tokio::test]
async fn cache_stats_are_summed_over_turns() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    // Three turns, each prompt 100 tokens with 90 cached.
    assert!(
        out.report
            .contains("prompt computed 30 tokens (cache hit 90%)"),
        "{}",
        out.report
    );
}

#[tokio::test]
async fn cache_stats_are_omitted_when_a_turn_does_not_report() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        text_turn("thinking out loud"),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let (out, _) = run_input(&e, &b, input(&e, None), limits()).await;
    assert!(!out.report.contains("cache hit"), "{}", out.report);
}

#[tokio::test]
async fn task_thinking_budget_reaches_backend() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish());
    let mut inp = input(&e, None);
    inp.reasoning_effort = Some("low".into());
    inp.thinking_budget = Some(4096);
    run_input(&e, &b, inp, limits()).await;
    let budgets = b.budgets.lock().unwrap().clone();
    assert_eq!(budgets.len(), 3);
    assert!(budgets.iter().all(|x| *x == Some(4096)), "{budgets:?}");
}

#[tokio::test]
async fn task_tool_limit_is_used() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![
        read(),
        read(),
        read(),
        tool_turn("finish", json!({"summary": "x"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp);
    assert_eq!(b.requests().len(), 2);
}

#[tokio::test]
async fn progress_tracks_turns_and_tools() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("finish", json!({"summary": "done"})),
    ]);
    let (out, p) = run_input(&e, &b, input(&e, Some("exit 0")), limits()).await;
    assert_eq!(out.status, TaskStatus::Success);
    assert_eq!(p.model_turns, 2);
    assert_eq!(p.tool_calls, 2);
    assert_eq!(p.verify_attempts, 1);
    assert_eq!(p.max_tool_calls, 40);
    assert_eq!(p.last_tool.as_deref(), Some("edit_file src/a.txt"));
    assert_eq!(p.turn_output_tokens, 2);
    assert_eq!(p.context_tokens, 100);
}

#[test]
fn limit_reminder_thresholds() {
    let min = |m: u64| Duration::from_secs(m * 60);
    assert_eq!(limit_reminder(34, 40, min(1), min(30)), None);
    let r = limit_reminder(35, 40, min(1), min(30)).unwrap();
    assert!(r.contains("Only 5 tool calls left"), "{r}");
    let r = limit_reminder(0, 40, min(24), min(30)).unwrap();
    assert!(r.contains("about 6 minutes"), "{r}");
    assert_eq!(limit_reminder(0, 10, min(0), min(30)), None);
    // No tool calls left means no further turn: nothing to remind about (and the
    // saved conversation of a continued task should not end on a stale warning).
    assert_eq!(limit_reminder(40, 40, min(1), min(30)), None);
    assert_eq!(limit_reminder(40, 40, min(29), min(30)), None);
}

#[tokio::test]
async fn reminder_appended_once_and_history_append_only() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![
        read(),
        read(),
        read(),
        read(),
        read(),
        tool_turn("finish", json!({"summary": "x"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 6;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::Success);
    let reqs = b.requests();
    let last = reqs.last().unwrap();
    let reminders = last
        .iter()
        .filter(|m| {
            m.role == "user"
                && m.content
                    .as_deref()
                    .is_some_and(|c| c.contains("tool calls left"))
        })
        .count();
    assert_eq!(reminders, 1);
    for pair in reqs.windows(2) {
        let (prev, next) = (&pair[0], &pair[1]);
        assert_eq!(&next[..prev.len()], &prev[..]);
    }
}

#[tokio::test]
async fn tool_limit_with_changes_runs_verify() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, p) = run_input(&e, &b, input(&e, Some("exit 0")), l).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(
        out.report
            .contains("passed (run after the tool-call limit)"),
        "{}",
        out.report
    );
    assert!(out.report.contains("never called finish"), "{}", out.report);
    assert_eq!(p.verify_attempts, 1);
}

fn failing_verify() -> &'static str {
    "exit 1"
}

#[tokio::test]
async fn tool_limit_verify_failed_stays_gave_up() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, Some(failing_verify())), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
    assert!(!out.report.contains("never called finish"));
}

#[tokio::test]
async fn tool_limit_without_verify_command_stays_gave_up() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
    ]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, None), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp, "{}", out.report);
}

#[tokio::test]
async fn cancel_during_post_limit_verify_is_cancelled() {
    let e = env();
    let b = ScriptedBackend::new(vec![
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
        ),
        tool_turn("read_file", json!({"path": "src/a.txt"})),
    ]);
    let slow = if cfg!(windows) {
        "ping -n 30 127.0.0.1 >nul"
    } else {
        "sleep 30"
    };
    let mut l = limits();
    l.max_tool_calls = 2;
    let mut inp = input(&e, Some(slow));
    inp.max_tool_calls = 2;
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(800)).await;
        c2.cancel();
    });
    let start = Instant::now();
    let out = run_task(
        &b,
        inp,
        &l,
        None,
        &e.store,
        &e.log,
        cancel,
        ProgressSink::new(Progress::default()).0,
    )
    .await;
    assert_eq!(out.status, TaskStatus::Cancelled, "{}", out.report);
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn tool_limit_without_changes_skips_verify() {
    let e = env();
    let read = || tool_turn("read_file", json!({"path": "src/a.txt"}));
    let b = ScriptedBackend::new(vec![read(), read(), read()]);
    let mut l = limits();
    l.max_tool_calls = 2;
    let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), l).await;
    assert_eq!(out.status, TaskStatus::GaveUp);
    assert!(out.report.contains("not run"), "{}", out.report);
    assert!(!out.report.contains("after the tool-call limit"));
}

/// Review fix #1: a model turn that outlasts the task's time limit is cut off.
#[tokio::test]
async fn time_limit_applies_during_a_model_turn() {
    let e = env();
    let b = ScriptedBackend::new(edit_then_finish()).with_delay(Duration::from_secs(4));
    let mut l = limits();
    l.task_timeout_secs = 1;
    let start = Instant::now();
    let (out, _) = run_input(&e, &b, input(&e, Some("exit 0")), l).await;
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(out.status, TaskStatus::GaveUp);
    assert!(out.report.contains("time limit"), "{}", out.report);
}
