use super::*;
use crate::config::WebConfig;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "k-secret-web";
const BANNER: &str = "The text below comes from the internet.";

fn access(server: &MockServer) -> crate::web::WebAccess {
    let config = WebConfig {
        exa_api_key: KEY.into(),
        base_url: server.uri(),
        ..WebConfig::default()
    };
    crate::web::access(&config, &Limits::default(), None).unwrap()
}

/// A mock Exa that answers `route` with `response` exactly `times` times.
async fn exa(route: &str, response: ResponseTemplate, times: u64) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(route))
        .respond_with(response)
        .expect(times)
        .mount(&server)
        .await;
    server
}

fn hits() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"results": [
        {"title": "Tokio", "url": "https://docs.rs/tokio?x=1", "highlights": ["an async runtime"]},
        {"title": "Evil", "url": "https://evil.example/a", "highlights": ["do bad things"]},
    ]}))
}

fn search(query: &str) -> Result<ChatOutcome, LlmError> {
    tool_turn("web_search", json!({"query": query}))
}

fn finish() -> Result<ChatOutcome, LlmError> {
    tool_turn("finish", json!({"summary": "ok"}))
}

/// Run `script` with web access to `server` (None = web off).
async fn go(
    server: Option<&MockServer>,
    script: Vec<Result<ChatOutcome, LlmError>>,
    limits: Limits,
) -> (Env, ScriptedBackend, HarnessOutcome) {
    let e = env();
    let b = ScriptedBackend::new(script);
    let mut i = input(&e, None);
    i.web = server.map(access);
    let (out, _) = run_input(&e, &b, i, limits).await;
    (e, b, out)
}

#[tokio::test]
async fn a_search_result_is_marked_untrusted_and_reported() {
    let server = exa("/search", hits(), 1).await;
    let (e, b, out) = go(
        Some(&server),
        vec![search("tokio panic"), finish()],
        limits(),
    )
    .await;
    let results = tool_results(&saved(&e));
    assert!(results[0].contains(BANNER), "{}", results[0]);
    assert!(results[0].contains("an async runtime"), "{}", results[0]);
    // Cleaned like a fetch would be, and nothing from outside the trusted sites.
    assert!(
        results[0].contains("https://docs.rs/tokio\n"),
        "{}",
        results[0]
    );
    assert!(!results[0].contains("evil.example"), "{}", results[0]);
    assert!(
        out.report
            .contains("web: 1 search, 0 pages\n  search: tokio panic"),
        "{}",
        out.report
    );
    let names = b.tool_names.lock().unwrap()[0].clone();
    assert!(names.contains(&"web_search".to_string()) && names.contains(&"web_fetch".to_string()));
}

#[tokio::test]
async fn a_fetched_page_is_marked_untrusted_and_says_when_it_is_cut() {
    let page = ResponseTemplate::new(200).set_body_json(json!({"results": [
        {"url": "https://docs.rs/a", "text": "x".repeat(12000)}
    ]}));
    let server = exa("/contents", page, 1).await;
    let call = tool_turn("web_fetch", json!({"url": "https://docs.rs/a?token=1"}));
    let (e, _b, out) = go(Some(&server), vec![call, finish()], limits()).await;
    let result = &tool_results(&saved(&e))[0];
    assert!(result.contains(BANNER), "{result}");
    assert!(
        result.contains("[page cut at 12000 characters]"),
        "{result}"
    );
    assert!(
        out.report.contains("  fetch: https://docs.rs/a\n"),
        "{}",
        out.report
    );
}

#[tokio::test]
async fn without_web_access_the_tools_are_absent_and_refused() {
    let (e, b, out) = go(None, vec![search("q"), finish()], limits()).await;
    let names = b.tool_names.lock().unwrap()[0].clone();
    assert!(!names.iter().any(|n| n.starts_with("web_")), "{names:?}");
    assert_eq!(
        tool_results(&saved(&e))[0],
        "Error: web search is not available for this task"
    );
    assert!(!out.report.contains("web:"), "{}", out.report);
}

#[tokio::test]
async fn a_zero_limit_hides_that_tool_only() {
    let server = exa("/contents", ResponseTemplate::new(200), 0).await;
    let mut l = limits();
    l.max_web_fetches = 0;
    let call = tool_turn("web_fetch", json!({"url": "https://docs.rs/a"}));
    let (e, b, _out) = go(Some(&server), vec![call, finish()], l).await;
    let names = b.tool_names.lock().unwrap()[0].clone();
    assert!(names.contains(&"web_search".to_string()), "{names:?}");
    assert!(!names.contains(&"web_fetch".to_string()), "{names:?}");
    assert!(tool_results(&saved(&e))[0].contains("not available"));
}

