//! Pure editors for the TOML files `init` manages. Formatting and comments are kept.

use toml_edit::{DocumentMut, Item, Table, value};

use super::edit_json::SERVER;

const HEADER: &str = "# llm-bridge project settings\n";

/// Ensure `.codex/config.toml` has `[mcp_servers.llm-bridge]`.
pub fn codex_add(existing: Option<&str>) -> Result<String, String> {
    let mut doc = parse(existing.unwrap_or(""))?;
    let servers = doc
        .entry("mcp_servers")
        .or_insert_with(|| {
            let mut t = Table::new();
            t.set_implicit(true);
            Item::Table(t)
        })
        .as_table_mut()
        .ok_or("\"mcp_servers\" is not a table")?;
    let ours = servers
        .entry(SERVER)
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_mut()
        .ok_or("\"mcp_servers.llm-bridge\" is not a table")?;
    // A command the user set (e.g. an absolute path) is kept.
    if !ours.contains_key("command") {
        ours.insert("command", value(SERVER));
    }
    if !ours.contains_key("tool_timeout_sec") {
        ours.insert("tool_timeout_sec", value(120));
    }
    // Like Claude Code's allow rule: without it `codex exec` refuses our tools.
    if !ours.contains_key("default_tools_approval_mode") {
        ours.insert("default_tools_approval_mode", value("approve"));
    }
    Ok(keep_eol(existing.unwrap_or(""), doc.to_string()))
}

/// Remove our table. `None` means the file would be empty: delete it.
pub fn codex_remove(existing: &str) -> Result<Option<String>, String> {
    let mut doc = parse(existing)?;
    if let Some(servers) = doc.get_mut("mcp_servers").and_then(|i| i.as_table_mut()) {
        servers.remove(SERVER);
        if servers.is_empty() {
            doc.remove("mcp_servers");
        }
    }
    let out = keep_eol(existing, doc.to_string());
    Ok((!out.trim().is_empty()).then_some(out))
}

/// `.llm-bridge.toml`: create when missing; touch an existing file only with `force`.
/// `None` means leave the file as it is.
pub fn bridge_toml(
    existing: Option<&str>,
    verify: Option<&str>,
    force: bool,
) -> Result<Option<String>, String> {
    match existing {
        None => {
            let mut doc = DocumentMut::new();
            if let Some(v) = verify {
                doc.insert("verify", value(v));
            }
            Ok(Some(format!("{HEADER}{doc}")))
        }
        Some(text) => {
            let mut doc = parse(text)?;
            match verify {
                Some(v) if force => {
                    if doc.get("verify").and_then(|i| i.as_str()) == Some(v) {
                        return Ok(None);
                    }
                    doc.insert("verify", value(v));
                    Ok(Some(keep_eol(text, doc.to_string())))
                }
                _ => Ok(None),
            }
        }
    }
}

/// True when `text` is exactly what `init` would have created (so `uninit` may delete it).
pub fn bridge_toml_is_generated(text: &str) -> bool {
    let verify = parse(text)
        .ok()
        .and_then(|d| d.get("verify").and_then(|v| v.as_str()).map(String::from));
    bridge_toml(None, verify.as_deref(), false)
        .ok()
        .flatten()
        .is_some_and(|generated| generated == text)
}

/// toml_edit writes LF for what it adds; a CRLF file stays CRLF.
fn keep_eol(original: &str, out: String) -> String {
    if original.contains("\r\n") {
        out.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        out
    }
}

