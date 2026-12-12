//! Pure editor for the `[llm]` keys `llm-bridge config` manages. Comments, other sections
//! and the file's line endings are kept.

use toml_edit::{DocumentMut, Item, Table, TableLike};

use crate::init::edit_toml::{keep_eol, parse};
use crate::server_kind::ServerKind;

/// The values to write; `None` leaves a key as it is.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct LlmEdits {
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub server: Option<ServerKind>,
}

impl LlmEdits {
    pub fn is_empty(&self) -> bool {
        self.base_url.is_none()
            && self.model.is_none()
            && self.api_key.is_none()
            && self.server.is_none()
    }
}

/// Trimmed `base_url`: `http://` or `https://`, followed by a valid host.
pub fn validate_base_url(s: &str) -> Result<String, String> {
    let url = s.trim();
    let lower = url.to_ascii_lowercase();
    let valid = (lower.starts_with("http://") || lower.starts_with("https://"))
        && reqwest::Url::parse(url).is_ok_and(|u| u.host_str().is_some_and(|h| !h.is_empty()));
    if valid {
        Ok(url.to_string())
    } else {
        Err(format!(
            "base_url must be an http:// or https:// address with a host (got {url:?})"
        ))
    }
}

/// Write the `Some` values into `[llm]`; nothing is written when any value is invalid.
/// Values are trimmed; a blank model is refused (a blank API key clears it).
pub fn apply_llm_edits(existing: Option<&str>, edits: &LlmEdits) -> Result<String, String> {
    let base_url = edits
        .base_url
        .as_deref()
        .map(validate_base_url)
        .transpose()?;
    let model = edits.model.as_deref().map(str::trim);
    if model == Some("") {
        return Err("model must not be empty".to_string());
    }
    let api_key = edits.api_key.as_deref().map(str::trim);

    // A UTF-8 BOM (some Windows editors add one) is set aside and put back afterwards.
    let original = existing.unwrap_or("");
    let (bom, body) = match original.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", original),
    };
    let mut doc: DocumentMut = parse(body)?;
    let table = doc
        .entry("llm")
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or("\"llm\" is not a table")?;
    if let Some(v) = &base_url {
        set_str(table, "base_url", v);
    }
    if let Some(v) = model {
        set_str(table, "model", v);
    }
    if let Some(v) = api_key {
        set_str(table, "api_key", v);
    }
    if let Some(kind) = edits.server {
        set_str(table, "server", kind.as_str());
    }
    Ok(format!("{bom}{}", keep_eol(body, doc.to_string())))
}

/// Write `[web] exa_api_key` (trimmed; blank clears it), leaving the rest as it is.
pub fn apply_web_key(existing: Option<&str>, key: &str) -> Result<String, String> {
    let original = existing.unwrap_or("");
    let (bom, body) = match original.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", original),
    };
    let mut doc: DocumentMut = parse(body)?;
    let table = doc
        .entry("web")
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or("\"web\" is not a table")?;
    set_str(table, "exa_api_key", key.trim());
    Ok(format!("{bom}{}", keep_eol(body, doc.to_string())))
}

