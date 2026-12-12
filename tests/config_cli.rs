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
fn the_exa_key_is_saved_shown_as_set_and_cleared() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--exa-key", "EXASECRET"]);
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("saved:"), "{stdout}");
    // Only the web setting changed: the model server is not contacted.
    assert!(!stdout.contains("reachable"), "{stdout}");
    assert!(!stdout.contains("EXASECRET") && !stderr.contains("EXASECRET"));
    assert!(std::fs::read_to_string(&cfg).unwrap().contains("EXASECRET"));

    let (stdout, _) = text(&run(&cfg, &["config", "--show"]));
    assert!(stdout.contains("exa_api_key: set"), "{stdout}");
    assert!(!stdout.contains("EXASECRET"), "{stdout}");

    assert!(run(&cfg, &["config", "--exa-key", ""]).status.success());
    let (stdout, _) = text(&run(&cfg, &["config", "--show"]));
    assert!(stdout.contains("exa_api_key: not set"), "{stdout}");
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

fn write_cfg(cfg: &Path, body: &str) {
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(cfg, body).unwrap();
}

const DEAD: &str = "http://127.0.0.1:9/v1";

#[test]
fn server_flag_is_written_and_shown() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--server", "ollama", "--base-url", DEAD]);
    assert!(out.status.success(), "{:?}", text(&out));
    assert!(
        std::fs::read_to_string(&cfg)
            .unwrap()
            .contains("server = \"ollama\"")
    );
    let shown = text(&run(&cfg, &["config", "--show"])).0;
    assert!(shown.contains("server: ollama"), "{shown}");
    assert!(
        shown.contains("sends: reasoning_effort=no, thinking_budget=no"),
        "{shown}"
    );
}

#[test]
fn show_without_server_key_says_strata() {
    let (_d, cfg) = tmp();
    let shown = text(&run(&cfg, &["config", "--show"])).0;
    assert!(shown.contains("server: strata"), "{shown}");
    assert!(
        shown.contains("sends: reasoning_effort=yes, thinking_budget=yes"),
        "{shown}"
    );
}

#[test]
fn changing_type_resets_base_url() {
    let (_d, cfg) = tmp();
    write_cfg(&cfg, "[llm]\nbase_url = \"http://10.0.0.5:47831/v1\"\n");
    let out = run(&cfg, &["config", "--server", "ollama"]);
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    let after = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        after.contains("base_url = \"http://127.0.0.1:11434/v1\""),
        "{after}"
    );
    assert!(stdout.contains("http://127.0.0.1:11434/v1"), "{stdout}");
}

#[test]
fn explicit_base_url_beats_the_type_default() {
    let (_d, cfg) = tmp();
    write_cfg(&cfg, "[llm]\nbase_url = \"http://10.0.0.5:47831/v1\"\n");
    let out = run(
        &cfg,
        &[
            "config",
            "--server",
            "ollama",
            "--base-url",
            "http://10.0.0.9:11434/v1",
        ],
    );
    assert!(out.status.success(), "{:?}", text(&out));
    let after = std::fs::read_to_string(&cfg).unwrap();
    assert!(after.contains("http://10.0.0.9:11434/v1"), "{after}");
}

#[test]
fn same_type_keeps_a_custom_base_url() {
    let (_d, cfg) = tmp();
    write_cfg(
        &cfg,
        "[llm]\nserver = \"ollama\"\nbase_url = \"http://10.0.0.5:11434/v1\"\n",
    );
    let out = run(&cfg, &["config", "--server", "ollama"]);
    assert!(out.status.success(), "{:?}", text(&out));
    let after = std::fs::read_to_string(&cfg).unwrap();
    assert!(after.contains("http://10.0.0.5:11434/v1"), "{after}");
}

#[test]
fn other_without_base_url_errors_and_writes_nothing() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--server", "other"]);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("--base-url"), "{stderr}");
    assert!(!cfg.exists());
}

#[test]
fn other_with_base_url_is_written() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--server", "other", "--base-url", DEAD]);
    assert!(out.status.success(), "{:?}", text(&out));
    let after = std::fs::read_to_string(&cfg).unwrap();
    assert!(after.contains("server = \"other\""), "{after}");
    assert!(after.contains(DEAD), "{after}");
}

#[test]
fn invalid_server_flag_exits_1_and_writes_nothing() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--server", "nope"]);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("ollama"), "{stderr}");
    assert!(!cfg.exists());
}

#[test]
fn invalid_server_in_the_file_is_an_error() {
    let (_d, cfg) = tmp();
    write_cfg(&cfg, "[llm]\nserver = \"Ollama\"\n");
    let out = run(&cfg, &["config", "--show"]);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("config.toml"), "{stderr}");
    assert!(stderr.contains("llamacpp"), "{stderr}");
}

