//! Global and per-project configuration.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::server_kind::{BudgetField, ServerKind};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub llm: LlmConfig,
    pub limits: Limits,
    pub codegraph: CodegraphConfig,
    pub web: WebConfig,
}

/// `[web]`: the local model's search tools. Global only, so a project cannot add a key or a site.
#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    /// Empty = the tools are not offered.
    pub exa_api_key: String,
    /// Trusted sites (`host` or `host/path`); not set = the built-in list, empty = web off.
    pub sites: Option<Vec<String>>,
    /// The only address the web tools contact.
    pub base_url: String,
}

impl Default for WebConfig {
    fn default() -> Self {
        WebConfig {
            exa_api_key: String::new(),
            sites: None,
            base_url: "https://api.exa.ai".into(),
        }
    }
}

impl std::fmt::Debug for WebConfig {
    /// The key is only shown as set / not set.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let key = if self.exa_api_key.is_empty() {
            "not set"
        } else {
            "set"
        };
        f.debug_struct("WebConfig")
            .field("exa_api_key", &key)
            .field("sites", &self.sites)
            .field("base_url", &self.base_url)
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    /// Sent as `reasoning_effort` on every chat request; "" = do not send it.
    pub reasoning_effort: String,
    /// Per-turn cap on thinking tokens, sent as `thinking_budget` only together with a
    /// `low` or `medium` effort (a cap on high effort cuts its reasoning mid-way and
    /// hurts quality). 0 = never send it.
    pub thinking_budget: u32,
    /// Which kind of server this is; decides the default address and which fields to send.
    pub server: ServerKind,
    /// Overrides the server kind's table: send `reasoning_effort` (true) or never (false).
    pub send_reasoning_effort: Option<bool>,
    /// Same for `thinking_budget`.
    pub send_thinking_budget: Option<bool>,
    /// Overrides the server kind's table: allow `delegate_task` to name another model (true) or never (false).
    pub model_switch: Option<bool>,
    /// The model's context window in tokens; 0 = ask the server.
    pub context_length: u64,
}

impl LlmConfig {
    /// Whether this server gets `reasoning_effort` (the override, else the kind's table).
    pub fn sends_reasoning_effort(&self) -> bool {
        self.send_reasoning_effort
            .unwrap_or(self.server.caps().reasoning_effort)
    }

    pub fn sends_thinking_budget(&self) -> bool {
        self.send_thinking_budget
            .unwrap_or(self.server.caps().thinking_budget)
    }

    /// Whether a task may name a model other than `model` (the override, else the kind's table).
    pub fn switches_models(&self) -> bool {
        self.model_switch.unwrap_or(self.server.caps().model_switch)
    }

    /// One line for `config --show` and `bridge_status`.
    pub fn sends_line(&self) -> String {
        let yes_no = |b: bool| if b { "yes" } else { "no" };
        let key = self.server.caps().budget_field;
        let budget = match (self.sends_thinking_budget(), key) {
            (true, BudgetField::ReasoningBudgetTokens) => {
                format!("yes ({})", key.key())
            }
            (sends, _) => yes_no(sends).to_string(),
        };
        format!(
            "sends: reasoning_effort={}, thinking_budget={budget}, model switching={}",
            yes_no(self.sends_reasoning_effort()),
            yes_no(self.switches_models())
        )
    }