/// Set a string key; an existing value keeps its surrounding whitespace and comment.
fn set_str(table: &mut dyn TableLike, key: &str, text: &str) {
    let mut new = toml_edit::Value::from(text);
    if let Some(Item::Value(old)) = table.get(key) {
        *new.decor_mut() = old.decor().clone();
    }
    table.insert(key, Item::Value(new));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edits(base_url: Option<&str>, model: Option<&str>, api_key: Option<&str>) -> LlmEdits {
        LlmEdits {
            base_url: base_url.map(String::from),
            model: model.map(String::from),
            api_key: api_key.map(String::from),
            server: None,
        }
    }

    fn server_edit(kind: ServerKind) -> LlmEdits {
        LlmEdits {
            server: Some(kind),
            ..LlmEdits::default()
        }
    }

    #[test]
    fn web_key_is_written_beside_what_is_there() {
        let old = "# mine\n[llm]\nmodel = \"m\" # keep\n";
        let out = apply_web_key(Some(old), "  k-1 ").unwrap();
        assert!(out.starts_with(old), "{out}");
        assert!(out.contains("[web]\nexa_api_key = \"k-1\""), "{out}");
        let cleared = apply_web_key(Some(&out), "").unwrap();
        assert!(cleared.contains("exa_api_key = \"\""), "{cleared}");
        let crlf = apply_web_key(Some("\u{feff}[llm]\r\nmodel = \"m\"\r\n"), "k").unwrap();
        assert!(crlf.starts_with('\u{feff}'));
        assert!(!crlf.replace("\r\n", "").contains('\n'), "{crlf:?}");
    }

    #[test]
    fn server_is_written() {
        let out = apply_llm_edits(None, &server_edit(ServerKind::Ollama)).unwrap();
        assert_eq!(llm(&out)["server"].as_str(), Some("ollama"));
    }

    #[test]
    fn server_only_edit_is_not_empty() {
        assert!(!server_edit(ServerKind::Vllm).is_empty());
    }

    #[test]
    fn existing_server_line_keeps_its_comment() {
        let existing = "[llm]\nserver = \"strata\" # mine\n";
        let out = apply_llm_edits(Some(existing), &server_edit(ServerKind::Ollama)).unwrap();
        assert!(out.contains("server = \"ollama\" # mine"), "{out}");
    }

    #[test]
    fn crlf_and_bom_file_keeps_format_with_server() {
        let existing = "\u{feff}[llm]\r\nmodel = \"x\"\r\n";
        let out = apply_llm_edits(Some(existing), &server_edit(ServerKind::Llamacpp)).unwrap();
        assert!(out.starts_with('\u{feff}'), "{out:?}");
        assert_eq!(out.matches('\u{feff}').count(), 1);
        assert!(!out.replace("\r\n", "").contains('\n'), "{out:?}");
        assert!(out.contains("server = \"llamacpp\""), "{out:?}");
    }

    fn llm(text: &str) -> toml_edit::Table {
        let doc: DocumentMut = text.parse().unwrap();
        doc["llm"].as_table().unwrap().clone()
    }

    #[test]
    fn creates_file_content_when_missing() {
        let out =
            apply_llm_edits(None, &edits(Some("http://10.0.0.5:47831/v1"), None, None)).unwrap();
        let t = llm(&out);
        assert_eq!(t["base_url"].as_str(), Some("http://10.0.0.5:47831/v1"));
        assert!(t.get("model").is_none());
        assert!(t.get("api_key").is_none());
        assert!(!out.starts_with('\n'), "{out:?}");
    }

    #[test]
    fn keeps_comments_and_other_sections() {
        let existing = "# mine\n[llm]\nmodel = \"x\" # keep\n[limits]\nmax_tool_calls = 12\n";
        let out = apply_llm_edits(Some(existing), &edits(Some("http://h/v1"), None, None)).unwrap();
        assert!(out.contains("# mine"), "{out}");
        assert!(out.contains("# keep"), "{out}");
        assert!(out.contains("max_tool_calls = 12"), "{out}");
        assert_eq!(llm(&out)["model"].as_str(), Some("x"));
        assert_eq!(llm(&out)["base_url"].as_str(), Some("http://h/v1"));
    }

    #[test]
    fn adds_llm_section_when_absent() {
        let existing = "[limits]\nmax_tool_calls = 12\n";
        let out = apply_llm_edits(Some(existing), &edits(None, Some("m"), None)).unwrap();
        assert_eq!(llm(&out)["model"].as_str(), Some("m"));
        assert!(out.contains("max_tool_calls = 12"), "{out}");
    }

    #[test]
    fn crlf_file_stays_crlf() {
        let existing = "# mine\r\n[llm]\r\nmodel = \"x\"\r\n";
        let out = apply_llm_edits(Some(existing), &edits(Some("http://h/v1"), None, None)).unwrap();
        assert!(!out.replace("\r\n", "").contains('\n'), "{out:?}");
        assert!(out.contains("# mine"));
    }

    #[test]
    fn llm_not_a_table_is_an_error() {
        let err = apply_llm_edits(Some("llm = 3\n"), &edits(None, Some("m"), None)).unwrap_err();
        assert!(err.contains("llm"), "{err}");
    }

    #[test]
    fn inline_table_llm_gets_the_key() {
        let existing = "llm = { model = \"x\" }
";
        let out = apply_llm_edits(Some(existing), &edits(Some("http://h/v1"), None, None)).unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(doc["llm"]["base_url"].as_str(), Some("http://h/v1"));
        assert_eq!(doc["llm"]["model"].as_str(), Some("x"));
    }

    #[test]
    fn array_of_tables_llm_is_an_error() {
        let err = apply_llm_edits(
            Some(
                "[[llm]]
model = \"x\"
",
            ),
            &edits(None, Some("m"), None),
        )
        .unwrap_err();
        assert!(err.contains("llm"), "{err}");
    }

    #[test]
    fn invalid_toml_is_an_error() {
        assert!(apply_llm_edits(Some("[llm\n"), &edits(None, Some("m"), None)).is_err());
    }

    #[test]
    fn empty_api_key_clears() {
        let existing = "[llm]\napi_key = \"abc\"\n";
        let out = apply_llm_edits(Some(existing), &edits(None, None, Some(""))).unwrap();
        assert_eq!(llm(&out)["api_key"].as_str(), Some(""));
    }

    #[test]
    fn none_fields_are_untouched() {
        let existing = "# c\n[llm]\nmodel = \"x\"\n";
        let out = apply_llm_edits(Some(existing), &LlmEdits::default()).unwrap();
        assert_eq!(out, existing);
    }

    #[test]
    fn base_url_is_trimmed() {
        assert_eq!(
            validate_base_url("  http://a/v1 \n"),
            Ok("http://a/v1".to_string())
        );
    }

    #[test]
    fn base_url_needs_scheme() {
        assert!(validate_base_url("10.0.0.5:47831").is_err());
        assert!(validate_base_url("HTTPS://a/v1").is_ok());
    }

    #[test]
    fn bad_base_url_writes_nothing() {
        assert!(apply_llm_edits(None, &edits(Some("nope"), None, None)).is_err());
    }

    #[test]
    fn changed_key_keeps_its_trailing_comment() {
        let existing = "[llm]
model = \"x\" # keep me
";
        let out = apply_llm_edits(Some(existing), &edits(None, Some("y"), None)).unwrap();
        assert!(out.contains("model = \"y\" # keep me"), "{out}");
    }

    #[test]
    fn url_without_a_host_is_rejected() {
        assert!(validate_base_url("http://").is_err());
        assert!(validate_base_url("http:// h/v1").is_err());
        assert!(validate_base_url("http://h:1/v1").is_ok());
    }

    #[test]
    fn model_and_key_are_trimmed() {
        let out = apply_llm_edits(None, &edits(None, Some("  m  "), Some(" k \t"))).unwrap();
        assert_eq!(llm(&out)["model"].as_str(), Some("m"));
        assert_eq!(llm(&out)["api_key"].as_str(), Some("k"));
    }

    #[test]
    fn empty_model_is_an_error_and_writes_nothing() {
        assert!(apply_llm_edits(None, &edits(None, Some("   "), None)).is_err());
    }

    #[test]
    fn utf8_bom_is_kept() {
        let existing = "\u{feff}# mine\n[llm]\nmodel = \"x\"\n";
        let out = apply_llm_edits(Some(existing), &edits(None, Some("y"), None)).unwrap();
        assert!(out.starts_with('\u{feff}'), "{out:?}");
        assert!(out.contains("# mine"), "{out:?}");
        assert_eq!(out.matches('\u{feff}').count(), 1);
    }

    #[test]
    fn is_empty_only_when_all_none() {
        assert!(LlmEdits::default().is_empty());
        assert!(!edits(None, None, Some("")).is_empty());
    }
}
