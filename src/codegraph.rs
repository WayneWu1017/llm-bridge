//! Optional codegraph integration: one `codegraph serve --mcp` child per project.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use tokio::sync::Mutex;

use crate::config::CodegraphConfig;
use crate::llm::ToolDef;

const LEXICAL_NOTE: &str = "Lexical match on real identifiers in the code (function, type, file names), not semantic search.";

/// Find the codegraph launcher: explicit path, then PATH, then the platform install location.
pub fn detect_command(cfg: &CodegraphConfig) -> Option<PathBuf> {
    match cfg.command.trim() {
        "off" => None,
        "" => find_on_path().or_else(default_install),
        explicit => Some(PathBuf::from(explicit)).filter(|p| p.is_file()),
    }
}

fn launcher_name() -> &'static str {
    if cfg!(windows) {
        "codegraph.cmd"
    } else {
        "codegraph"
    }
}

fn find_on_path() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(launcher_name()))
        .find(|p| p.is_file())
}

fn default_install() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".local/share")
    };
    Some(base.join("codegraph/current/bin").join(launcher_name())).filter(|p| p.is_file())
}

pub struct CodegraphClient {
    service: rmcp::service::RunningService<rmcp::RoleClient, ()>,
}

impl CodegraphClient {
    pub async fn call(&self, tool: &str, args: serde_json::Value) -> Result<String, String> {
        let serde_json::Value::Object(args) = args else {
            return Err("arguments must be a JSON object".into());
        };
        let params = rmcp::model::CallToolRequestParams::new(tool.to_string()).with_arguments(args);
        let result = self
            .service
            .call_tool(params)
            .await
            .map_err(|e| format!("codegraph call failed: {e}"))?;
        let text = result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        if result.is_error == Some(true) {
            Err(text)
        } else {
            Ok(text)
        }
    }
}

#[derive(Default)]
pub struct CodegraphPool {
    command: Option<PathBuf>,
    clients: Mutex<HashMap<PathBuf, Arc<CodegraphClient>>>,
}

impl CodegraphPool {
    pub fn new(command: Option<PathBuf>) -> Self {
        CodegraphPool {
            command,
            clients: Mutex::new(HashMap::new()),
        }
    }

    /// The client for `project_root`, started on first use. `None` when codegraph is
    /// unavailable or the project has no `.codegraph/` index.
    pub async fn get(&self, project_root: &Path) -> Option<Arc<CodegraphClient>> {
        let command = self.command.as_ref()?;
        if !project_root.join(".codegraph").is_dir() {
            return None;
        }
        let mut clients = self.clients.lock().await;
        if let Some(c) = clients.get(project_root) {
            return Some(c.clone());
        }
        match spawn(command, project_root).await {
            Ok(service) => {
                let client = Arc::new(CodegraphClient { service });
                clients.insert(project_root.to_path_buf(), client.clone());
                Some(client)
            }
            Err(e) => {
                tracing::warn!("codegraph unavailable for {}: {e}", project_root.display());
                None
            }
        }
    }
}

async fn spawn(
    command: &Path,
    project_root: &Path,
) -> anyhow::Result<rmcp::service::RunningService<rmcp::RoleClient, ()>> {
    use rmcp::ServiceExt;
    use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
    let cmd = tokio::process::Command::new(command).configure(|c| {
        c.arg("serve")
            .arg("--mcp")
            .arg("--path")
            .arg(project_root)
            .env("CODEGRAPH_TELEMETRY", "0");
    });
    let (transport, _stderr) = TokioChildProcess::builder(cmd)
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(().serve(transport).await?)
}

pub fn is_codegraph_tool(name: &str) -> bool {
    name.starts_with("codegraph_")
}

