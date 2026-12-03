//! `llm-bridge config` through the real binary.

use std::path::Path;
use std::process::{Command, Output, Stdio};

use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn run(config: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_llm-bridge"))
        .args(args)
        .env("LLM_BRIDGE_CONFIG", config)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(o: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

fn tmp() -> (tempfile::TempDir, std::path::PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("nested").join("config.toml");
    (d, p)
}

#[test]
fn flags_write_the_file_and_show_reads_it_back() {
    let (_d, cfg) = tmp();
    let out = run(
        &cfg,
        &[
            "config",
            "--base-url",
            "http://127.0.0.1:9/v1",
            "--model",
            "m",
            "--api-key",
            "TOPSECRET",
        ],
    );
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("saved:"), "{stdout}");
    assert!(!stdout.contains("TOPSECRET") && !stderr.contains("TOPSECRET"));

    let out = run(&cfg, &["config", "--show"]);
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("base_url: http://127.0.0.1:9/v1"),
        "{stdout}"
    );
    assert!(stdout.contains("model: m"), "{stdout}");
    assert!(stdout.contains("api_key: set"), "{stdout}");
    assert!(!stdout.contains("TOPSECRET") && !stderr.contains("TOPSECRET"));
}

#[test]
fn unreachable_server_warns_but_keeps_the_values() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--base-url", "http://127.0.0.1:9/v1"]);
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("reachable: no"), "{stdout}");
    assert!(
        std::fs::read_to_string(&cfg)
            .unwrap()
            .contains("http://127.0.0.1:9/v1")
    );
}

#[tokio::test]
async fn reachable_server_lists_models() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "object": "list", "data": [{"id": "iq3_s", "object": "model"}]
        })))
        .mount(&server)
        .await;
    let (_d, cfg) = tmp();
    let url = format!("{}/v1", server.uri());
    let out = tokio::task::spawn_blocking(move || run(&cfg, &["config", "--base-url", &url]))
        .await
        .unwrap();
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("reachable: yes"), "{stdout}");
    assert!(stdout.contains("iq3_s"), "{stdout}");
}

#[tokio::test]
async fn a_refused_key_gets_its_own_hint() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401).set_body_string("nope"))
        .mount(&server)
        .await;
    let (_d, cfg) = tmp();
    let url = format!("{}/v1", server.uri());
    let out = tokio::task::spawn_blocking(move || {
        run(
            &cfg,
            &["config", "--base-url", &url, "--api-key", "TOPSECRET"],
        )
    })
    .await
    .unwrap();
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("reachable: no"), "{stdout}");
    assert!(stdout.contains("拒絕了這個 API key"), "{stdout}");
    assert!(!stdout.contains("TOPSECRET") && !stderr.contains("TOPSECRET"));
}

#[test]
fn flag_values_are_checked_like_prompt_answers() {
    let (_d, cfg) = tmp();
    for args in [
        vec!["config", "--model", "   "],
        vec!["config", "--base-url", "http://"],
    ] {
        let out = run(&cfg, &args);
        assert_eq!(out.status.code(), Some(1), "{args:?} {:?}", text(&out));
        assert!(!cfg.exists(), "{args:?}");
    }
}

#[test]
fn flag_values_are_trimmed() {
    let (_d, cfg) = tmp();
    let out = run(
        &cfg,
        &[
            "config",
            "--model",
            "  m  ",
            "--base-url",
            "http://127.0.0.1:9/v1",
        ],
    );
    assert!(out.status.success(), "{:?}", text(&out));
    let shown = text(&run(&cfg, &["config", "--show"])).0;
    assert!(
        shown.contains("model: m\n") || shown.ends_with("model: m"),
        "{shown}"
    );
}

#[test]
fn no_flags_without_a_terminal_is_a_usage_error() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config"]);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("--base-url") || stderr.contains("--base-url"),
        "{stdout}\n{stderr}"
    );
    assert!(!cfg.exists());
}

#[test]
fn bad_base_url_exits_1_and_writes_nothing() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--base-url", "nope"]);
    assert_eq!(out.status.code(), Some(1), "{:?}", text(&out));
    assert!(!cfg.exists());
}

#[test]
fn invalid_existing_file_aborts() {
    let (_d, cfg) = tmp();
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, "[llm\n").unwrap();
    let out = run(&cfg, &["config", "--model", "x"]);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("config.toml"), "{stderr}");
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "[llm\n");
}

#[test]
fn existing_comments_survive() {
    let (_d, cfg) = tmp();
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, "# mine\n[limits]\nmax_tool_calls = 7\n").unwrap();
    let out = run(&cfg, &["config", "--model", "x"]);
    assert!(out.status.success(), "{:?}", text(&out));
    let after = std::fs::read_to_string(&cfg).unwrap();
    assert!(after.contains("# mine"), "{after}");
    assert!(after.contains("max_tool_calls = 7"), "{after}");
    assert!(after.contains("model = \"x\""), "{after}");
}

#[test]
fn show_with_no_file_prints_defaults() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--show"]);
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("base_url: http://127.0.0.1:47831/v1"),
        "{stdout}"
    );
    assert!(stdout.contains("model: iq3_s"), "{stdout}");
    assert!(!cfg.exists());
}
