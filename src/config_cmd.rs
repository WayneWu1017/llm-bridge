//! `llm-bridge config`: set the server type, address, model and API key for this computer.

use std::io::{BufRead, Write};
use std::path::Path;
use std::time::Duration;

use crate::config::{Config, LlmConfig, config_path};
use crate::config_edit::{LlmEdits, apply_llm_edits, apply_web_key, validate_base_url};
use crate::llm::{LlmClient, LlmError};
use crate::server_kind::ServerKind;

pub struct ConfigArgs {
    pub edits: LlmEdits,
    /// `--exa-key`: the key for the local model's web search; blank clears it.
    pub exa_key: Option<String>,
    pub show: bool,
    /// stdin is a terminal, so questions can be asked.
    pub interactive: bool,
}

/// Ask for the server type, the address and the API key. Enter keeps the current value (for
/// the address of a *new* type: takes that type's usual address); the end of input stops
/// asking and keeps the rest. Returns the edits and whether the input ended.
pub fn prompt_connection(
    current: &LlmConfig,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    read_secret: &mut dyn FnMut(&str) -> std::io::Result<String>,
) -> std::io::Result<(LlmEdits, bool)> {
    let mut edits = LlmEdits::default();

    writeln!(out, "server 類型：")?;
    for (i, kind) in ServerKind::ALL.iter().enumerate() {
        let mark = if *kind == current.server {
            "（目前）"
        } else {
            ""
        };
        writeln!(out, "  {}) {}{mark}", i + 1, kind.as_str())?;
    }
    let question = format!(
        "請輸入編號，Enter 保留目前的類型 [{}]: ",
        current.server.as_str()
    );
    loop {
        match ask(input, out, &question)? {
            Answer::Eof => return Ok((edits, true)),
            Answer::Empty => break,
            Answer::Text(answer) => {
                let picked = answer
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|i| ServerKind::ALL.get(i).copied());
                match picked {
                    Some(kind) => {
                        edits.server = Some(kind);
                        break;
                    }
                    None => writeln!(
                        out,
                        "請輸入 1 到 {} 的編號，或直接按 Enter 保留目前的類型",
                        ServerKind::ALL.len()
                    )?,
                }
            }
        }
    }
    let kind = edits.server.unwrap_or(current.server);
    let changed = kind != current.server;
    if edits.server.is_some()
        && matches!(
            kind,
            ServerKind::Basalt | ServerKind::Llamacpp | ServerKind::Vllm | ServerKind::Lmstudio
        )
    {
        writeln!(out, "注意：{}", kind.caps().note)?;
    }

    // A new type brings its own usual address; the current one only stays for the same type.
    let default_url: Option<&str> = if changed {
        kind.caps().default_base_url
    } else {
        Some(current.base_url.as_str())
    };
    let question = match default_url {
        Some(url) => format!("位址 base_url [{url}]: "),
        None => format!("位址 base_url（{} 沒有預設位址，必須填）: ", kind.as_str()),
    };
    loop {
        match ask(input, out, &question)? {
            Answer::Eof => return Ok((edits, true)),
            Answer::Empty => match default_url {
                Some(url) => {
                    if changed {
                        edits.base_url = Some(url.to_string());
                    }
                    break;
                }
                None => writeln!(out, "{} 沒有預設位址，必須填一個 base_url", kind.as_str())?,
            },
            Answer::Text(answer) => match validate_base_url(&answer) {
                Ok(url) => {
                    edits.base_url = Some(url);
                    break;
                }
                Err(e) => writeln!(
                    out,
                    "{e}；請重新輸入{}",
                    if default_url.is_some() {
                        "，或直接按 Enter 使用括號裡的值"
                    } else {
                        ""
                    }
                )?,
            },
        }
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
    Ok((edits, false))
}

/// At most this many model names are listed as a hint.
const MAX_MODELS_SHOWN: usize = 20;

