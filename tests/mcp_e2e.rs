//! End to end: launch the real binary over stdio, drive it with an MCP client,
//! and stand in for Strata with a mock HTTP server.

use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Harness {
    _mock: MockServer,
    _data: tempfile::TempDir,
    project: tempfile::TempDir,
    client: RunningService<rmcp::RoleClient, ()>,
}

fn tool_call_response(id: &str, name: &str, args: serde_json::Value) -> serde_json::Value {
    json!({
        "id": "chatcmpl", "object": "chat.completion", "model": "iq3_s",
        "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {
            "role": "assistant", "content": null, "reasoning_content": "thinking",
            "tool_calls": [{"id": id, "type": "function",
                "function": {"name": name, "arguments": args.to_string()}}]
        }}],
        "usage": {"prompt_tokens": 500, "completion_tokens": 20},
        "timings": {"cache_n": 480}
    })
}

async fn start() -> Harness {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list", "data": [{"id": "iq3_s", "object": "model"}]
        })))
        .mount(&mock)
        .await;
    // First chat call edits the file, every later one finishes.
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(tool_call_response(
            "call_1",
            "edit_file",
            json!({"path": "a.txt", "old_text": "hello", "new_text": "bye"}),
        )))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(tool_call_response(
            "call_2",
            "finish",
            json!({"summary": "Changed hello to bye."}),
        )))
        .with_priority(2)
        .mount(&mock)
        .await;

    let data = tempfile::tempdir().unwrap();
    let config = data.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[llm]\nbase_url = \"{}/v1\"\n\n[codegraph]\ncommand = \"off\"\n",
            mock.uri()
        ),
    )
    .unwrap();

    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir(project.path().join(".git")).unwrap();
    std::fs::write(project.path().join("a.txt"), "hello\n").unwrap();
    std::fs::write(
        project.path().join(".llm-bridge.toml"),
        "verify = \"exit 0\"\n",
    )
    .unwrap();

    let cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_llm-bridge")).configure(|c| {
        c.env("LLM_BRIDGE_CONFIG", &config)
            .env("LLM_BRIDGE_DATA_DIR", data.path());
    });
    let client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    Harness {
        _mock: mock,
        _data: data,
        project,
        client,
    }
}

async fn call(h: &Harness, name: &str, args: serde_json::Value) -> CallToolResult {
    let serde_json::Value::Object(args) = args else {
        panic!("args must be an object")
    };
    h.client
        .call_tool(CallToolRequestParams::new(name.to_string()).with_arguments(args))
        .await
        .unwrap()
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn task_id(report: &str) -> String {
    report
        .lines()
        .find_map(|l| l.strip_prefix("task: "))
        .expect("task line")
        .to_string()
}

#[tokio::test]
async fn e2e_lists_five_tools() {
    let h = start().await;
    let tools = h.client.list_all_tools().await.unwrap();
    let mut names: Vec<String> = tools.into_iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "await_task",
            "bridge_status",
            "cancel_task",
            "delegate_task",
            "revert_task"
        ]
    );
}

#[tokio::test]
async fn e2e_delegate_edits_file_then_revert() {
    let h = start().await;
    let root = h.project.path().to_string_lossy().into_owned();
    let r = call(
        &h,
        "delegate_task",
        json!({"project_root": root, "task": "change hello to bye", "wait_secs": 30}),
    )
    .await;
    let report = text(&r);
    assert_ne!(r.is_error, Some(true), "{report}");
    assert!(report.contains("status: success"), "{report}");
    assert!(report.contains("a.txt (+1 -1)"), "{report}");
    assert!(report.contains("verify: `exit 0` passed"), "{report}");
    assert!(
        !report.contains("thinking"),
        "reasoning must not leak: {report}"
    );
    assert_eq!(
        std::fs::read_to_string(h.project.path().join("a.txt")).unwrap(),
        "bye\n"
    );

    let r = call(&h, "revert_task", json!({"task_id": task_id(&report)})).await;
    assert!(text(&r).contains("restored: a.txt"), "{}", text(&r));
    assert_eq!(
        std::fs::read_to_string(h.project.path().join("a.txt")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn e2e_await_after_running() {
    let h = start().await;
    let root = h.project.path().to_string_lossy().into_owned();
    let r = call(
        &h,
        "delegate_task",
        json!({"project_root": root, "task": "change hello to bye", "wait_secs": 0}),
    )
    .await;
    let first = text(&r);
    let id = task_id(&first);
    let r = call(&h, "await_task", json!({"task_id": id, "wait_secs": 30})).await;
    assert!(text(&r).contains("status: success"), "{}", text(&r));
}

#[tokio::test]
async fn e2e_non_git_is_tool_error() {
    let h = start().await;
    let d = tempfile::tempdir().unwrap();
    let r = call(
        &h,
        "delegate_task",
        json!({"project_root": d.path().to_string_lossy(), "task": "x"}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("git"), "{}", text(&r));
}

#[tokio::test]
async fn e2e_bridge_status_reports_model() {
    let h = start().await;
    let r = call(&h, "bridge_status", json!({})).await;
    let t = text(&r);
    assert!(t.contains("reachable"), "{t}");
    assert!(t.contains("iq3_s"), "{t}");
}
