use super::stream::StreamAccumulator;
use super::*;
use crate::config::LlmConfig;
use std::time::Duration;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn cfg(url: &str) -> LlmConfig {
    LlmConfig {
        base_url: url.into(),
        model: "iq3_s".into(),
        api_key: String::new(),
        reasoning_effort: "medium".into(),
        thinking_budget: 4096,
        ..LlmConfig::default()
    }
}

fn req<'a>(
    messages: &'a [ChatMessage],
    tools: &'a [ToolDef],
    reasoning_effort: Option<&'a str>,
) -> ChatRequest<'a> {
    ChatRequest {
        model: "iq3_s",
        messages,
        tools,
        reasoning_effort,
        thinking_budget: None,
    }
}

/// One SSE chunk in Strata's shape, with the given `choices[0]` fields.
fn chunk(choice: serde_json::Value) -> serde_json::Value {
    let mut c = serde_json::json!({"index": 0, "delta": {}, "finish_reason": null});
    for (k, v) in choice.as_object().unwrap() {
        c[k] = v.clone();
    }
    serde_json::json!({"id": "chatcmpl-x", "object": "chat.completion.chunk", "model": "iq3_s", "choices": [c]})
}

fn delta(d: serde_json::Value) -> serde_json::Value {
    chunk(serde_json::json!({"delta": d}))
}

/// `data: <json>` lines, each followed by a blank line, plus `[DONE]` when asked.
fn sse(chunks: &[serde_json::Value], done: bool) -> String {
    let mut s: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    if done {
        s.push_str("data: [DONE]\n\n");
    }
    s
}

/// Two parallel tool calls with arguments split into pieces, as Strata streams them.
fn strata_tool_call_stream() -> Vec<serde_json::Value> {
    let mut v = vec![delta(
        serde_json::json!({"reasoning_content": "Read both."}),
    )];
    for (i, id, file) in [(0, "call_a", "a"), (1, "call_b", "b")] {
        v.push(delta(serde_json::json!({"tool_calls": [{"index": i, "id": id, "type": "function", "function": {"name": "read_file", "arguments": ""}}]})));
        for piece in ["{", "\"path\":\"", &format!("src/{file}.py"), "\"}"] {
            v.push(delta(
                serde_json::json!({"tool_calls": [{"index": i, "function": {"arguments": piece}}]}),
            ));
        }
    }
    let mut fin = chunk(serde_json::json!({"finish_reason": "tool_calls"}));
    fin["timings"] = serde_json::json!({"cache_n": 300, "prompt_n": 290});
    v.push(fin);
    v.push(
        serde_json::json!({"id": "chatcmpl-x", "choices": [], "usage": {
        "prompt_tokens": 290, "completion_tokens": 87, "total_tokens": 377,
        "completion_tokens_details": {"reasoning_tokens": 32}}}),
    );
    v
}

fn accumulate(
    text: &str,
    phases: &std::sync::Mutex<Vec<StreamPhase>>,
) -> Result<ChatOutcome, LlmError> {
    let mut acc = StreamAccumulator::default();
    let record = |p: StreamPhase| phases.lock().unwrap().push(p);
    for line in text.lines() {
        if acc.push_line(line, &record)? {
            break;
        }
    }
    acc.finish()
}