/// The model names, comma separated; past `MAX_MODELS_SHOWN` only the first ones and the total.
fn capped_names(models: &[String]) -> String {
    let shown = models
        .iter()
        .take(MAX_MODELS_SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if models.len() > MAX_MODELS_SHOWN {
        format!(
            "{shown}…（共 {} 個，只列前 {MAX_MODELS_SHOWN} 個）",
            models.len()
        )
    } else {
        shown
    }
}

/// Ask for the model. `models` is what the server's `/models` listed (None: could not be
/// asked). `type_changed` turns on the warning for a current model the server does not
/// list. Enter and the end of input keep the current model (`None`).
pub fn prompt_model(
    current_model: &str,
    models: Option<&[String]>,
    type_changed: bool,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> std::io::Result<Option<String>> {
    if let Some(models) = models.filter(|m| !m.is_empty()) {
        writeln!(out, "server 上的模型: {}", capped_names(models))?;
        if type_changed && !models.iter().any(|m| m == current_model) {
            writeln!(
                out,
                "警告：目前的 model {current_model} 不在這個 server 的模型清單裡，請確認名稱"
            )?;
        }
    }
    Ok(
        match ask(input, out, &format!("模型名稱 model [{current_model}]: "))? {
            Answer::Eof | Answer::Empty => None,
            Answer::Text(model) => Some(model),
        },
    )
}

/// `current` with the edits applied, for asking the server before anything is saved.
fn merged_config(current: &LlmConfig, edits: &LlmEdits) -> LlmConfig {
    let mut merged = current.clone();
    if let Some(kind) = edits.server {
        merged.server = kind;
    }
    if let Some(url) = &edits.base_url {
        merged.base_url = url.clone();
    }
    if let Some(model) = &edits.model {
        merged.model = model.clone();
    }
    if let Some(key) = &edits.api_key {
        merged.api_key = key.clone();
    }
    merged
}

/// The interactive questions: type, address, key, then (after asking the server which
/// models it has) the model.
async fn interactive_edits(
    current: &LlmConfig,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> std::io::Result<LlmEdits> {
    let (mut edits, ended) = prompt_connection(current, input, out, &mut hidden_prompt)?;
    if ended {
        return Ok(edits);
    }
    writeln!(out, "向 server 查詢模型清單…")?;
    let models = check_connection(&merged_config(current, &edits)).await.ok();
    let type_changed = edits.server.is_some_and(|kind| kind != current.server);
    edits.model = prompt_model(&current.model, models.as_deref(), type_changed, input, out)?;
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
                "server 類型改成 {}：base_url 重設為 {url}（要用別的位址，重跑 llm-bridge config 輸入，或加 --base-url）",
                kind.as_str()
            )))
        }
        None => Err(format!(
            "server 類型 {} 沒有預設位址：請給 base_url（互動模式輸入，或加 --base-url）",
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
  llm-bridge config                      在終端機裡依序問 server 類型、base_url、api key、model
  llm-bridge config --server <strata|basalt|ollama|llamacpp|lmstudio|vllm|other> --base-url <URL> --model <NAME> --api-key <KEY>
                                         直接寫入給的值（可以只給其中幾個）
  llm-bridge config --exa-key <KEY>      設定地端上網搜尋用的 Exa 金鑰（\"\" 清除）
  llm-bridge config --show               顯示目前生效的設定";

/// The config as it reads with its `[llm].server` key left out and `kind` standing in for
/// it, when that key was the only thing wrong with the file. The old type is unknown, so
/// the new one counts as unchanged and no address gets reset.
fn config_without_server(path: &Path, kind: ServerKind) -> Option<Config> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut doc: toml_edit::DocumentMut = text.trim_start_matches('\u{feff}').parse().ok()?;
    doc.get_mut("llm")?.as_table_like_mut()?.remove("server")?;
    let mut config: Config = toml::from_str(&doc.to_string()).ok()?;
    config.llm.server = kind;
    Some(config)
}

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
            // `--server <type>` is the one edit that fixes a bad `server` value.
            let repaired = args
                .edits
                .server
                .filter(|_| !args.show)
                .and_then(|kind| config_without_server(&path, kind));
            match repaired {
                Some(c) => {
                    eprintln!("llm-bridge config: {e}\n（會用 --server 給的值取代）");
                    c
                }
                None => {
                    eprintln!("llm-bridge config: {e}");
                    return Ok(1);
                }
            }
        }
    };
    if args.show {
        writeln!(out, "{}", show_text(&current.llm, &path))?;
        let key = if current.web.exa_api_key.is_empty() {
            "not set"
        } else {
            "set"
        };
        writeln!(out, "exa_api_key: {key}")?;
        return Ok(0);
    }
    let web_only = args.edits.is_empty() && args.exa_key.is_some();
    let mut edits = if !args.edits.is_empty() || web_only {
        args.edits
    } else if args.interactive {
        interactive_edits(&current.llm, input, out).await?
    } else {
        eprintln!("{USAGE}");
        return Ok(1);
    };
    if edits.is_empty() && !web_only {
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
    let edited = if web_only {
        Ok(existing.clone().unwrap_or_default())
    } else {
        apply_llm_edits(existing.as_deref(), &edits)
    };
    let edited = edited.and_then(|text| match &args.exa_key {
        Some(key) => apply_web_key(Some(&text), key),
        None => Ok(text),
    });
    let updated = match edited {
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
    // The model server's settings did not change: nothing to check.
    if web_only {
        return Ok(0);
    }

    // Check with the values as they are now in the file.
    let saved = Config::load_from(&path)?;
    match check_connection(&saved.llm).await {
        Ok(models) => writeln!(out, "reachable: yes\nmodels: {}", capped_names(&models))?,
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

    /// `typed` answers the server-type and base_url questions; `secret` is what the hidden
    /// key prompt returns.
    fn prompt(current: &LlmConfig, typed: &str, secret: &str) -> (LlmEdits, bool, String) {
        let mut out = Vec::new();
        let mut read_secret = |_: &str| Ok(secret.to_string());
        let (edits, ended) =
            prompt_connection(current, &mut typed.as_bytes(), &mut out, &mut read_secret).unwrap();
        (edits, ended, String::from_utf8(out).unwrap())
    }

    #[test]
    fn prompt_enter_keeps_everything() {
        let (edits, ended, _) = prompt(&cfg(""), "\n\n", "");
        assert_eq!(edits, LlmEdits::default());
        assert!(!ended);
    }

    #[test]
    fn prompt_takes_typed_values_trimmed() {
        let (edits, _, _) = prompt(&cfg(""), "1\n  http://h:1/v1 \n", " secret ");
        assert_eq!(edits.server, Some(ServerKind::Strata));
        assert_eq!(edits.base_url.as_deref(), Some("http://h:1/v1"));
        assert_eq!(edits.api_key.as_deref(), Some("secret"));
    }

    #[test]
    fn picking_a_type_sets_it_and_defaults_the_address() {
        let (edits, _, out) = prompt(&cfg(""), "3\n\n", "");
        assert_eq!(edits.server, Some(ServerKind::Ollama));
        assert_eq!(edits.base_url.as_deref(), Some("http://127.0.0.1:11434/v1"));
        assert!(out.contains("[http://127.0.0.1:11434/v1]"), "{out}");
    }

    #[test]
    fn picking_the_current_type_keeps_the_address() {
        let (edits, _, _) = prompt(&cfg(""), "1\n\n", "");
        assert_eq!(edits.server, Some(ServerKind::Strata));
        assert_eq!(edits.base_url, None);
    }

    #[test]
    fn typed_address_beats_the_type_default() {
        let (edits, _, _) = prompt(&cfg(""), "3\nhttp://h:1/v1\n", "");
        assert_eq!(edits.server, Some(ServerKind::Ollama));
        assert_eq!(edits.base_url.as_deref(), Some("http://h:1/v1"));
    }

    #[test]
    fn other_needs_an_address() {
        let (edits, _, out) = prompt(&cfg(""), "7\n\nhttp://h:1/v1\n", "");
        assert_eq!(edits.server, Some(ServerKind::Other));
        assert_eq!(edits.base_url.as_deref(), Some("http://h:1/v1"));
        assert!(out.contains("必須"), "{out}");
    }

    #[test]
    fn bad_menu_answer_asks_again() {
        let (edits, _, out) = prompt(&cfg(""), "9\nabc\n4\n\n", "");
        assert_eq!(edits.server, Some(ServerKind::Llamacpp));
        assert!(out.contains("編號"), "{out}");
    }

    #[test]
    fn startup_notes_are_printed_for_four_types() {
        let (_, _, out) = prompt(&cfg(""), "4\n\n", "");
        assert!(out.contains("--jinja"), "{out}");
        let (_, _, out) = prompt(&cfg(""), "5\n\n", "");
        assert!(out.contains("0.3.6"), "{out}");
        let (_, _, out) = prompt(&cfg(""), "6\n\n", "");
        assert!(out.contains("tool calling"), "{out}");
        let (_, _, out) = prompt(&cfg(""), "2\n\n", "");
        assert!(out.contains("basalt_config.json"), "{out}");
        for pick in ["1", "3"] {
            let (_, _, out) = prompt(&cfg(""), &format!("{pick}\n\n"), "");
            assert!(!out.contains("--jinja"), "{out}");
            assert!(!out.contains("basalt_config.json"), "{out}");
        }
    }

    #[test]
    fn menu_lists_basalt_second() {
        let (_, _, out) = prompt(&cfg(""), "\n\n", "");
        assert!(out.contains("2) basalt"), "{out}");
    }

    #[test]
    fn choosing_basalt_resets_base_url() {
        let (edits, _, out) = prompt(&cfg(""), "2\n\n", "");
        assert_eq!(edits.server, Some(ServerKind::Basalt));
        assert_eq!(edits.base_url.as_deref(), Some("http://127.0.0.1:8080/v1"));
        assert!(out.contains("[http://127.0.0.1:8080/v1]"), "{out}");
    }

    #[test]
    fn prompt_eof_at_the_address_skips_the_key_prompt() {
        let mut out = Vec::new();
        let mut key_prompts = 0;
        let mut read_secret = |_: &str| {
            key_prompts += 1;
            Ok("k".to_string())
        };
        let (edits, ended) = prompt_connection(
            &cfg(""),
            &mut "3
"
            .as_bytes(),
            &mut out,
            &mut read_secret,
        )
        .unwrap();
        assert!(ended);
        assert_eq!(edits.server, Some(ServerKind::Ollama));
        assert_eq!(edits.base_url, None);
        assert_eq!(edits.api_key, None);
        assert_eq!(key_prompts, 0, "the key prompt must not run after EOF");
    }

    #[test]
    fn prompt_eof_at_the_first_question_asks_nothing_more() {
        let (edits, ended, out) = prompt(&cfg(""), "", "k");
        assert_eq!(edits, LlmEdits::default());
        assert!(ended);
        assert!(!out.contains("base_url"), "{out}");
    }

    #[test]
    fn prompt_never_prints_the_key() {
        let mut out = Vec::new();
        let mut asked = Vec::new();
        let mut read_secret = |q: &str| {
            asked.push(q.to_string());
            Ok(String::new())
        };
        prompt_connection(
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
        let (edits, _) =
            prompt_connection(&cfg(""), &mut "\n\n".as_bytes(), &mut out, &mut read_secret)
                .unwrap();
        assert_eq!(edits.api_key.as_deref(), Some("s3cret"));
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains("API key"), "{asked:?}");
        let out = String::from_utf8(out).unwrap();
        assert!(!out.contains("s3cret"), "{out}");
    }

    #[test]
    fn prompt_asks_again_after_a_bad_base_url() {
        let (edits, _, out) = prompt(&cfg(""), "\nnope\nhttp://h:1/v1\n", "");
        assert_eq!(edits.base_url.as_deref(), Some("http://h:1/v1"));
        assert!(out.contains("http://"), "{out}");
    }

    fn model_prompt(
        current: &str,
        models: Option<&[String]>,
        type_changed: bool,
        typed: &str,
    ) -> (Option<String>, String) {
        let mut out = Vec::new();
        let answer = prompt_model(
            current,
            models,
            type_changed,
            &mut typed.as_bytes(),
            &mut out,
        )
        .unwrap();
        (answer, String::from_utf8(out).unwrap())
    }

    #[test]
    fn capped_names_lists_everything_when_short() {
        assert_eq!(capped_names(&names(2)), "model-00, model-01");
    }

    #[test]
    fn capped_names_stops_at_twenty_and_says_how_many() {
        let out = capped_names(&names(25));
        assert!(
            out.contains("model-19") && !out.contains("model-20"),
            "{out}"
        );
        assert!(out.contains("25"), "{out}");
    }

    fn names(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("model-{i:02}")).collect()
    }

    #[test]
    fn model_hint_lists_names_and_caps_at_twenty() {
        let all = names(25);
        let (_, out) = model_prompt("iq3_s", Some(&all), false, "\n");
        assert!(out.contains("model-19"), "{out}");
        assert!(!out.contains("model-20"), "{out}");
        assert!(out.contains("25"), "{out}");
    }

    #[test]
    fn model_hint_is_skipped_when_unknown() {
        let (answer, out) = model_prompt("iq3_s", None, true, "m\n");
        assert_eq!(answer.as_deref(), Some("m"));
        assert!(!out.contains("server 上的模型"), "{out}");
        assert!(!out.contains("警告"), "{out}");
        assert_eq!(model_prompt("iq3_s", None, false, "\n").0, None);
    }

    #[test]
    fn model_warning_only_when_type_changed_and_missing() {
        let others = names(3);
        let (_, out) = model_prompt("iq3_s", Some(&others), true, "\n");
        assert!(out.contains("警告"), "{out}");
        let (_, out) = model_prompt("iq3_s", Some(&others), false, "\n");
        assert!(!out.contains("警告"), "{out}");
        let has = vec!["iq3_s".to_string()];
        let (_, out) = model_prompt("iq3_s", Some(&has), true, "\n");
        assert!(!out.contains("警告"), "{out}");
    }

    #[test]
    fn merged_config_uses_new_address_and_key() {
        let current = LlmConfig {
            base_url: "http://old/v1".into(),
            api_key: "old".into(),
            ..LlmConfig::default()
        };
        let edits = LlmEdits {
            base_url: Some("http://new/v1".into()),
            api_key: Some("new".into()),
            server: Some(ServerKind::Ollama),
            ..LlmEdits::default()
        };
        let m = merged_config(&current, &edits);
        assert_eq!(m.base_url, "http://new/v1");
        assert_eq!(m.api_key, "new");
        assert_eq!(m.server, ServerKind::Ollama);
        assert_eq!(
            merged_config(&current, &LlmEdits::default()).base_url,
            "http://old/v1"
        );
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