#[test]
fn saving_prints_the_restart_reminder() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--model", "m"]);
    assert!(text(&out).0.contains("重開"), "{:?}", text(&out));
}

#[test]
fn config_never_writes_the_override_keys() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--server", "ollama", "--base-url", DEAD]);
    assert!(out.status.success(), "{:?}", text(&out));
    let after = std::fs::read_to_string(&cfg).unwrap();
    for key in [
        "send_reasoning_effort",
        "send_thinking_budget",
        "model_switch",
        "reasoning_effort",
        "thinking_budget",
    ] {
        assert!(!after.contains(key), "{key} in {after}");
    }
}

#[test]
fn usage_text_lists_the_current_question_order() {
    let (_d, cfg) = tmp();
    let stderr = text(&run(&cfg, &["config"])).1;
    assert!(
        stderr.contains("server 類型、base_url、api key、model"),
        "{stderr}"
    );
    assert!(stderr.contains("--server <strata|basalt|"), "{stderr}");
}

#[test]
fn help_lists_basalt_as_a_server_type() {
    let (_d, cfg) = tmp();
    let help = text(&run(&cfg, &["config", "--help"])).0;
    assert!(help.contains("basalt"), "{help}");
}

#[test]
fn other_without_base_url_says_how_to_give_one() {
    let (_d, cfg) = tmp();
    let stderr = text(&run(&cfg, &["config", "--server", "other"])).1;
    assert!(
        stderr.contains("--base-url") && stderr.contains("互動"),
        "{stderr}"
    );
}

#[tokio::test]
async fn the_model_list_after_saving_is_capped() {
    let server = MockServer::start().await;
    let data: Vec<_> = (0..25)
        .map(|i| serde_json::json!({"id": format!("model-{i:02}"), "object": "model"}))
        .collect();
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"object": "list", "data": data})),
        )
        .mount(&server)
        .await;
    let (_d, cfg) = tmp();
    let url = format!("{}/v1", server.uri());
    let out = tokio::task::spawn_blocking(move || run(&cfg, &["config", "--base-url", &url]))
        .await
        .unwrap();
    let stdout = text(&out).0;
    assert!(stdout.contains("model-19"), "{stdout}");
    assert!(!stdout.contains("model-20"), "{stdout}");
    assert!(stdout.contains("25"), "{stdout}");
}

#[test]
fn an_invalid_server_in_the_file_can_be_repaired_with_the_server_flag() {
    let (_d, cfg) = tmp();
    write_cfg(
        &cfg,
        "# mine\n[llm]\nserver = \"Ollama\"\nbase_url = \"http://10.0.0.5:11434/v1\"\nmodel = \"x\"\n",
    );
    let out = run(&cfg, &["config", "--server", "ollama"]);
    assert!(out.status.success(), "{:?}", text(&out));
    let after = std::fs::read_to_string(&cfg).unwrap();
    assert!(after.contains("server = \"ollama\""), "{after}");
    assert!(
        after.contains("# mine") && after.contains("model = \"x\""),
        "{after}"
    );
    // The old type is unknown, so the custom address is not replaced by a default.
    assert!(after.contains("http://10.0.0.5:11434/v1"), "{after}");
    assert!(
        text(&run(&cfg, &["config", "--show"]))
            .0
            .contains("server: ollama")
    );
}

#[test]
fn an_invalid_server_is_not_repaired_by_other_edits() {
    let (_d, cfg) = tmp();
    let body = "[llm]\nserver = \"Ollama\"\n";
    write_cfg(&cfg, body);
    for args in [vec!["config", "--model", "m"], vec!["config", "--show"]] {
        let out = run(&cfg, &args);
        let (stdout, stderr) = text(&out);
        assert_eq!(out.status.code(), Some(1), "{args:?} {stdout}\n{stderr}");
        assert!(stderr.contains("llamacpp"), "{stderr}");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), body);
    }
}

#[test]
fn server_flag_accepts_basalt_and_resets_the_address() {
    let (_d, cfg) = tmp();
    let out = run(&cfg, &["config", "--server", "basalt"]);
    assert!(out.status.success(), "{:?}", text(&out));
    let after = std::fs::read_to_string(&cfg).unwrap();
    assert!(after.contains("server = \"basalt\""), "{after}");
    assert!(after.contains("http://127.0.0.1:8080/v1"), "{after}");
    let shown = text(&run(&cfg, &["config", "--show"])).0;
    assert!(shown.contains("server: basalt"), "{shown}");
    assert!(shown.contains("model switching=yes"), "{shown}");
}
