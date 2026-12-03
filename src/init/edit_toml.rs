//! Pure editors for the TOML files `init` manages. Formatting and comments are kept.

use toml_edit::{DocumentMut, Item, Table, value};

use super::edit_json::SERVER;
use super::markdown;

const HEADER: &str = "# llm-bridge project settings\n";

/// Ensure `.codex/config.toml` has `[mcp_servers.llm-bridge]`. With `local`, the delegation
/// guidance also goes into `developer_instructions` (inside the usual markers, after any
/// text the user wrote); without it, a guidance section found there is taken out.
pub fn codex_add(existing: Option<&str>, local: bool) -> Result<String, String> {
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
    if local {
        let current = developer_instructions(&doc)?;
        let text = markdown::upsert_section(current.as_deref())?;
        set_developer_instructions(&mut doc, &text)?;
    } else {
        strip_guidance(&mut doc)?;
    }
    Ok(keep_eol(existing.unwrap_or(""), doc.to_string()))
}

/// The user's `developer_instructions`, `None` when unset.
fn developer_instructions(doc: &DocumentMut) -> Result<Option<String>, String> {
    match doc.get("developer_instructions") {
        None => Ok(None),
        Some(item) => item
            .as_str()
            .map(|s| Some(s.to_string()))
            .ok_or_else(|| "\"developer_instructions\" is not a string".to_string()),
    }
}

/// Store the text as a single-line basic string (line breaks written as `\n`). A multi-line
/// string would sit inside the file's own line endings, and `keep_eol` would rewrite it.
fn set_developer_instructions(doc: &mut DocumentMut, text: &str) -> Result<(), String> {
    // JSON string escapes are valid TOML ones; DEL is the one character TOML refuses raw.
    let escaped = serde_json::to_string(text)
        .map_err(|e| e.to_string())?
        .replace('\u{7f}', "\\u007f");
    let parsed: DocumentMut = format!("v = {escaped}\n")
        .parse()
        .map_err(|e| format!("developer_instructions: {e}"))?;
    // Keep what the user put around the value, such as a trailing comment.
    let decor = doc
        .get("developer_instructions")
        .and_then(|item| item.as_value())
        .map(|v| v.decor().clone());
    let mut item = parsed["v"].clone();
    if let (Some(decor), Some(v)) = (decor, item.as_value_mut()) {
        *v.decor_mut() = decor;
    }
    doc.insert("developer_instructions", item);
    Ok(())
}

/// Take our section out of `developer_instructions`; the key goes when nothing is left.
fn strip_guidance(doc: &mut DocumentMut) -> Result<(), String> {
    // Not ours to judge when it is not even a string: leave it alone.
    let Some(current) = doc
        .get("developer_instructions")
        .and_then(|item| item.as_str())
        .map(String::from)
    else {
        return Ok(());
    };
    if !current.contains(markdown::START) {
        return Ok(());
    }
    match markdown::remove_section(&current)? {
        Some(rest) => set_developer_instructions(doc, &rest)?,
        None => {
            doc.remove("developer_instructions");
        }
    }
    Ok(())
}