pub fn tool_defs() -> Vec<ToolDef> {
    let symbol = |desc: &str, extra: serde_json::Value| {
        let mut props = json!({
            "symbol": {"type": "string", "description": "Exact identifier as written in the code"},
            "file": {"type": "string", "description": "Optional file path to disambiguate"}
        });
        props
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        (
            desc.to_string(),
            json!({"type": "object", "properties": props, "required": ["symbol"]}),
        )
    };
    let query = |desc: &str, extra: serde_json::Value| {
        let mut props = json!({
            "query": {"type": "string", "description": "Identifier or code words to look up"}
        });
        props
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        (
            desc.to_string(),
            json!({"type": "object", "properties": props, "required": ["query"]}),
        )
    };
    let defs = [
        (
            "codegraph_node",
            symbol(
                "Source of one symbol plus who calls it and what it calls.",
                json!({"includeCode": {"type": "boolean"}}),
            ),
        ),
        (
            "codegraph_callers",
            symbol(
                "Functions/methods that call this symbol.",
                json!({"limit": {"type": "number"}}),
            ),
        ),
        (
            "codegraph_callees",
            symbol(
                "Functions/methods this symbol calls.",
                json!({"limit": {"type": "number"}}),
            ),
        ),
        (
            "codegraph_impact",
            symbol(
                "Code affected by changing this symbol.",
                json!({"depth": {"type": "number"}}),
            ),
        ),
        (
            "codegraph_search",
            query(
                "Find symbols by name.",
                json!({"kind": {"type": "string"}, "limit": {"type": "number"}}),
            ),
        ),
        (
            "codegraph_explore",
            query(
                "Relevant symbols' source and call paths for an area of the code.",
                json!({"maxFiles": {"type": "number"}}),
            ),
        ),
    ];
    defs.into_iter()
        .map(|(name, (desc, parameters))| ToolDef {
            name: name.into(),
            description: format!("{desc} {LEXICAL_NOTE}"),
            parameters,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_off_returns_none() {
        let cfg = CodegraphConfig {
            command: "off".into(),
        };
        assert_eq!(detect_command(&cfg), None);
    }

    #[test]
    fn detect_explicit_missing_path_returns_none() {
        let cfg = CodegraphConfig {
            command: "/definitely/not/here/codegraph".into(),
        };
        assert_eq!(detect_command(&cfg), None);
    }

    #[test]
    fn detect_explicit_existing_path() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("cg");
        std::fs::write(&f, "").unwrap();
        let cfg = CodegraphConfig {
            command: f.to_string_lossy().into_owned(),
        };
        assert_eq!(detect_command(&cfg), Some(f));
    }

    #[test]
    fn tool_defs_have_required_fields() {
        let defs = tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "codegraph_node",
                "codegraph_callers",
                "codegraph_callees",
                "codegraph_impact",
                "codegraph_search",
                "codegraph_explore"
            ]
        );
        for d in &defs {
            let required = &d.parameters["required"];
            if d.name.ends_with("search") || d.name.ends_with("explore") {
                assert_eq!(required, &json!(["query"]), "{}", d.name);
            } else {
                assert_eq!(required, &json!(["symbol"]), "{}", d.name);
            }
            assert!(d.description.contains("Lexical"), "{}", d.name);
            assert!(is_codegraph_tool(&d.name));
        }
        assert!(!is_codegraph_tool("read_file"));
    }

    #[tokio::test]
    async fn pool_returns_none_without_codegraph_dir() {
        let d = tempfile::tempdir().unwrap();
        let pool = CodegraphPool::new(Some(PathBuf::from("codegraph")));
        assert!(pool.get(d.path()).await.is_none());
        let pool = CodegraphPool::new(None);
        std::fs::create_dir(d.path().join(".codegraph")).unwrap();
        assert!(pool.get(d.path()).await.is_none());
    }

    /// Needs codegraph installed locally: `cargo test codegraph -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_codegraph_callers() {
        let cmd = detect_command(&CodegraphConfig::default()).expect("codegraph installed");
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(".git")).unwrap();
        std::fs::create_dir(d.path().join("src")).unwrap();
        std::fs::write(
            d.path().join("src/lib.rs"),
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\npub fn total(xs: &[i32]) -> i32 { xs.iter().fold(0, |acc, x| add(acc, *x)) }\n",
        )
        .unwrap();
        let status = std::process::Command::new(&cmd)
            .arg("init")
            .arg(d.path())
            .env("CODEGRAPH_TELEMETRY", "0")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let pool = CodegraphPool::new(Some(cmd));
        let client = pool.get(d.path()).await.expect("client");
        let out = client
            .call("codegraph_callers", json!({"symbol": "add"}))
            .await
            .unwrap();
        assert!(out.contains("total"), "{out}");
    }
}