    /// One line for `bridge_status`: can tasks pick the model, and why.
    pub fn switching_line(&self) -> String {
        let source = if self.model_switch.is_some() {
            "config override"
        } else {
            "server type table"
        };
        format!(
            "model switching: {} ({source})",
            if self.switches_models() { "yes" } else { "no" }
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Counts tool calls, not model turns; `max_tool_rounds` is the old name.
    #[serde(alias = "max_tool_rounds")]
    pub max_tool_calls: u32,
    pub max_verify_attempts: u32,
    /// How many times one task may call `run_check`.
    pub max_check_calls: u32,
    /// How often one task may pause to ask the cloud agent with `ask_cloud`; 0 = never.
    pub max_questions: u32,
    /// Searches one run may send with `web_search`; 0 = the tool is not offered.
    pub max_web_searches: u32,
    /// Pages one run may read with `web_fetch`; 0 = the tool is not offered.
    pub max_web_fetches: u32,
    /// Timeout of one `run_check` (also capped by the time the task has left).
    pub check_timeout_secs: u64,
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
            reasoning_effort: "medium".into(),
            thinking_budget: 4096,
            server: ServerKind::Strata,
            send_reasoning_effort: None,
            send_thinking_budget: None,
            model_switch: None,
            context_length: 0,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_tool_calls: 120,
            max_verify_attempts: 3,
            max_check_calls: 6,
            max_questions: 1,
            max_web_searches: 5,
            max_web_fetches: 5,
            check_timeout_secs: 300,
            task_timeout_secs: 3600,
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
    /// Quick build / type check behind the model's `run_check` tool; falls back to `verify`.
    pub check: Option<String>,
    /// Extra environment for the verify command; `${NAME}` expands from llm-bridge's own env.
    pub env: BTreeMap<String, String>,
    /// `false` = no web tools for tasks in this project.
    pub web: Option<bool>,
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
    fn web_defaults_have_no_key_and_five_of_each() {
        let c = Config::default();
        assert_eq!(c.web.exa_api_key, "");
        assert_eq!(c.web.sites, None);
        assert_eq!(c.web.base_url, "https://api.exa.ai");
        assert_eq!(c.limits.max_web_searches, 5);
        assert_eq!(c.limits.max_web_fetches, 5);
        assert_eq!(ProjectConfig::default().web, None);
    }

    #[test]
    fn web_settings_are_read_and_the_key_is_never_printed() {
        let c: Config =
            toml::from_str("[web]\nexa_api_key = \"k-secret\"\nsites = [\"docs.rs\"]\n").unwrap();
        assert_eq!(c.web.exa_api_key, "k-secret");
        assert_eq!(c.web.sites, Some(vec!["docs.rs".to_string()]));
        let shown = format!("{c:?}");
        assert!(!shown.contains("k-secret"), "{shown}");
        let p: ProjectConfig = toml::from_str("web = false").unwrap();
        assert_eq!(p.web, Some(false));
    }

    #[test]
    fn defaults_when_file_missing() {
        let dir = tempfile::tempdir().unwrap();
        let c = Config::load_from(&dir.path().join("nope.toml")).unwrap();
        assert_eq!(c.llm.base_url, "http://127.0.0.1:47831/v1");
        assert_eq!(c.llm.model, "iq3_s");
        assert_eq!(c.llm.api_key, "");
        assert_eq!(c.limits.max_tool_calls, 120);
        assert_eq!(c.limits.max_verify_attempts, 3);
        assert_eq!(c.limits.task_timeout_secs, 3600);
        assert_eq!(c.limits.request_timeout_secs, 600);
        assert_eq!(c.codegraph.command, "");
        assert_eq!(c.llm.reasoning_effort, "medium");
    }

    fn load_llm(body: &str) -> anyhow::Result<LlmConfig> {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        std::fs::write(&p, body).unwrap();
        Config::load_from(&p).map(|c| c.llm)
    }

    #[test]
    fn server_defaults_to_strata() {
        let dir = tempfile::tempdir().unwrap();
        let missing = Config::load_from(&dir.path().join("nope.toml"))
            .unwrap()
            .llm;
        for llm in [missing, load_llm("[llm]\nmodel = \"x\"\n").unwrap()] {
            assert_eq!(llm.server, ServerKind::Strata);
            assert_eq!(llm.send_reasoning_effort, None);
            assert_eq!(llm.send_thinking_budget, None);
            assert!(llm.sends_reasoning_effort());
            assert!(llm.sends_thinking_budget());
        }
    }

    #[test]
    fn server_ollama_sends_nothing_by_default() {
        let llm = load_llm("[llm]\nserver = \"ollama\"\n").unwrap();
        assert!(!llm.sends_reasoning_effort());
        assert!(!llm.sends_thinking_budget());
        assert_eq!(
            llm.sends_line(),
            "sends: reasoning_effort=no, thinking_budget=no, model switching=no"
        );
        assert_eq!(
            LlmConfig::default().sends_line(),
            "sends: reasoning_effort=yes, thinking_budget=yes, model switching=no"
        );
        let basalt = load_llm("[llm]\nserver = \"basalt\"\n").unwrap();
        assert_eq!(
            basalt.sends_line(),
            "sends: reasoning_effort=yes, thinking_budget=yes (reasoning_budget_tokens), model switching=yes"
        );
    }

    #[test]
    fn model_switch_defaults_from_the_table() {
        assert!(!LlmConfig::default().switches_models());
        let basalt = load_llm("[llm]\nserver = \"basalt\"\n").unwrap();
        assert!(basalt.switches_models());
        assert_eq!(basalt.model_switch, None);
    }

    #[test]
    fn model_switch_override_wins_both_ways() {
        let off = load_llm("[llm]\nserver = \"basalt\"\nmodel_switch = false\n").unwrap();
        assert!(!off.switches_models());
        let on = load_llm("[llm]\nmodel_switch = true\n").unwrap();
        assert!(on.switches_models());
    }

    #[test]
    fn switching_line_names_its_source() {
        let table = load_llm("[llm]\nserver = \"basalt\"\n").unwrap();
        assert_eq!(
            table.switching_line(),
            "model switching: yes (server type table)"
        );
        let over = load_llm("[llm]\nmodel_switch = true\n").unwrap();
        assert_eq!(
            over.switching_line(),
            "model switching: yes (config override)"
        );
        assert_eq!(
            LlmConfig::default().switching_line(),
            "model switching: no (server type table)"
        );
    }

    #[test]
    fn overrides_win_both_ways() {
        let on = load_llm("[llm]\nserver = \"ollama\"\nsend_reasoning_effort = true\n").unwrap();
        assert!(on.sends_reasoning_effort());
        assert!(!on.sends_thinking_budget());
        let off = load_llm("[llm]\nsend_thinking_budget = false\n").unwrap();
        assert!(off.sends_reasoning_effort());
        assert!(!off.sends_thinking_budget());
    }

    #[test]
    fn unknown_server_is_an_error_naming_file_and_values() {
        let err = load_llm("[llm]\nserver = \"nope\"\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("config.toml"), "{err}");
        assert!(err.contains("llamacpp"), "{err}");
    }

    #[test]
    fn old_max_tool_rounds_key_still_works() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        std::fs::write(&p, "[limits]\nmax_tool_rounds = 12\n").unwrap();
        assert_eq!(Config::load_from(&p).unwrap().limits.max_tool_calls, 12);
    }

    #[test]
    fn thinking_budget_defaults_to_4096() {
        let dir = tempfile::tempdir().unwrap();
        let c = Config::load_from(&dir.path().join("nope.toml")).unwrap();
        assert_eq!(c.llm.thinking_budget, 4096);
    }

    #[test]
    fn thinking_budget_zero_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        std::fs::write(
            &p,
            "[llm]
thinking_budget = 0\n",
        )
        .unwrap();
        assert_eq!(Config::load_from(&p).unwrap().llm.thinking_budget, 0);
    }

    #[test]
    fn empty_reasoning_effort_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        std::fs::write(&p, "[llm]\nreasoning_effort = \"\"\n").unwrap();
        assert_eq!(Config::load_from(&p).unwrap().llm.reasoning_effort, "");
    }

