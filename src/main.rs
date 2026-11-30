use std::sync::{Arc, Mutex};
use std::time::Duration;

use llm_bridge::codegraph::{CodegraphPool, detect_command};
use llm_bridge::config::{self, Config};
use llm_bridge::llm::LlmClient;
use llm_bridge::manager::TaskManager;
use llm_bridge::server::Bridge;
use llm_bridge::store::TaskStore;
use rmcp::ServiceExt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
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
        base_url = %config.llm.base_url,
        model = %config.llm.model,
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