fn parse(text: &str) -> Result<DocumentMut, String> {
    text.parse::<DocumentMut>()
        .map_err(|e| format!("not valid TOML: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(doc: &'a DocumentMut, path: &[&str]) -> &'a Item {
        let mut item = doc.as_item();
        for p in path {
            item = &item[*p];
        }
        item
    }

    #[test]
    fn codex_add_from_nothing() {
        let out = codex_add(None).unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(
            get(&doc, &["mcp_servers", "llm-bridge", "command"]).as_str(),
            Some("llm-bridge")
        );
        assert_eq!(
            get(&doc, &["mcp_servers", "llm-bridge", "tool_timeout_sec"]).as_integer(),
            Some(120)
        );
        assert!(
            !out.contains("[mcp_servers]\n"),
            "parent table stays implicit: {out}"
        );
    }

    const ORIG: &str = "# my settings\nmodel = \"o5\"\n\n[mcp_servers.other]\ncommand = \"x\"\n";

    #[test]
    fn codex_add_preserves_comments_and_other_tables() {
        let out = codex_add(Some(ORIG)).unwrap();
        assert!(out.starts_with("# my settings\nmodel = \"o5\"\n"), "{out}");
        assert!(
            out.contains("[mcp_servers.other]\ncommand = \"x\"\n"),
            "{out}"
        );
        assert!(out.contains("[mcp_servers.llm-bridge]"), "{out}");
    }

    #[test]
    fn codex_add_keeps_user_timeout() {
        let out = codex_add(Some(
            "[mcp_servers.llm-bridge]\ncommand = \"llm-bridge\"\ntool_timeout_sec = 300\n",
        ))
        .unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(
            get(&doc, &["mcp_servers", "llm-bridge", "tool_timeout_sec"]).as_integer(),
            Some(300)
        );
    }

    #[test]
    fn codex_add_is_idempotent() {
        let once = codex_add(Some(ORIG)).unwrap();
        assert_eq!(codex_add(Some(&once)).unwrap(), once);
    }

    #[test]
    fn codex_remove_restores_original() {
        let added = codex_add(Some(ORIG)).unwrap();
        assert_eq!(codex_remove(&added).unwrap().as_deref(), Some(ORIG));
    }

    #[test]
    fn codex_remove_only_ours_is_none() {
        assert_eq!(codex_remove(&codex_add(None).unwrap()).unwrap(), None);
    }

    #[test]
    fn codex_crlf_is_preserved_and_restored() {
        let orig = "# c\r\nmodel = \"x\"\r\n";
        let added = codex_add(Some(orig)).unwrap();
        assert_eq!(
            added.matches('\n').count(),
            added.matches("\r\n").count(),
            "{added:?}"
        );
        assert_eq!(codex_remove(&added).unwrap().as_deref(), Some(orig));
    }

    #[test]
    fn codex_add_keeps_user_command() {
        let out = codex_add(Some(
            "[mcp_servers.llm-bridge]\ncommand = \"/opt/bin/llm-bridge\"\n",
        ))
        .unwrap();
        assert!(out.contains("/opt/bin/llm-bridge"), "{out}");
    }

    #[test]
    fn codex_bad_toml_is_error() {
        assert!(
            codex_add(Some("[[["))
                .unwrap_err()
                .contains("not valid TOML")
        );
    }

    #[test]
    fn bridge_toml_creates_with_verify() {
        let out = bridge_toml(None, Some("cargo test"), false)
            .unwrap()
            .unwrap();
        assert!(out.starts_with(HEADER));
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(doc["verify"].as_str(), Some("cargo test"));
    }

    #[test]
    fn bridge_toml_creates_without_verify() {
        let out = bridge_toml(None, None, false).unwrap().unwrap();
        assert!(!out.contains("verify ="));
        assert!(out.parse::<DocumentMut>().is_ok());
    }

    #[test]
    fn bridge_toml_keeps_existing_without_force() {
        assert_eq!(
            bridge_toml(Some("verify = \"a\"\n"), Some("b"), false).unwrap(),
            None
        );
    }

    #[test]
    fn bridge_toml_force_updates_verify_only() {
        let out = bridge_toml(Some("verify = \"a\"\nother = 1\n"), Some("b"), true)
            .unwrap()
            .unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(doc["verify"].as_str(), Some("b"));
        assert_eq!(doc["other"].as_integer(), Some(1));
    }

    #[test]
    fn bridge_toml_with_env_is_not_generated() {
        assert!(!bridge_toml_is_generated(
            "verify = \"x\"\n\n[env]\nA = \"1\"\n"
        ));
    }

    #[test]
    fn codex_add_preapproves_our_tools() {
        let out = codex_add(None).unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(
            get(
                &doc,
                &["mcp_servers", "llm-bridge", "default_tools_approval_mode"]
            )
            .as_str(),
            Some("approve")
        );
    }

    #[test]
    fn codex_add_keeps_user_approval_mode() {
        let orig = "[mcp_servers.llm-bridge]\ncommand = \"llm-bridge\"\ndefault_tools_approval_mode = \"prompt\"\n";
        let out = codex_add(Some(orig)).unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(
            get(
                &doc,
                &["mcp_servers", "llm-bridge", "default_tools_approval_mode"]
            )
            .as_str(),
            Some("prompt")
        );
    }
}