    #[test]
    fn project_config_reads_env() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".llm-bridge.toml"),
            "verify = \"x\"\n[env]\nPATH = \"C:\\\\bin;${PATH}\"\n",
        )
        .unwrap();
        let p = ProjectConfig::load(dir.path()).unwrap();
        assert_eq!(p.env["PATH"], "C:\\bin;${PATH}");
    }

    #[test]
    fn partial_file_overrides_only_given_fields() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        std::fs::write(&p, "[llm]\nmodel = \"x\"\n").unwrap();
        let c = Config::load_from(&p).unwrap();
        assert_eq!(c.llm.model, "x");
        assert_eq!(c.llm.base_url, "http://127.0.0.1:47831/v1");
        assert_eq!(c.limits.max_tool_calls, 120);
    }

    #[test]
    fn check_and_limits_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ProjectConfig::load(dir.path()).unwrap().check, None);
        let c = Config::load_from(&dir.path().join("none.toml")).unwrap();
        assert_eq!(c.limits.max_check_calls, 6);
        assert_eq!(c.limits.check_timeout_secs, 300);
        assert_eq!(c.limits.max_questions, 1);
    }

    #[test]
    fn project_config_reads_check() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".llm-bridge.toml"),
            "check = \"cargo check\"
",
        )
        .unwrap();
        let p = ProjectConfig::load(dir.path()).unwrap();
        assert_eq!(p.check.as_deref(), Some("cargo check"));
    }

    #[test]
    fn partial_limits_keep_check_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        std::fs::write(
            &p,
            "[limits]
max_tool_calls = 10
max_questions = 0
",
        )
        .unwrap();
        let c = Config::load_from(&p).unwrap();
        assert_eq!(c.limits.max_tool_calls, 10);
        assert_eq!(c.limits.max_questions, 0);
        assert_eq!(c.limits.max_check_calls, 6);
        assert_eq!(c.limits.check_timeout_secs, 300);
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