#[test]
fn stream_accumulates_parallel_tool_calls() {
    let phases = std::sync::Mutex::new(Vec::new());
    let out = accumulate(&sse(&strata_tool_call_stream(), true), &phases).unwrap();
    let calls = out.message.tool_calls.as_ref().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].id, "call_a");
    assert_eq!(calls[1].id, "call_b");
    assert_eq!(calls[0].function.name, "read_file");
    assert_eq!(calls[0].function.arguments, r#"{"path":"src/a.py"}"#);
    assert_eq!(calls[1].function.arguments, r#"{"path":"src/b.py"}"#);
    assert_eq!(out.cache_n, Some(300));
    assert_eq!(out.prompt_tokens, 290);
    assert_eq!(out.completion_tokens, 87);
    assert_eq!(out.reasoning_tokens, Some(32));
    assert!(
        !serde_json::to_string(&out.message)
            .unwrap()
            .contains("reasoning")
    );
}

#[test]
fn stream_reports_phases() {
    let mut chunks: Vec<_> = (0..3)
        .map(|_| delta(serde_json::json!({"reasoning_content": "hm"})))
        .collect();
    chunks.push(delta(serde_json::json!({"content": "h"})));
    chunks.push(delta(serde_json::json!({"content": "i"})));
    chunks.push(chunk(serde_json::json!({"finish_reason": "stop"})));
    let phases = std::sync::Mutex::new(Vec::new());
    let out = accumulate(&sse(&chunks, true), &phases).unwrap();
    use StreamPhase::*;
    assert_eq!(
        *phases.lock().unwrap(),
        vec![Thinking, Thinking, Thinking, Writing, Writing]
    );
    assert_eq!(out.message.content.as_deref(), Some("hi"));
    assert!(out.message.tool_calls.is_none());
}

#[test]
fn stream_without_finish_reason_is_error() {
    let chunks = vec![delta(serde_json::json!({"content": "partial"}))];
    let err = accumulate(&sse(&chunks, false), &Default::default()).unwrap_err();
    assert!(
        matches!(err, LlmError::BadResponse(ref m) if m.contains("ended early")),
        "{err:?}"
    );
}

#[test]
fn stream_finish_without_done_is_ok() {
    let chunks = vec![
        delta(serde_json::json!({"content": "ok"})),
        chunk(serde_json::json!({"finish_reason": "stop"})),
    ];
    let out = accumulate(&sse(&chunks, false), &Default::default()).unwrap();
    assert_eq!(out.message.content.as_deref(), Some("ok"));
}

#[test]
fn missing_usage_is_zero() {
    let chunks = vec![
        delta(serde_json::json!({"content": "ok"})),
        chunk(serde_json::json!({"finish_reason": "stop"})),
    ];
    let out = accumulate(&sse(&chunks, true), &Default::default()).unwrap();
    assert_eq!(out.prompt_tokens, 0);
    assert_eq!(out.reasoning_tokens, None);
}

#[tokio::test]
async fn client_parses_sse_response() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            sse(&strata_tool_call_stream(), true).into_bytes(),
            "text/event-stream",
        ))
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_secs(5),
    );
    let out = client
        .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
        .await
        .unwrap();
    let calls = out.message.tool_calls.unwrap();
    assert_eq!(calls[1].function.arguments, r#"{"path":"src/b.py"}"#);
    assert_eq!(out.reasoning_tokens, Some(32));
    assert_eq!(out.cache_n, Some(300));
}

#[tokio::test]
async fn sends_stream_and_reasoning_effort() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(serde_json::json!({
            "stream": true,
            "stream_options": {"include_usage": true},
            "reasoning_effort": "low"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
        .expect(1)
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_secs(5),
    );
    client
        .chat(req(&[ChatMessage::user("x")], &[], Some("low")), &|_| {})
        .await
        .unwrap();
}

/// Matches a JSON body that has no top-level `key`.
struct NoKey(&'static str);
impl wiremock::Match for NoKey {
    fn matches(&self, r: &wiremock::Request) -> bool {
        serde_json::from_slice::<serde_json::Value>(&r.body)
            .map(|v| v.get(self.0).is_none())
            .unwrap_or(false)
    }
}

#[tokio::test]
async fn sends_the_requested_model_not_the_configured_one() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(serde_json::json!({"model": "qwen4"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
        .expect(1)
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_secs(5),
    );
    let messages = [ChatMessage::user("x")];
    let request = ChatRequest {
        model: "qwen4",
        ..req(&messages, &[], None)
    };
    client.chat(request, &|_| {}).await.unwrap();
}

/// A request that carries a thinking budget of 64.
fn budget_req(messages: &[ChatMessage]) -> ChatRequest<'_> {
    ChatRequest {
        thinking_budget: Some(64),
        ..req(messages, &[], Some("low"))
    }
}

fn server_cfg(url: &str, server: crate::server_kind::ServerKind) -> LlmConfig {
    LlmConfig { server, ..cfg(url) }
}

#[tokio::test]
async fn basalt_budget_is_sent_as_reasoning_budget_tokens() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            serde_json::json!({"reasoning_budget_tokens": 64}),
        ))
        .and(NoKey("thinking_budget"))
        .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
        .expect(1)
        .mount(&server)
        .await;
    let url = format!("{}/v1", server.uri());
    let client = LlmClient::new(
        &server_cfg(&url, crate::server_kind::ServerKind::Basalt),
        Duration::from_secs(5),
    );
    client
        .chat(budget_req(&[ChatMessage::user("x")]), &|_| {})
        .await
        .unwrap();
}