/// Remove our table. `None` means the file would be empty: delete it.
pub fn codex_remove(existing: &str) -> Result<Option<String>, String> {
    let mut doc = parse(existing)?;
    strip_guidance(&mut doc)?;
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
pub(crate) fn keep_eol(original: &str, out: String) -> String {
    if original.contains("\r\n") {
        out.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        out
    }
}

pub(crate) fn parse(text: &str) -> Result<DocumentMut, String> {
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
        let out = codex_add(None, false).unwrap();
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
        let out = codex_add(Some(ORIG), false).unwrap();
        assert!(out.starts_with("# my settings\nmodel = \"o5\"\n"), "{out}");
        assert!(
            out.contains("[mcp_servers.other]\ncommand = \"x\"\n"),
            "{out}"
        );
        assert!(out.contains("[mcp_servers.llm-bridge]"), "{out}");
    }

    #[test]
    fn codex_add_keeps_user_timeout() {
        let out = codex_add(
            Some("[mcp_servers.llm-bridge]\ncommand = \"llm-bridge\"\ntool_timeout_sec = 300\n"),
            false,
        )
        .unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(
            get(&doc, &["mcp_servers", "llm-bridge", "tool_timeout_sec"]).as_integer(),
            Some(300)
        );
    }

    #[test]
    fn codex_add_is_idempotent() {
        let once = codex_add(Some(ORIG), false).unwrap();
        assert_eq!(codex_add(Some(&once), false).unwrap(), once);
    }

    #[test]
    fn codex_remove_restores_original() {
        let added = codex_add(Some(ORIG), false).unwrap();
        assert_eq!(codex_remove(&added).unwrap().as_deref(), Some(ORIG));
    }

    #[test]
    fn codex_remove_only_ours_is_none() {
        assert_eq!(
            codex_remove(&codex_add(None, false).unwrap()).unwrap(),
            None
        );
    }

    #[test]
    fn codex_crlf_is_preserved_and_restored() {
        let orig = "# c\r\nmodel = \"x\"\r\n";
        let added = codex_add(Some(orig), false).unwrap();
        assert_eq!(
            added.matches('\n').count(),
            added.matches("\r\n").count(),
            "{added:?}"
        );
        assert_eq!(codex_remove(&added).unwrap().as_deref(), Some(orig));
    }

    #[test]
    fn codex_add_keeps_user_command() {
        let out = codex_add(
            Some("[mcp_servers.llm-bridge]\ncommand = \"/opt/bin/llm-bridge\"\n"),
            false,
        )
        .unwrap();
        assert!(out.contains("/opt/bin/llm-bridge"), "{out}");
    }

    #[test]
    fn codex_bad_toml_is_error() {
        assert!(
            codex_add(Some("[[["), false)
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
        let out = codex_add(None, false).unwrap();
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
        let out = codex_add(Some(orig), false).unwrap();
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

    #[test]
    fn codex_local_adds_developer_instructions() {
        let out = codex_add(None, true).unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        let text = get(&doc, &["developer_instructions"]).as_str().unwrap();
        assert!(text.contains(crate::init::markdown::START));
        assert!(text.contains(&crate::init::markdown::guidance()));
        let shared: DocumentMut = codex_add(None, false).unwrap().parse().unwrap();
        assert!(shared.get("developer_instructions").is_none());
    }

    #[test]
    fn codex_local_keeps_user_text() {
        let orig = "developer_instructions = \"mine\"\n";
        let local = codex_add(Some(orig), true).unwrap();
        let doc: DocumentMut = local.parse().unwrap();
        let text = get(&doc, &["developer_instructions"]).as_str().unwrap();
        assert!(text.starts_with("mine"), "{text:?}");
        assert!(text.contains(crate::init::markdown::START));

        let value_of = |t: &str| {
            let d: DocumentMut = t.parse().unwrap();
            get(&d, &["developer_instructions"])
                .as_str()
                .map(String::from)
        };
        assert_eq!(
            value_of(&codex_add(Some(&local), false).unwrap()).as_deref(),
            Some("mine")
        );
        assert_eq!(
            value_of(&codex_remove(&local).unwrap().unwrap()).as_deref(),
            Some("mine")
        );
    }

    #[test]
    fn codex_local_twice_is_stable() {
        let once = codex_add(Some(ORIG), true).unwrap();
        assert_eq!(codex_add(Some(&once), true).unwrap(), once);
    }

    #[test]
    fn codex_remove_drops_empty_developer_instructions() {
        let local = codex_add(None, true).unwrap();
        assert_eq!(codex_remove(&local).unwrap(), None);
        let shared = codex_add(Some(&local), false).unwrap();
        let doc: DocumentMut = shared.parse().unwrap();
        assert!(doc.get("developer_instructions").is_none());
    }

    #[test]
    fn codex_local_rejects_non_string_developer_instructions() {
        let e = codex_add(Some("developer_instructions = 3\n"), true).unwrap_err();
        assert!(e.contains("developer_instructions"), "{e}");
    }

    #[test]
    fn codex_crlf_local_is_stable_and_has_no_stray_cr() {
        let orig = "# c\r\nmodel = \"x\"\r\n";
        let once = codex_add(Some(orig), true).unwrap();
        assert_eq!(codex_add(Some(&once), true).unwrap(), once);
        // Every line break in the file is CRLF, so none sits inside the guidance string.
        assert_eq!(once.matches('\n').count(), once.matches("\r\n").count());
        let doc: DocumentMut = once.parse().unwrap();
        let text = get(&doc, &["developer_instructions"]).as_str().unwrap();
        assert!(!text.contains('\r'), "{text:?}");
        assert_eq!(codex_remove(&once).unwrap().as_deref(), Some(orig));
    }

    #[test]
    fn codex_local_keeps_the_comment_on_the_users_value() {
        let orig = "developer_instructions = \"mine\"  # note\n";
        let local = codex_add(Some(orig), true).unwrap();
        assert!(local.contains("# note"), "{local}");
        assert_eq!(codex_remove(&local).unwrap().as_deref(), Some(orig));
    }

    #[test]
    fn non_string_developer_instructions_is_left_alone_when_not_local() {
        let orig = "developer_instructions = 3\n";
        let out = codex_add(Some(orig), false).unwrap();
        assert!(out.contains("developer_instructions = 3"), "{out}");
        assert_eq!(codex_remove(orig).unwrap().as_deref(), Some(orig));
    }
}
