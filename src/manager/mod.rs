//! Runs tasks in the background: per-project queueing, long-poll waiting, cancel, revert.

mod observe;
mod request;
mod start;
#[cfg(test)]
mod tests;

pub use request::{
    ContinueRequest, DelegateRequest, check_listed, effective_limits, effective_reasoning,
    effective_thinking_budget, plan_model, request_fields,
};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::codegraph::CodegraphPool;
use crate::config::{Config, LlmConfig};
use crate::llm::ChatBackend;
use crate::progress::{Progress, ProgressSink};
use crate::store::{HEARTBEAT_SECS, STALE_CONFIRM_SECS, TaskId, TaskState, TaskStore, now_secs};

#[derive(Clone)]
pub struct TaskManager {
    inner: Arc<Inner>,
}

struct Inner {
    backend: Arc<dyn ChatBackend>,
    config: Config,
    store: TaskStore,
    pool: CodegraphPool,
    log_dir: PathBuf,
    tasks: Mutex<HashMap<TaskId, Handle>>,
    project_locks: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    /// Tasks whose `continue_task` is being set up right now.
    continuing: Mutex<std::collections::HashSet<TaskId>>,
    heartbeat: Duration,
    /// How long a waiter watches a stale heartbeat before declaring the task dead.
    stale_confirm: Duration,
}

struct Handle {
    state: watch::Receiver<TaskState>,
    progress: watch::Receiver<Progress>,
    cancel: CancellationToken,
    /// Set when a newer run of the task replaces this one: its heartbeat must stop writing.
    retired: Arc<std::sync::atomic::AtomicBool>,
    slot: Slot,
}

/// The last state meant for disk. Every write goes through its lock, so a heartbeat
/// can never land after (and overwrite) the final state.
type Slot = Arc<Mutex<Persisted>>;

struct Persisted {
    state: TaskState,
    /// False when the last save failed; the heartbeat keeps retrying until it succeeds.
    saved: bool,
}

/// What `cancel` found or did.
#[derive(Debug)]
pub enum CancelOutcome {
    /// The task had already ended; nothing was cancelled.
    AlreadyFinished(TaskState),
    /// Cancelled; this is its final state.
    Stopped(TaskState),
    /// Cancel requested, but it had not stopped within the grace period.
    Stopping,
    /// The task belongs to another llm-bridge process, which is still alive.
    OtherSession,
}

impl TaskManager {
    pub fn new(
        backend: Arc<dyn ChatBackend>,
        config: Config,
        store: TaskStore,
        pool: CodegraphPool,
        log_dir: PathBuf,
    ) -> Self {
        TaskManager {
            inner: Arc::new(Inner {
                backend,
                config,
                store,
                pool,
                log_dir,
                tasks: Mutex::new(HashMap::new()),
                project_locks: Mutex::new(HashMap::new()),
                continuing: Mutex::new(Default::default()),
                heartbeat: Duration::from_secs(HEARTBEAT_SECS),
                stale_confirm: Duration::from_secs(STALE_CONFIRM_SECS),
            }),
        }
    }

    /// The `[llm]` settings this manager runs with.
    pub fn llm_config(&self) -> &LlmConfig {
        &self.inner.config.llm
    }

    /// One line for `bridge_status`: can tasks search the web, and if not, why.
    pub fn web_line(&self) -> String {
        match crate::web::off_reason(&self.inner.config.web, &self.inner.config.limits) {
            None => "web search: on (Exa)".into(),
            Some(why) => format!("web search: off ({why})"),
        }
    }

    /// Change how long a stale heartbeat is watched before a task counts as dead (tests).
    pub fn with_stale_confirm(mut self, confirm: Duration) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("with_stale_confirm before the manager is shared")
            .stale_confirm = confirm;
        self
    }

    /// Change the heartbeat interval (tests). Call before delegating anything.
    pub fn with_heartbeat(mut self, every: Duration) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("with_heartbeat before the manager is shared")
            .heartbeat = every;
        self
    }
}

impl Inner {
    /// Record a status change: on disk (with a fresh heartbeat) and for waiters.
    fn publish(&self, slot: &Slot, tx: &watch::Sender<TaskState>, state: &TaskState) {
        let mut stored = slot.lock().unwrap();
        stored.state = TaskState {
            heartbeat_at: now_secs(),
            ..state.clone()
        };
        stored.saved = match self.store.save(&stored.state) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("cannot persist task {} (will retry): {e}", state.id);
                false
            }
        };
        let _ = tx.send(state.clone());
    }
}

/// Rewrite an unfinished task's state every `inner.heartbeat`, with its progress, so
/// other processes can tell it is alive. Once the task has ended it only retries a
/// final state whose save failed, then stops.
async fn heartbeat(
    inner: Arc<Inner>,
    slot: Slot,
    sink: ProgressSink,
    retired: Arc<std::sync::atomic::AtomicBool>,
) {
    loop {
        tokio::time::sleep(inner.heartbeat).await;
        let mut stored = slot.lock().unwrap();
        // A newer run of the same task owns the state file now.
        if retired.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let finished = stored.state.status.is_finished();
        if finished && stored.saved {
            return;
        }
        if !finished {
            stored.state.heartbeat_at = now_secs();
            stored.state.progress = Some(sink.get());
        }
        match inner.store.save(&stored.state) {
            Ok(()) => stored.saved = true,
            Err(e) => tracing::warn!("cannot write state of task {}: {e}", stored.state.id),
        }
    }
}
