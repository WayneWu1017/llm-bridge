//! `llm-bridge config`: set the Strata address, model and API key for this computer.

use std::io::{BufRead, Write};
use std::path::Path;
use std::time::Duration;

use crate::config::{Config, LlmConfig, config_path};
use crate::config_edit::{LlmEdits, apply_llm_edits, validate_base_url};
use crate::llm::{LlmClient, LlmError};

pub struct ConfigArgs {
    pub edits: LlmEdits,
    pub show: bool,
    /// stdin is a terminal, so questions can be asked.
    pub interactive: bool,
}

/// Ask for the three values. Enter keeps the current value; the end of input stops asking
/// and keeps the rest.
pub fn prompt_edits(
    current: &LlmConfig,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    read_secret: &mut dyn FnMut(&str) -> std::io::Result<String>,
) -> std::io::Result<LlmEdits> {
    let mut edits = LlmEdits::default();
    let question = format!(
        "Strata（或其他 OpenAI 相容 server）的位址 base_url [{}]: ",
        current.base_url
    );
    loop {
        match ask(input, out, &question)? {
            Answer::Eof => return Ok(edits),
            Answer::Empty => break,
            Answer::Text(answer) => match validate_base_url(&answer) {
                Ok(url) => {
                    edits.base_url = Some(url);
                    break;
                }
                Err(e) => writeln!(out, "{e}；請重新輸入，或直接按 Enter 保留目前的值")?,
            },
        }
    }
    match ask(input, out, &format!("模型名稱 model [{}]: ", current.model))? {
        Answer::Eof => return Ok(edits),
        Answer::Empty => {}
        Answer::Text(model) => edits.model = Some(model),
    }
    let key_state = if current.api_key.is_empty() {
        "未設定"
    } else {
        "已設定"
    };
    // The key is typed without terminal echo, so it never lands in the scrollback.
    let typed = read_secret(&format!("API key（輸入時不會顯示）[{key_state}]: "))?;
    let typed = typed.trim();
    edits.api_key = (!typed.is_empty()).then(|| typed.to_string());
    Ok(edits)
}

enum Answer {
    /// The input ended (Ctrl-D, closed pipe).
    Eof,
    /// An empty line: keep the current value.
    Empty,
    Text(String),
}

fn ask(input: &mut dyn BufRead, out: &mut dyn Write, question: &str) -> std::io::Result<Answer> {
    write!(out, "{question}")?;
    out.flush()?;
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        // End the half-written prompt line so the shell prompt does not glue onto it.
        writeln!(out)?;
        return Ok(Answer::Eof);
    }
    let answer = line.trim();
    Ok(if answer.is_empty() {
        Answer::Empty
    } else {
        Answer::Text(answer.to_string())
    })
}

pub fn show_text(cfg: &LlmConfig, path: &Path) -> String {
    format!(
        "config: {}\nserver: {}\nbase_url: {}\nmodel: {}\napi_key: {}\n{}",
        path.display(),
        cfg.server.as_str(),
        cfg.base_url,
        cfg.model,
        if cfg.api_key.is_empty() {
            "not set"
        } else {
            "set"
        },
        cfg.sends_line()
    )
}

/// A `--server` that changes the type, without an address of its own, takes that type's
/// usual address (returns a line saying so). A type with no usual address (`other`) needs
/// the address given.
fn resolve_server_edit(
    current: &LlmConfig,
    edits: &mut LlmEdits,
) -> Result<Option<String>, String> {
    let Some(kind) = edits.server else {
        return Ok(None);
    };
    if kind == current.server || edits.base_url.is_some() {
        return Ok(None);
    }
    match kind.caps().default_base_url {
        Some(url) => {
            edits.base_url = Some(url.to_string());
            Ok(Some(format!(
                "server 類型改成 {}：base_url 重設為 {url}（要用別的位址請加 --base-url）",
                kind.as_str()
            )))
        }
        None => Err(format!(
            "server 類型 {} 沒有預設位址，請用 --base-url 指定",
            kind.as_str()
        )),
    }
}

