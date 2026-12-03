//! `llm-bridge config`: set the Strata address, model and API key for this computer.

use std::io::{BufRead, Write};
use std::path::Path;
use std::time::Duration;

use crate::config::{Config, LlmConfig, config_path};
use crate::config_edit::{LlmEdits, apply_llm_edits, validate_base_url};
use crate::llm::LlmClient;

pub struct ConfigArgs {
    pub edits: LlmEdits,
    pub show: bool,
    /// stdin is a terminal, so questions can be asked.
    pub interactive: bool,
}

/// Ask for the three values. Enter (or the end of input) keeps the current value.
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
    while let Some(answer) = ask(input, out, &question)? {
        match validate_base_url(&answer) {
            Ok(url) => {
                edits.base_url = Some(url);
                break;
            }
            Err(e) => writeln!(out, "{e}；請重新輸入，或直接按 Enter 保留目前的值")?,
        }
    }
    edits.model = ask(input, out, &format!("模型名稱 model [{}]: ", current.model))?;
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

/// One prompt: `None` for an empty answer or the end of input, else the trimmed answer.
fn ask(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    question: &str,
) -> std::io::Result<Option<String>> {
    write!(out, "{question}")?;
    out.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let answer = line.trim();
    Ok((!answer.is_empty()).then(|| answer.to_string()))
}

pub fn show_text(cfg: &LlmConfig, path: &Path) -> String {
    format!(
        "config: {}\nbase_url: {}\nmodel: {}\napi_key: {}",
        path.display(),
        cfg.base_url,
        cfg.model,
        if cfg.api_key.is_empty() {
            "not set"
        } else {
            "set"
        }
    )
}

const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// Ask the server for its model list. The error text never contains the API key.
pub async fn check_connection(cfg: &LlmConfig) -> Result<Vec<String>, String> {
    let client = LlmClient::new(cfg, CHECK_TIMEOUT);
    let result = tokio::time::timeout(CHECK_TIMEOUT, client.list_models())
        .await
        .map_err(|_| "timed out after 5s".to_string())?;
    result.map_err(|e| {
        let text = e.to_string();
        if cfg.api_key.is_empty() {
            text
        } else {
            text.replace(&cfg.api_key, "***")
        }
    })
}

/// Read one answer without echoing it; the end of input counts as an empty answer.
fn hidden_prompt(question: &str) -> std::io::Result<String> {
    match rpassword::prompt_password(question) {
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(String::new()),
        other => other,
    }
}

const USAGE: &str = "llm-bridge config: 沒有給任何值，而且這裡不是終端機，沒辦法問問題。
用法：
  llm-bridge config                      在終端機裡依序問 base_url、model、api key
  llm-bridge config --base-url <URL> --model <NAME> --api-key <KEY>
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
    let edits = if !args.edits.is_empty() {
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
    std::fs::write(&path, updated)?;
    writeln!(out, "saved: {}", path.display())?;

    // Check with the values as they are now in the file.
    let saved = Config::load_from(&path)?;
    match check_connection(&saved.llm).await {
        Ok(models) => writeln!(out, "reachable: yes\nmodels: {}", models.join(", "))?,
        Err(why) => writeln!(
            out,
            "reachable: no ({why})\n值已經存檔；server 起來之後可以再跑 llm-bridge config --show 確認。"
        )?,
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
        let (edits, _) = prompt(
            &cfg(""),
            "

",
            "",
        );
        assert_eq!(edits, LlmEdits::default());
    }

    #[test]
    fn prompt_takes_typed_values_trimmed() {
        let (edits, _) = prompt(
            &cfg(""),
            "  http://h:1/v1 
m2
",
            " secret ",
        );
        assert_eq!(edits.base_url.as_deref(), Some("http://h:1/v1"));
        assert_eq!(edits.model.as_deref(), Some("m2"));
        assert_eq!(edits.api_key.as_deref(), Some("secret"));
    }

    #[test]
    fn prompt_eof_keeps_the_rest() {
        let (edits, _) = prompt(
            &cfg(""),
            "http://h:1/v1
",
            "",
        );
        assert_eq!(edits.base_url.as_deref(), Some("http://h:1/v1"));
        assert_eq!(edits.model, None);
        assert_eq!(edits.api_key, None);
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
            &mut "

"
            .as_bytes(),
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
        let edits = prompt_edits(
            &cfg(""),
            &mut "

"
            .as_bytes(),
            &mut out,
            &mut read_secret,
        )
        .unwrap();
        assert_eq!(edits.api_key.as_deref(), Some("s3cret"));
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains("API key"), "{asked:?}");
        let out = String::from_utf8(out).unwrap();
        assert!(!out.contains("s3cret"), "{out}");
    }

    #[test]
    fn prompt_asks_again_after_a_bad_base_url() {
        let (edits, out) = prompt(
            &cfg(""),
            "nope
http://h:1/v1

",
            "",
        );
        assert_eq!(edits.base_url.as_deref(), Some("http://h:1/v1"));
        assert!(out.contains("http://"), "{out}");
    }

    #[tokio::test]
    async fn connection_errors_never_contain_the_key() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401).set_body_string("bad key TOPSECRET"))
            .mount(&server)
            .await;
        let mut c = cfg("TOPSECRET");
        c.base_url = format!("{}/v1", server.uri());
        let err = check_connection(&c).await.unwrap_err();
        assert!(err.contains("401"), "{err}");
        assert!(!err.contains("TOPSECRET"), "{err}");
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
}
