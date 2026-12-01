//! Pure editors for the JSON files `init` manages. Input: old content; output: new content.

use serde_json::{Map, Value, json};

pub const SERVER: &str = "llm-bridge";
const PERMISSION: &str = "mcp__llm-bridge";
/// Lets the agent wait for a task in the background without a permission prompt.
const WAIT_PERMISSION: &str = "Bash(llm-bridge wait:*)";

fn parse_object(existing: Option<&str>) -> Result<Map<String, Value>, String> {
    let Some(text) = existing.filter(|t| !t.trim().is_empty()) else {
        return Ok(Map::new());
    };
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err("expected a JSON object at the top level".into()),
        Err(e) => Err(format!("not valid JSON: {e}")),
    }
}

fn render(map: Map<String, Value>) -> String {
    let mut out = serde_json::to_string_pretty(&Value::Object(map)).expect("serializable");
    out.push('\n');
    out
}

/// Get `map[key]` as an object, creating it when missing. Errors if it is another type.
fn object_entry<'a>(
    map: &'a mut Map<String, Value>,
    key: &str,
) -> Result<&'a mut Map<String, Value>, String> {
    let v = map
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    v.as_object_mut()
        .ok_or_else(|| format!("\"{key}\" is not a JSON object"))
}

fn array_entry<'a>(
    map: &'a mut Map<String, Value>,
    key: &str,
) -> Result<&'a mut Vec<Value>, String> {
    let v = map
        .entry(key.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    v.as_array_mut()
        .ok_or_else(|| format!("\"{key}\" is not a JSON array"))
}

fn push_unique(arr: &mut Vec<Value>, item: &str) {
    if !arr.iter().any(|v| v.as_str() == Some(item)) {
        arr.push(Value::String(item.into()));
    }
}

/// Remove `item` from `map[key]`; drop the key when the array ends up empty.
fn remove_from_array(map: &mut Map<String, Value>, key: &str, item: &str) {
    if let Some(Value::Array(arr)) = map.get_mut(key) {
        arr.retain(|v| v.as_str() != Some(item));
        if arr.is_empty() {
            map.shift_remove(key);
        }
    }
}