#[tokio::test]
async fn strata_budget_keeps_its_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            serde_json::json!({"thinking_budget": 64}),
        ))
        .and(NoKey("reasoning_budget_tokens"))
        .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
        .expect(1)
        .mount(&server)
        .await;
    let url = format!("{}/v1", server.uri());
    let client = LlmClient::new(
        &server_cfg(&url, crate::server_kind::ServerKind::Strata),
        Duration::from_secs(5),
    );
    client
        .chat(budget_req(&[ChatMessage::user("x")]), &|_| {})
        .await
        .unwrap();
}

#[tokio::test]
async fn omits_reasoning_effort_when_none() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(NoKey("reasoning_effort"))
        .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
        .expect(1)
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_secs(5),
    );
    client
        .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
        .await
        .unwrap();
}

#[tokio::test]
async fn sends_thinking_budget_when_set() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(serde_json::json!({
            "reasoning_effort": "low",
            "thinking_budget": 4096
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
        .expect(1)
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_secs(5),
    );
    let msgs = [ChatMessage::user("x")];
    let mut r = req(&msgs, &[], Some("low"));
    r.thinking_budget = Some(4096);
    client.chat(r, &|_| {}).await.unwrap();
}

#[tokio::test]
async fn omits_thinking_budget_when_none() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(NoKey("thinking_budget"))
        .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
        .expect(1)
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_secs(5),
    );
    client
        .chat(req(&[ChatMessage::user("x")], &[], Some("low")), &|_| {})
        .await
        .unwrap();
}

/// A server that sends headers and one reasoning chunk, then goes quiet.
#[tokio::test]
async fn idle_timeout_while_streaming() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 65536];
        let _ = sock.read(&mut buf).await;
        let first = sse(
            &[delta(serde_json::json!({"reasoning_content": "hm"}))],
            false,
        );
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        sock.write_all(format!("{head}{first}").as_bytes())
            .await
            .unwrap();
        sock.flush().await.unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
    });
    let client = LlmClient::new(
        &cfg(&format!("http://127.0.0.1:{port}/v1")),
        Duration::from_millis(300),
    );
    let start = std::time::Instant::now();
    let err = client
        .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Timeout), "{err:?}");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

fn strata_tool_call_response() -> serde_json::Value {
    serde_json::json!({
        "id": "chatcmpl-1", "object": "chat.completion", "model": "iq3_s",
        "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {
            "role": "assistant", "content": null,
            "reasoning_content": "I should read the files first.",
            "tool_calls": [
                {"id": "call_a", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"src/lib.rs\"}"}},
                {"id": "call_b", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"Cargo.toml\"}"}}
            ]}}],
        "usage": {"prompt_tokens": 309, "completion_tokens": 125, "total_tokens": 434},
        "timings": {"cache_n": 300, "prompt_n": 9}
    })
}

#[tokio::test]
async fn parses_tool_calls_and_drops_reasoning() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_secs(5),
    );
    let out = client
        .chat(req(&[ChatMessage::user("fix it")], &[], None), &|_| {})
        .await
        .unwrap();
    let calls = out.message.tool_calls.as_ref().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].function.name, "read_file");
    assert_eq!(calls[1].id, "call_b");
    assert_eq!(out.message.role, "assistant");
    let json = serde_json::to_string(&out.message).unwrap();
    assert!(!json.contains("reasoning"));
    assert_eq!(out.prompt_tokens, 309);
    assert_eq!(out.completion_tokens, 125);
    assert_eq!(out.cache_n, Some(300));
}

