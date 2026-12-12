use std::sync::{Arc, Mutex};
use std::time::Duration;

use llm_bridge::codegraph::{CodegraphPool, detect_command};
use llm_bridge::config::{self, Config};
use llm_bridge::config_cmd::{self, ConfigArgs};
use llm_bridge::config_edit::LlmEdits;
use llm_bridge::llm::LlmClient;
use llm_bridge::manager::TaskManager;
use llm_bridge::progress::state_text;
use llm_bridge::server::Bridge;
use llm_bridge::server_kind::ServerKind;
use llm_bridge::store::{STALE_CONFIRM_SECS, TaskStore, now_secs};
use llm_bridge::wait::wait_all_on_disk;
use std::path::PathBuf;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use llm_bridge::init::{self as setup, ALL_TARGETS, InitOptions};
use rmcp::ServiceExt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};

/// MCP server that delegates coding tasks to a local LLM.
/// Without a subcommand it runs as a stdio MCP server (that is how clients start it).
#[derive(Parser)]
#[command(name = "llm-bridge")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Set up llm-bridge for one project (Claude Code, Codex, Antigravity CLI). Never global.
    Init {
        /// Project directory (default: current directory; the git root above it is used).
        #[arg(long)]
        path: Option<PathBuf>,
        /// Comma-separated clients: claude,codex,antigravity (default: all).
        #[arg(long)]
        target: Option<String>,
        /// Verify command for .llm-bridge.toml (default: detected from the project).
        #[arg(long)]
        verify: Option<String>,
        /// Also rewrite verify in an existing .llm-bridge.toml.
        #[arg(long)]
        force: bool,
        /// Keep the repo clean: list every file init writes in .git/info/exclude and put the
        /// delegation guidance in client-local places instead of CLAUDE.md / AGENTS.md.
        #[arg(long)]
        local: bool,
    },
    /// Set this computer's server type, address, model and API key (asks when run in a terminal).
    Config {
        /// Server type: strata, basalt, ollama, llamacpp, lmstudio, vllm or other. Changing it resets
        /// the address to that type's usual one unless --base-url is given.
        #[arg(long)]
        server: Option<String>,
        /// Server address, e.g. http://100.64.0.5:47831/v1
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Use --api-key "" to clear it.
        #[arg(long)]
        api_key: Option<String>,
        /// Key for the local model's web search (Exa). Use --exa-key "" to clear it.
        #[arg(long)]
        exa_key: Option<String>,
        /// Print the current settings (the API key only as set / not set).
        #[arg(long)]
        show: bool,
    },
    /// Remove everything `init` added to this project.
    Uninit {
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        target: Option<String>,
    },
    /// Print the delegation guidance (the text `init` puts in CLAUDE.md / AGENTS.md). The
    /// SessionStart hook that `init --local` adds for Claude Code runs this.
    Guidance,
    /// Block until delegated task(s) end, then print the report(s). Run it as a background
    /// command so the agent is woken when it finishes, instead of polling await_task.
    /// Exit codes: 0 = all ended, 2 = an unknown task id, 3 = --timeout-secs passed first.
    Wait {
        /// Task id(s) from delegate_task. With several, waits until all of them ended.
        #[arg(required = true)]
        task_ids: Vec<String>,
        /// Give up after this many seconds (default: wait as long as it takes).
        #[arg(long)]
        timeout_secs: Option<u64>,
    },
}

/// Shown when someone runs the bare binary in a terminal instead of from an MCP client.
const TERMINAL_HINT: &str = "\
llm-bridge is an MCP server: MCP clients (Claude Code, Codex, Antigravity) start it
and talk to it over stdin/stdout, so running it by hand just waits for a client.

To set it up for a project, run in that project:
  llm-bridge init      register it with Claude Code, Codex and Antigravity CLI
  llm-bridge uninit    remove that setup again
  llm-bridge config    set the Strata address, model and API key for this computer

More: llm-bridge --help";

/// The hint, plus a nudge to run `config` first when this computer has no config file yet.
fn terminal_hint(config_exists: bool) -> String {
    if config_exists {
        TERMINAL_HINT.to_string()
    } else {
        format!(
            "{TERMINAL_HINT}

No config file yet: run `llm-bridge config` first to set the server address."
        )
    }
}

fn main() -> anyhow::Result<()> {
    // clap keeps the version texts as 'static strings; this runs once per process.
    let short: &'static str = Box::leak(llm_bridge::version::build_id().into_boxed_str());
    let long: &'static str = Box::leak(llm_bridge::version::long_version().into_boxed_str());
    let matches = Cli::command()
        .version(short)
        .long_version(long)
        .get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    match cli.command {
        None => {
            // Clients always pipe stdin; a terminal means a person ran it by hand.
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                eprintln!("{}", terminal_hint(config::config_path().exists()));
                return Ok(());
            }
            serve()
        }
        Some(Command::Init {
            path,
            target,
            verify,
            force,
            local,
        }) => run_setup(true, path, target, verify, force, local),
        Some(Command::Uninit { path, target }) => {
            run_setup(false, path, target, None, false, false)
        }
        Some(Command::Config {
            server,
            base_url,
            model,
            api_key,
            exa_key,
            show,
        }) => run_config(server, base_url, model, api_key, exa_key, show),
        Some(Command::Guidance) => {
            println!("{}", setup::markdown::guidance());
            Ok(())
        }
        Some(Command::Wait {
            task_ids,
            timeout_secs,
        }) => run_wait(task_ids, timeout_secs),
    }
}