const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// Why the connection check failed. `message` never contains the API key.
#[derive(Debug)]
pub struct ConnectionError {
    pub message: String,
    /// The server answered, but refused the API key (HTTP 401 or 403).
    pub auth_rejected: bool,
}

/// Ask the server for its model list.
pub async fn check_connection(cfg: &LlmConfig) -> Result<Vec<String>, ConnectionError> {
    let client = LlmClient::new(cfg, CHECK_TIMEOUT);
    let result = tokio::time::timeout(CHECK_TIMEOUT, client.list_models())
        .await
        .map_err(|_| ConnectionError {
            message: "timed out after 5s".to_string(),
            auth_rejected: false,
        })?;
    result.map_err(|e| {
        let text = e.to_string();
        ConnectionError {
            message: if cfg.api_key.is_empty() {
                text
            } else {
                text.replace(&cfg.api_key, "***")
            },
            auth_rejected: matches!(e, LlmError::Http(401 | 403, _)),
        }
    })
}

/// Replace the file in one step (write a temp file next to it, then rename), so a crash
/// cannot leave half a config. A new file is private to the user on Unix: it holds the key.
fn write_config_file(path: &Path, text: &str) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.tmp{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp); // a leftover from a crashed run
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Ask for one answer that is not echoed. The question goes through `out` (Rust's stdout),
/// not through the password reader: on Windows `rpassword::prompt_password` writes the
/// question's UTF-8 bytes straight to the console, which shows Chinese as garbage under a
/// non-UTF-8 code page. The end of input counts as an empty answer.
fn ask_hidden(
    out: &mut dyn Write,
    question: &str,
    read: impl FnOnce() -> std::io::Result<String>,
) -> std::io::Result<String> {
    write!(out, "{question}")?;
    out.flush()?;
    let result = read();
    // Nothing the user typed was shown, so the Enter did not end the line either.
    writeln!(out)?;
    match result {
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(String::new()),
        other => other,
    }
}

fn hidden_prompt(question: &str) -> std::io::Result<String> {
    ask_hidden(&mut std::io::stdout(), question, rpassword::read_password)
}

const USAGE: &str = "llm-bridge config: 沒有給任何值，而且這裡不是終端機，沒辦法問問題。
用法：
  llm-bridge config                      在終端機裡依序問 base_url、model、api key
  llm-bridge config --server <strata|ollama|llamacpp|lmstudio|vllm|other> --base-url <URL> --model <NAME> --api-key <KEY>
                                         直接寫入給的值（可以只給其中幾個）
  llm-bridge config --show               顯示目前生效的設定";

/// Returns the exit code: 0 done, 1 usage or file error.
pub async fn run(
    args: ConfigArgs,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> anyhow::Result<i32> {
    let path = config_path();
    let current = match Config::load_from(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("llm-bridge config: {e}");
            return Ok(1);
        }
    };
    if args.show {
        writeln!(out, "{}", show_text(&current.llm, &path))?;
        return Ok(0);
    }
    let mut edits = if !args.edits.is_empty() {
        args.edits
    } else if args.interactive {
        prompt_edits(&current.llm, input, out, &mut hidden_prompt)?
    } else {
        eprintln!("{USAGE}");
        return Ok(1);
    };
    if edits.is_empty() {
        writeln!(out, "沒有變更")?;
        return Ok(0);
    }
    match resolve_server_edit(&current.llm, &mut edits) {
        Ok(Some(note)) => writeln!(out, "{note}")?,
        Ok(None) => {}
        Err(e) => {
            eprintln!("llm-bridge config: {e}");
            return Ok(1);
        }
    }
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            eprintln!("llm-bridge config: cannot read {}: {e}", path.display());
            return Ok(1);
        }
    };
    let updated = match apply_llm_edits(existing.as_deref(), &edits) {
        Ok(text) => text,
        Err(e) => {
            eprintln!("llm-bridge config: {}: {e}", path.display());
            return Ok(1);
        }
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_config_file(&path, &updated)?;
    writeln!(out, "saved: {}", path.display())?;
    writeln!(out, "已經開著的 Claude Code / Codex 要重開，才會用新設定。")?;

    // Check with the values as they are now in the file.
    let saved = Config::load_from(&path)?;
    match check_connection(&saved.llm).await {
        Ok(models) => writeln!(out, "reachable: yes\nmodels: {}", models.join(", "))?,
        Err(why) => {
            let hint = if why.auth_rejected {
                "值已經存檔；但 server 拒絕了這個 API key，請再跑一次 llm-bridge config 設定正確的 key。"
            } else {
                "值已經存檔；server 起來之後可以再跑 llm-bridge config --show 確認。"
            };
            writeln!(out, "reachable: no ({})\n{hint}", why.message)?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(key: &str) -> LlmConfig {
        LlmConfig {
            api_key: key.into(),
            ..LlmConfig::default()
        }
    }

    /// `typed` answers base_url and model; `secret` is what the hidden key prompt returns.
    fn prompt(current: &LlmConfig, typed: &str, secret: &str) -> (LlmEdits, String) {
        let mut out = Vec::new();
        let mut read_secret = |_: &str| Ok(secret.to_string());
        let edits =
            prompt_edits(current, &mut typed.as_bytes(), &mut out, &mut read_secret).unwrap();
        (edits, String::from_utf8(out).unwrap())
    }

    #[test]
    fn prompt_enter_keeps_everything() {
        let (edits, _) = prompt(&cfg(""), "\n\n", "");
        assert_eq!(edits, LlmEdits::default());
    }

    #[test]
    fn prompt_takes_typed_values_trimmed() {
        let (edits, _) = prompt(&cfg(""), "  http://h:1/v1 \nm2\n", " secret ");
        assert_eq!(edits.base_url.as_deref(), Some("http://h:1/v1"));
        assert_eq!(edits.model.as_deref(), Some("m2"));
        assert_eq!(edits.api_key.as_deref(), Some("secret"));
    }

    #[test]
    fn prompt_eof_stops_asking_and_keeps_the_rest() {
        let mut out = Vec::new();
        let mut key_prompts = 0;
        let mut read_secret = |_: &str| {
            key_prompts += 1;
            Ok("k".to_string())
        };
        let edits = prompt_edits(
            &cfg(""),
            &mut "http://h:1/v1\n".as_bytes(),
            &mut out,
            &mut read_secret,
        )
        .unwrap();
        assert_eq!(edits.base_url.as_deref(), Some("http://h:1/v1"));
        assert_eq!(edits.model, None);
        assert_eq!(edits.api_key, None);
        assert_eq!(key_prompts, 0, "the key prompt must not run after EOF");
    }

    #[test]
    fn prompt_eof_at_the_first_question_asks_nothing_more() {
        let (edits, out) = prompt(&cfg(""), "", "k");
        assert_eq!(edits, LlmEdits::default());
        assert!(!out.contains("模型名稱"), "{out}");
    }

    #[test]
    fn prompt_never_prints_the_key() {
        let mut out = Vec::new();
        let mut asked = Vec::new();
        let mut read_secret = |q: &str| {
            asked.push(q.to_string());
            Ok(String::new())
        };
        prompt_edits(
            &cfg("TOPSECRET"),
            &mut "\n\n".as_bytes(),
            &mut out,
            &mut read_secret,
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(asked[0].contains("已設定"), "{asked:?}");
        assert!(!out.contains("TOPSECRET"), "{out}");
        assert!(!asked[0].contains("TOPSECRET"), "{asked:?}");
    }

    #[test]
    fn prompt_reads_the_key_without_echo() {
        // The key must come from the hidden reader, and the label must say it is hidden.
        let mut out = Vec::new();
        let mut asked = Vec::new();
        let mut read_secret = |q: &str| {
            asked.push(q.to_string());
            Ok("s3cret".to_string())
        };
        let edits =
            prompt_edits(&cfg(""), &mut "\n\n".as_bytes(), &mut out, &mut read_secret).unwrap();
        assert_eq!(edits.api_key.as_deref(), Some("s3cret"));
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains("API key"), "{asked:?}");
        let out = String::from_utf8(out).unwrap();
        assert!(!out.contains("s3cret"), "{out}");
    }

    #[test]
    fn prompt_asks_again_after_a_bad_base_url() {
        let (edits, out) = prompt(&cfg(""), "nope\nhttp://h:1/v1\n\n", "");
        assert_eq!(edits.base_url.as_deref(), Some("http://h:1/v1"));
        assert!(out.contains("http://"), "{out}");
    }

    async fn status_server(status: u16, body: &str) -> wiremock::MockServer {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(status).set_body_string(body))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn connection_errors_never_contain_the_key() {
        let server = status_server(401, "bad key TOPSECRET").await;
        let mut c = cfg("TOPSECRET");
        c.base_url = format!("{}/v1", server.uri());
        let err = check_connection(&c).await.unwrap_err();
        assert!(err.message.contains("401"), "{}", err.message);
        assert!(!err.message.contains("TOPSECRET"), "{}", err.message);
    }

    #[tokio::test]
    async fn a_refused_key_is_flagged_as_an_auth_problem() {
        for status in [401, 403] {
            let server = status_server(status, "no").await;
            let mut c = cfg("k");
            c.base_url = format!("{}/v1", server.uri());
            assert!(check_connection(&c).await.unwrap_err().auth_rejected);
        }
    }

    #[tokio::test]
    async fn a_server_error_or_a_dead_port_is_not_an_auth_problem() {
        let server = status_server(500, "boom").await;
        let mut c = cfg("k");
        c.base_url = format!("{}/v1", server.uri());
        assert!(!check_connection(&c).await.unwrap_err().auth_rejected);
        c.base_url = "http://127.0.0.1:9/v1".to_string();
        assert!(!check_connection(&c).await.unwrap_err().auth_rejected);
    }

    #[test]
    fn ask_hidden_prints_the_question_itself_and_ends_the_line() {
        let mut out = Vec::new();
        let answer = ask_hidden(
            &mut out,
            "API key（輸入時不會顯示）[未設定]: ",
            || Ok("s3cret".to_string()),
        )
        .unwrap();
        assert_eq!(answer, "s3cret");
        // The typed key is not echoed, so the prompt line must be ended by us.
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "API key（輸入時不會顯示）[未設定]: \n"
        );
    }

    #[test]
    fn ask_hidden_treats_the_end_of_input_as_an_empty_answer() {
        let mut out = Vec::new();
        let answer = ask_hidden(&mut out, "q: ", || {
            Err(std::io::ErrorKind::UnexpectedEof.into())
        })
        .unwrap();
        assert_eq!(answer, "");
    }

    #[test]
    fn ask_hidden_passes_other_errors_on() {
        let mut out = Vec::new();
        let err = ask_hidden(&mut out, "q: ", || {
            Err(std::io::ErrorKind::PermissionDenied.into())
        })
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn show_text_masks_key() {
        let p = Path::new("/x/config.toml");
        let set = show_text(&cfg("TOPSECRET"), p);
        assert!(set.contains("api_key: set"), "{set}");
        assert!(!set.contains("TOPSECRET"), "{set}");
        assert!(show_text(&cfg(""), p).contains("api_key: not set"));
        assert!(set.contains("config: /x/config.toml"), "{set}");
    }

    #[test]
    fn write_config_file_creates_the_file_and_leaves_no_temp_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        write_config_file(&p, "a = 1\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a = 1\n");
        let names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["config.toml".to_string()]);
    }

    #[test]
    fn write_config_file_replaces_an_existing_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        std::fs::write(&p, "old = 1\n").unwrap();
        write_config_file(&p, "new = 2\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new = 2\n");
    }

    #[cfg(unix)]
    #[test]
    fn write_config_file_makes_a_private_file() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        write_config_file(&p, "a = 1\n").unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