/// Ensure `.mcp.json` registers llm-bridge; other servers and keys are kept.
pub fn mcp_json_add(existing: Option<&str>) -> Result<String, String> {
    let mut root = parse_object(existing)?;
    let servers = object_entry(&mut root, "mcpServers")?;
    let entry = object_entry(servers, SERVER)?;
    // A command the user set (e.g. an absolute path) is kept.
    entry
        .entry("command".to_string())
        .or_insert_with(|| Value::String(SERVER.into()));
    entry
        .entry("args".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    Ok(render(root))
}

/// Remove our entry. `None` means the file would be empty: delete it.
pub fn mcp_json_remove(existing: &str) -> Result<Option<String>, String> {
    let mut root = parse_object(Some(existing))?;
    if let Some(Value::Object(servers)) = root.get_mut("mcpServers") {
        servers.shift_remove(SERVER);
        if servers.is_empty() {
            root.shift_remove("mcpServers");
        }
    }
    Ok((!root.is_empty()).then(|| render(root)))
}

/// Enable the `.mcp.json` server and allow its tools without prompting.
pub fn claude_settings_add(existing: Option<&str>) -> Result<String, String> {
    let mut root = parse_object(existing)?;
    push_unique(array_entry(&mut root, "enabledMcpjsonServers")?, SERVER);
    let perms = object_entry(&mut root, "permissions")?;
    let allow = array_entry(perms, "allow")?;
    push_unique(allow, PERMISSION);
    push_unique(allow, WAIT_PERMISSION);
    Ok(render(root))
}

pub fn claude_settings_remove(existing: &str) -> Result<Option<String>, String> {
    let mut root = parse_object(Some(existing))?;
    remove_from_array(&mut root, "enabledMcpjsonServers", SERVER);
    if let Some(Value::Object(perms)) = root.get_mut("permissions") {
        remove_from_array(perms, "allow", PERMISSION);
        remove_from_array(perms, "allow", WAIT_PERMISSION);
        if perms.is_empty() {
            root.shift_remove("permissions");
        }
    }
    Ok((!root.is_empty()).then(|| render(root)))
}

pub fn antigravity_plugin_json() -> String {
    let v = json!({
        "name": SERVER,
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Delegate coding tasks to a local LLM (llm-bridge)"
    });
    render(v.as_object().cloned().expect("object"))
}

pub fn antigravity_mcp_config() -> String {
    let v = json!({ "mcpServers": { SERVER: { "command": SERVER } } });
    render(v.as_object().cloned().expect("object"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn mcp_add_creates_from_nothing() {
        let v = parse(&mcp_json_add(None).unwrap());
        assert_eq!(v["mcpServers"]["llm-bridge"]["command"], "llm-bridge");
        assert_eq!(v["mcpServers"]["llm-bridge"]["args"], json!([]));
    }

    #[test]
    fn mcp_add_keeps_other_servers_and_order() {
        let out = mcp_json_add(Some(r#"{"mcpServers":{"a":{"command":"x"}},"z":1}"#)).unwrap();
        let v = parse(&out);
        assert_eq!(v["mcpServers"]["a"]["command"], "x");
        assert_eq!(v["z"], 1);
        assert!(out.find("mcpServers").unwrap() < out.find("\"z\"").unwrap());
    }

    #[test]
    fn mcp_add_keeps_user_command() {
        let out = mcp_json_add(Some(
            r#"{"mcpServers":{"llm-bridge":{"command":"C:\\tools\\llm-bridge.exe"}}}"#,
        ))
        .unwrap();
        assert_eq!(
            parse(&out)["mcpServers"]["llm-bridge"]["command"],
            "C:\\tools\\llm-bridge.exe"
        );
    }

    #[test]
    fn mcp_add_keeps_user_keys_on_entry() {
        let out = mcp_json_add(Some(
            r#"{"mcpServers":{"llm-bridge":{"command":"llm-bridge","env":{"K":"V"}}}}"#,
        ))
        .unwrap();
        assert_eq!(parse(&out)["mcpServers"]["llm-bridge"]["env"]["K"], "V");
    }

    #[test]
    fn mcp_add_is_idempotent() {
        let once = mcp_json_add(None).unwrap();
        assert_eq!(mcp_json_add(Some(&once)).unwrap(), once);
        assert!(once.ends_with('\n'));
    }

    #[test]
    fn mcp_remove_deletes_file_when_only_ours() {
        assert_eq!(mcp_json_remove(&mcp_json_add(None).unwrap()).unwrap(), None);
    }

    #[test]
    fn mcp_remove_keeps_others() {
        let added = mcp_json_add(Some(r#"{"mcpServers":{"a":{"command":"x"}}}"#)).unwrap();
        let v = parse(&mcp_json_remove(&added).unwrap().unwrap());
        assert_eq!(v, json!({"mcpServers": {"a": {"command": "x"}}}));
    }

    #[test]
    fn mcp_bad_json_is_error() {
        let err = mcp_json_add(Some("{oops")).unwrap_err();
        assert!(err.contains("not valid JSON"), "{err}");
        assert!(
            mcp_json_add(Some("[1]"))
                .unwrap_err()
                .contains("JSON object")
        );
    }

    #[test]
    fn settings_add_and_remove_roundtrip() {
        let orig = r#"{"permissions":{"allow":["Bash(ls)"]},"model":"x"}"#;
        let added = claude_settings_add(Some(orig)).unwrap();
        let v = parse(&added);
        assert_eq!(v["enabledMcpjsonServers"], json!(["llm-bridge"]));
        assert_eq!(
            v["permissions"]["allow"],
            json!(["Bash(ls)", "mcp__llm-bridge", "Bash(llm-bridge wait:*)"])
        );
        assert_eq!(v["model"], "x");
        assert_eq!(claude_settings_add(Some(&added)).unwrap(), added);
        let removed = claude_settings_remove(&added).unwrap().unwrap();
        assert_eq!(parse(&removed), parse(orig));
    }

    #[test]
    fn settings_remove_only_ours_returns_none() {
        let added = claude_settings_add(None).unwrap();
        assert_eq!(claude_settings_remove(&added).unwrap(), None);
    }

    #[test]
    fn plugin_files_are_valid_json() {
        let p = parse(&antigravity_plugin_json());
        assert_eq!(p["name"], "llm-bridge");
        assert_eq!(p["version"], env!("CARGO_PKG_VERSION"));
        let m = parse(&antigravity_mcp_config());
        assert_eq!(m["mcpServers"]["llm-bridge"]["command"], "llm-bridge");
    }

    #[test]
    fn claude_settings_adds_wait_permission_once() {
        let added = claude_settings_add(None).unwrap();
        let again = claude_settings_add(Some(&added)).unwrap();
        let allow = parse(&again)["permissions"]["allow"].clone();
        assert_eq!(allow, json!(["mcp__llm-bridge", "Bash(llm-bridge wait:*)"]));
    }

    #[test]
    fn claude_settings_remove_drops_wait_permission() {
        let orig = r#"{"permissions":{"allow":["Bash(ls)"]}}"#;
        let added = claude_settings_add(Some(orig)).unwrap();
        let removed = claude_settings_remove(&added).unwrap().unwrap();
        assert_eq!(parse(&removed)["permissions"]["allow"], json!(["Bash(ls)"]));
    }
}