#[tokio::main]
async fn run_config(
    server: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
    exa_key: Option<String>,
    show: bool,
) -> anyhow::Result<()> {
    // Checked before anything is read or written; the error lists the valid types.
    let server = server
        .map(|s| s.parse::<ServerKind>())
        .transpose()
        .map_err(|e| anyhow::anyhow!("llm-bridge config: {e}"))?;
    let args = ConfigArgs {
        edits: LlmEdits {
            base_url,
            model,
            api_key,
            server,
        },
        exa_key,
        show,
        interactive: std::io::IsTerminal::is_terminal(&std::io::stdin()),
    };
    let code = config_cmd::run(args, &mut std::io::stdin().lock(), &mut std::io::stdout()).await?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn run_wait(task_ids: Vec<String>, timeout_secs: Option<u64>) -> anyhow::Result<()> {
    let data_dir = config::data_dir();
    // The task state is kept in the project, so look upward from where we run first.
    let store = TaskStore::new(&data_dir)?.with_search_from(&std::env::current_dir()?);
    // The same id given twice is waited for (and printed) once.
    let mut ids: Vec<String> = Vec::new();
    for id in task_ids {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    // Test hooks only: poll faster than 2s, confirm a dead task sooner than 20s.
    let poll_ms = std::env::var("LLM_BRIDGE_WAIT_POLL_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2000);
    let confirm_ms = std::env::var("LLM_BRIDGE_WAIT_CONFIRM_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(STALE_CONFIRM_SECS * 1000);
    let end = wait_all_on_disk(
        &store,
        &ids,
        Duration::from_millis(poll_ms),
        timeout_secs.map(Duration::from_secs),
        Duration::from_millis(confirm_ms),
    );
    match end {
        Ok(all) => {
            let now = now_secs();
            let texts: Vec<String> = all.states.iter().map(|s| state_text(s, now)).collect();
            println!("{}", texts.join("\n\n"));
            if all.timed_out {
                std::process::exit(3);
            }
            Ok(())
        }
        Err(e) => {
            let places: Vec<String> = ids
                .iter()
                .flat_map(|id| store.searched_places(id))
                .map(|p| format!("  {}", p.display()))
                .collect();
            eprintln!(
                "llm-bridge wait: {e}\nLooked in:\n{}\nRun this from the project directory (the task state lives in <project>/.llm-bridge/). If it still cannot see these folders, an agent sandbox may be hiding them.",
                places.join("\n")
            );
            std::process::exit(2);
        }
    }
}

fn run_setup(
    init: bool,
    path: Option<PathBuf>,
    target: Option<String>,
    verify: Option<String>,
    force: bool,
    local: bool,
) -> anyhow::Result<()> {
    let targets = match target.as_deref() {
        Some(t) => setup::parse_targets(t).map_err(anyhow::Error::msg)?,
        None => ALL_TARGETS.to_vec(),
    };
    let opts = InitOptions {
        path: match path {
            Some(p) => p,
            None => std::env::current_dir()?,
        },
        targets,
        verify,
        force,
        local,
    };
    let (result, verb) = if init {
        (setup::run_init(&opts), "init")
    } else {
        (setup::run_uninit(&opts), "uninit")
    };
    match result {
        Ok(outcome) => {
            println!("{}", setup::render_outcome(&outcome, verb));
            Ok(())
        }
        Err(e) => {
            eprintln!("llm-bridge {verb}: {e}");
            std::process::exit(1);
        }
    }
}

#[tokio::main]
async fn serve() -> anyhow::Result<()> {
    let config = Config::load()?;
    let data_dir = config::data_dir();
    let log_dir = data_dir.join("logs");
    std::fs::create_dir_all(&log_dir)?;
    init_tracing(&log_dir);

    let store = TaskStore::new(&data_dir)?;
    let llm = LlmClient::new(
        &config.llm,
        Duration::from_secs(config.limits.request_timeout_secs),
    );
    let codegraph = detect_command(&config.codegraph);
    tracing::info!(
        server = config.llm.server.as_str(),
        base_url = %config.llm.base_url,
        model = %config.llm.model,
        sends = %config.llm.sends_line(),
        codegraph = ?codegraph,
        "llm-bridge starting"
    );
    let manager = TaskManager::new(
        Arc::new(llm.clone()),
        config,
        store,
        CodegraphPool::new(codegraph),
        log_dir,
    );
    let service = Bridge::new(manager, llm)
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}

/// Logs go to stderr and `<data_dir>/logs/llm-bridge.log`; stdout carries only MCP messages.
fn init_tracing(log_dir: &std::path::Path) {
    let filter =
        EnvFilter::try_from_env("LLM_BRIDGE_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let stderr = fmt::layer().with_writer(std::io::stderr).with_ansi(false);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join("llm-bridge.log"))
        .ok()
        .map(|f| fmt::layer().with_writer(Mutex::new(f)).with_ansi(false));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(stderr)
        .with(file)
        .try_init();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_lists_config_and_nudges_only_without_a_config_file() {
        let without = terminal_hint(false);
        let with = terminal_hint(true);
        assert!(with.contains("llm-bridge config"), "{with}");
        assert!(without.contains("No config file yet"), "{without}");
        assert!(!with.contains("No config file yet"), "{with}");
    }
}
