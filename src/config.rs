//! Global and per-project configuration.

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub llm: LlmConfig,
    pub limits: Limits,
    pub codegraph: CodegraphConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub max_tool_rounds: u32,
    pub max_verify_attempts: u32,
    pub task_timeout_secs: u64,
    pub request_timeout_secs: u64,
}

/// `command`: "" = auto-detect, "off" = disabled, otherwise an explicit path.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CodegraphConfig {
    pub command: String,
}

impl Default for LlmConfig {
    fn default() -> Self {
        LlmConfig {
            base_url: "http://127.0.0.1:47831/v1".into(),
            model: "iq3_s".into(),
            api_key: String::new(),
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_tool_rounds: 40,
            max_verify_attempts: 3,
            task_timeout_secs: 1800,
            request_timeout_secs: 600,
        }
    }
}

impl Config {
    /// Load from [`config_path`]; missing file means defaults.
    pub fn load() -> anyhow::Result<Config> {
        Self::load_from(&config_path())
    }

    pub fn load_from(path: &Path) -> anyhow::Result<Config> {
        read_toml_or_default(path)
    }
}

/// Per-project settings from `<project_root>/.llm-bridge.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ProjectConfig {
    pub verify: Option<String>,
}

impl ProjectConfig {
    pub fn load(project_root: &Path) -> anyhow::Result<ProjectConfig> {
        read_toml_or_default(&project_root.join(".llm-bridge.toml"))
    }
}

fn read_toml_or_default<T: Default + serde::de::DeserializeOwned>(
    path: &Path,
) -> anyhow::Result<T> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text)
            .map_err(|e| anyhow::anyhow!("invalid config {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(anyhow::anyhow!("cannot read {}: {e}", path.display())),
    }
}

fn project_dirs() -> Option<directories::ProjectDirs> {
    directories::ProjectDirs::from("", "", "llm-bridge")
}

/// Global config file. `LLM_BRIDGE_CONFIG` overrides the platform default.
pub fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("LLM_BRIDGE_CONFIG") {
        return PathBuf::from(p);
    }
    project_dirs()
        .map(|d| d.config_dir().join("config.toml"))
        .unwrap_or_else(|| PathBuf::from("llm-bridge.toml"))
}

/// Root for task state and logs. `LLM_BRIDGE_DATA_DIR` overrides the platform default.
pub fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("LLM_BRIDGE_DATA_DIR") {
        return PathBuf::from(p);
    }
    project_dirs()
        .map(|d| d.data_local_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".llm-bridge"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_when_file_missing() {
        let dir = tempfile::tempdir().unwrap();
        let c = Config::load_from(&dir.path().join("nope.toml")).unwrap();
        assert_eq!(c.llm.base_url, "http://127.0.0.1:47831/v1");
        assert_eq!(c.llm.model, "iq3_s");
        assert_eq!(c.llm.api_key, "");
        assert_eq!(c.limits.max_tool_rounds, 40);
        assert_eq!(c.limits.max_verify_attempts, 3);
        assert_eq!(c.limits.task_timeout_secs, 1800);
        assert_eq!(c.limits.request_timeout_secs, 600);
        assert_eq!(c.codegraph.command, "");
    }

    #[test]
    fn partial_file_overrides_only_given_fields() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        std::fs::write(&p, "[llm]\nmodel = \"x\"\n").unwrap();
        let c = Config::load_from(&p).unwrap();
        assert_eq!(c.llm.model, "x");
        assert_eq!(c.llm.base_url, "http://127.0.0.1:47831/v1");
        assert_eq!(c.limits.max_tool_rounds, 40);
    }

    #[test]
    fn project_config_reads_verify() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ProjectConfig::load(dir.path()).unwrap().verify, None);
        std::fs::write(
            dir.path().join(".llm-bridge.toml"),
            "verify = \"cargo check\"\n",
        )
        .unwrap();
        assert_eq!(
            ProjectConfig::load(dir.path()).unwrap().verify.as_deref(),
            Some("cargo check")
        );
    }
}