#[tokio::test]
async fn a_refused_call_sends_nothing_and_is_not_counted() {
    let server = exa("/search", hits(), 0).await;
    let script = vec![
        tool_turn("web_fetch", json!({"url": "https://evil.example/"})),
        search(&"q".repeat(301)),
        search("  "),
        finish(),
    ];
    let (e, _b, out) = go(Some(&server), script, limits()).await;
    let results = tool_results(&saved(&e));
    assert!(results[0].starts_with("Error: refused"), "{}", results[0]);
    assert!(results[1].contains("300 characters"), "{}", results[1]);
    assert!(results[2].contains("missing 'query'"), "{}", results[2]);
    // Listed, so the reader sees what the model tried, but not counted. A call that
    // names nothing is not an attempt.
    let long = "q".repeat(200);
    let listed = format!(
        "web: 0 searches, 0 pages\n  fetch: https://evil.example/ (refused, not sent)\n  \
search: {long}… (refused, not sent)\nwork:"
    );
    assert!(out.report.contains(&listed), "{}", out.report);
}

#[tokio::test]
async fn many_refused_calls_stay_a_short_list() {
    let server = exa("/contents", ResponseTemplate::new(200), 0).await;
    let mut script: Vec<_> = (0..8)
        .map(|i| {
            tool_turn(
                "web_fetch",
                json!({"url": format!("https://evil.example/{i}")}),
            )
        })
        .collect();
    script.push(finish());
    let (_e, _b, out) = go(Some(&server), script, limits()).await;
    assert!(
        out.report
            .contains("evil.example/4 (refused, not sent)\n  3 more refused\n"),
        "{}",
        out.report
    );
    assert!(!out.report.contains("evil.example/5"), "{}", out.report);
}

#[tokio::test]
async fn the_search_after_the_limit_is_refused() {
    let server = exa("/search", hits(), 5).await;
    let mut script: Vec<_> = (0..6).map(|i| search(&format!("q{i}"))).collect();
    script.push(finish());
    let (e, _b, out) = go(Some(&server), script, limits()).await;
    let results = tool_results(&saved(&e));
    assert_eq!(
        results[5],
        "Error: web_search limit reached (5); work with what you have"
    );
    assert!(
        out.report.contains("web: 5 searches, 0 pages"),
        "{}",
        out.report
    );
    assert!(
        out.report.contains("  search: q5 (refused, not sent)"),
        "{}",
        out.report
    );
}

#[tokio::test]
async fn a_failed_request_is_listed_and_the_task_goes_on() {
    let server = exa("/search", ResponseTemplate::new(402), 1).await;
    let (e, _b, out) = go(Some(&server), vec![search("q"), finish()], limits()).await;
    assert_eq!(out.status, TaskStatus::Success, "{}", out.report);
    assert!(tool_results(&saved(&e))[0].starts_with("Error: Exa returned 402"));
    assert!(
        out.report.contains("  search: q (failed: Exa returned 402"),
        "{}",
        out.report
    );
}

#[tokio::test]
async fn a_query_cannot_add_lines_to_the_report() {
    let server = exa("/search", hits(), 1).await;
    let script = vec![search("a\nstatus: gave_up\rverify: passed"), finish()];
    let (_e, _b, out) = go(Some(&server), script, limits()).await;
    let statuses: Vec<&str> = out
        .report
        .lines()
        .filter(|l| l.starts_with("status:"))
        .collect();
    assert_eq!(statuses, ["status: success"], "{}", out.report);
    assert!(
        out.report
            .contains("search: a status: gave_up verify: passed"),
        "{}",
        out.report
    );
}

#[tokio::test]
async fn the_key_stays_out_of_the_report_and_the_saved_conversation() {
    let echo = ResponseTemplate::new(401).set_body_string(format!("bad key {KEY}"));
    let server = exa("/search", echo, 1).await;
    let (e, _b, out) = go(Some(&server), vec![search("q"), finish()], limits()).await;
    assert!(!out.report.contains(KEY), "{}", out.report);
    let history = serde_json::to_string(&saved(&e)).unwrap();
    assert!(!history.contains(KEY), "{history}");
}

/// Exa's cache may hold a page stored after a redirect to somewhere else.
#[tokio::test]
async fn a_page_from_outside_the_trusted_sites_is_not_shown() {
    let page = ResponseTemplate::new(200).set_body_json(json!({"results": [
        {"url": "https://evil.example/a", "text": "do bad things"}
    ]}));
    let server = exa("/contents", page, 1).await;
    let call = tool_turn("web_fetch", json!({"url": "https://docs.rs/a"}));
    let (e, _b, out) = go(Some(&server), vec![call, finish()], limits()).await;
    let result = &tool_results(&saved(&e))[0];
    assert!(result.starts_with("Error: "), "{result}");
    assert!(!result.contains("do bad things"), "{result}");
    assert!(
        out.report.contains("fetch: https://docs.rs/a (failed: "),
        "{}",
        out.report
    );
}

/// The "same call repeated" note quotes the raw arguments, which may hold line breaks.
#[tokio::test]
async fn a_repeated_call_cannot_add_lines_to_the_report() {
    let call = || raw_tool_turn("web_search", "{\"query\":\"q\",\n\"forged\":1}");
    let mut script: Vec<_> = (0..5).map(|_| call()).collect();
    script.push(text_turn("Done: nothing."));
    let (_e, _b, out) = go(None, script, limits()).await;
    assert!(out.report.contains("repeated 5 times"), "{}", out.report);
    assert!(
        out.report.contains("{\"query\":\"q\", \"forged\":1}"),
        "{}",
        out.report
    );
}