#[tokio::test]
async fn sends_model_and_tools() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_partial_json(serde_json::json!({
            "model": "iq3_s",
            "tools": [{"type": "function", "function": {"name": "grep"}}]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(strata_tool_call_response()))
        .expect(1)
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_secs(5),
    );
    let tools = vec![ToolDef {
        name: "grep".into(),
        description: "search".into(),
        parameters: serde_json::json!({"type": "object", "properties": {}}),
    }];
    client
        .chat(req(&[ChatMessage::user("x")], &tools, None), &|_| {})
        .await
        .unwrap();
}

#[tokio::test]
async fn unreachable_server_is_clear_error() {
    // Bind then drop a listener to get a port nobody listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}/v1");
    let client = LlmClient::new(&cfg(&url), Duration::from_secs(5));
    let err = client
        .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Unreachable(_)));
    assert!(err.to_string().contains(&url));
    assert!(err.to_string().contains("is the server running?"), "{err}");
    assert!(!err.to_string().contains("Strata"), "{err}");
}

/// A host that drops SYNs (e.g. a remote Strata that is down) must fail fast as
/// Unreachable, not wait out the long request timeout.
#[tokio::test]
async fn blackholed_host_fails_fast_as_unreachable() {
    let url = "http://10.255.255.1:47831/v1";
    let client = LlmClient::new(&cfg(url), Duration::from_secs(60));
    let start = std::time::Instant::now();
    let err = client
        .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
        .await
        .unwrap_err();
    assert!(
        start.elapsed() < Duration::from_secs(15),
        "{:?}",
        start.elapsed()
    );
    assert!(matches!(err, LlmError::Unreachable(_)), "{err:?}");
}

#[tokio::test]
async fn timeout_maps_to_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(strata_tool_call_response())
                .set_delay(Duration::from_secs(2)),
        )
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_millis(200),
    );
    let err = client
        .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Timeout));
}

#[tokio::test]
async fn http_error_status_is_reported() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_secs(5),
    );
    let err = client
        .chat(req(&[ChatMessage::user("x")], &[], None), &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Http(500, ref b) if b.contains("boom")));
}

#[tokio::test]
async fn list_models_reads_ids() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "object": "list", "data": [{"id": "iq3_s", "object": "model"}]
        })))
        .mount(&server)
        .await;
    let client = LlmClient::new(
        &cfg(&format!("{}/v1", server.uri())),
        Duration::from_secs(5),
    );
    assert_eq!(
        client.list_models().await.unwrap(),
        vec!["iq3_s".to_string()]
    );
}

#[test]
fn tool_result_message_shape() {
    let m = ChatMessage::tool_result("call_a", "ok");
    let v = serde_json::to_value(&m).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"role": "tool", "content": "ok", "tool_call_id": "call_a"})
    );
}

#[test]
fn context_length_of_reads_the_known_fields() {
    let of = |body: &str| context_length_of(body.as_bytes(), "a");
    assert_eq!(
        of(r#"{"data":[{"id":"a","context_length":262144,"meta":{"n_ctx":1}}]}"#),
        Some(262144)
    );
    assert_eq!(
        of(r#"{"data":[{"id":"a","meta":{"n_ctx":32768}}]}"#),
        Some(32768)
    );
    assert_eq!(
        of(r#"{"data":[{"id":"a","max_model_len":8192}]}"#),
        Some(8192)
    );
    // A single-model server may name its model by file path.
    assert_eq!(
        of(r#"{"data":[{"id":"/m/x.gguf","context_length":4096}]}"#),
        Some(4096)
    );
    assert_eq!(
        of(r#"{"data":[{"id":"b","context_length":1},{"id":"c","context_length":2}]}"#),
        None
    );
    assert_eq!(of(r#"{"data":[{"id":"a"}]}"#), None);
    assert_eq!(of("not json"), None);
}
