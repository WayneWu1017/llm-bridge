//! Which kind of OpenAI-compatible server `llm-bridge` talks to, and what each kind is
//! known to accept. Only Strata has been tested; every other row says so in `status`.
//! When someone tests a server, change its row here (and the README table).

use std::str::FromStr;

use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerKind {
    #[default]
    Strata,
    Ollama,
    Llamacpp,
    Lmstudio,
    Vllm,
    Other,
}

/// What one kind of server gets by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// `None`: no usual address, the user must give one.
    pub default_base_url: Option<&'static str>,
    pub reasoning_effort: bool,
    pub thinking_budget: bool,
    /// "實測", or "待測；…" with where the claim comes from.
    pub status: &'static str,
    /// What to do when starting that server; "" when there is nothing to say.
    pub note: &'static str,
}

impl ServerKind {
    /// Menu order.
    pub const ALL: [ServerKind; 6] = [
        ServerKind::Strata,
        ServerKind::Ollama,
        ServerKind::Llamacpp,
        ServerKind::Lmstudio,
        ServerKind::Vllm,
        ServerKind::Other,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ServerKind::Strata => "strata",
            ServerKind::Ollama => "ollama",
            ServerKind::Llamacpp => "llamacpp",
            ServerKind::Lmstudio => "lmstudio",
            ServerKind::Vllm => "vllm",
            ServerKind::Other => "other",
        }
    }

    pub fn caps(self) -> Caps {
        let untested = |default_base_url, status, note| Caps {
            default_base_url,
            reasoning_effort: false,
            thinking_budget: false,
            status,
            note,
        };
        match self {
            ServerKind::Strata => Caps {
                default_base_url: Some("http://127.0.0.1:47831/v1"),
                reasoning_effort: true,
                thinking_budget: true,
                status: "實測",
                note: "",
            },
            ServerKind::Ollama => untested(
                Some("http://127.0.0.1:11434/v1"),
                "待測；文件說支援 reasoning_effort",
                "api key 會被忽略",
            ),
            ServerKind::Llamacpp => untested(
                Some("http://127.0.0.1:8080/v1"),
                "待測；reasoning_effort 是否生效看版本",
                "啟動要加 --jinja，否則 tool calling 不能用；預設埠以 llama-server --help 為準",
            ),
            ServerKind::Lmstudio => untested(
                Some("http://127.0.0.1:1234/v1"),
                "待測",
                "tool use 要 LM Studio 0.3.6 以上",
            ),
            ServerKind::Vllm => untested(
                Some("http://127.0.0.1:8000/v1"),
                "待測",
                "啟動時要開 tool calling 和對應的 parser",
            ),
            ServerKind::Other => untested(
                None,
                "待測",
                "嚴格的 server（例如 OpenAI 官方）只接受特定模型的 reasoning_effort",
            ),
        }
    }
}

impl FromStr for ServerKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        ServerKind::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or_else(|| {
                let valid: Vec<_> = ServerKind::ALL.iter().map(|k| k.as_str()).collect();
                format!(
                    "unknown server type {s:?}; use one of: {}",
                    valid.join(", ")
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_table_matches_the_spec() {
        let url = |k: ServerKind| k.caps().default_base_url;
        assert_eq!(url(ServerKind::Strata), Some("http://127.0.0.1:47831/v1"));
        assert_eq!(url(ServerKind::Ollama), Some("http://127.0.0.1:11434/v1"));
        assert_eq!(url(ServerKind::Llamacpp), Some("http://127.0.0.1:8080/v1"));
        assert_eq!(url(ServerKind::Lmstudio), Some("http://127.0.0.1:1234/v1"));
        assert_eq!(url(ServerKind::Vllm), Some("http://127.0.0.1:8000/v1"));
        assert_eq!(url(ServerKind::Other), None);
        for k in ServerKind::ALL {
            let sends = k == ServerKind::Strata;
            assert_eq!(k.caps().reasoning_effort, sends, "{k:?}");
            assert_eq!(k.caps().thinking_budget, sends, "{k:?}");
        }
    }

    #[test]
    fn only_strata_is_marked_tested() {
        let tested: Vec<_> = ServerKind::ALL
            .into_iter()
            .filter(|k| k.caps().status.starts_with("實測"))
            .collect();
        assert_eq!(tested, vec![ServerKind::Strata]);
        for k in ServerKind::ALL
            .into_iter()
            .filter(|k| *k != ServerKind::Strata)
        {
            assert!(k.caps().status.contains("待測"), "{k:?}");
        }
    }

    #[test]
    fn startup_notes() {
        assert!(ServerKind::Llamacpp.caps().note.contains("--jinja"));
        assert!(ServerKind::Lmstudio.caps().note.contains("0.3.6"));
        assert!(ServerKind::Vllm.caps().note.contains("tool calling"));
        assert!(ServerKind::Strata.caps().note.is_empty());
    }

    #[test]
    fn from_str_roundtrip_and_error() {
        for k in ServerKind::ALL {
            assert_eq!(k.as_str().parse::<ServerKind>(), Ok(k));
        }
        let err = "nope".parse::<ServerKind>().unwrap_err();
        assert!(
            err.contains("llamacpp") && err.contains("lmstudio"),
            "{err}"
        );
        assert!("Ollama".parse::<ServerKind>().is_err());
    }
}
