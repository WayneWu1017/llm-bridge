//! Runs tasks in the background: per-project queueing, long-poll waiting, cancel, revert.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::codegraph::CodegraphPool;
use crate::config::{Config, Limits, LlmConfig, ProjectConfig};
use crate::harness::{Resume, TaskInput, run_task};
use crate::llm::ChatBackend;
use crate::progress::{Phase, Progress, ProgressSink};
use crate::sandbox::Sandbox;
use crate::store::{
    HEARTBEAT_SECS, RevertReport, STALE_CONFIRM_SECS, SavedInput, StaleWatch, TaskId, TaskState,
    TaskStatus, TaskStore, is_stale, new_task_id, now_secs,
};
use crate::verify::{resolve_check, resolve_env, resolve_verify};

#[derive(Debug, Clone, Default)]
pub struct DelegateRequest {
    pub project_root: PathBuf,
    pub task: String,
    pub files: Vec<String>,
    pub verify: Option<String>,
    /// `none` / `low` / `medium` / `high`; None = the config default.
    pub reasoning: Option<String>,
    pub max_tool_calls: Option<u32>,
    pub timeout_secs: Option<u64>,
}

/// The task's tool-call and time limits: requested values clamped to the global ones.
pub fn effective_limits(
    req_calls: Option<u32>,
    req_secs: Option<u64>,
    limits: &Limits,
) -> (u32, u64) {
    let calls = req_calls.map_or(limits.max_tool_calls, |c| {
        c.clamp(1, limits.max_tool_calls.max(1))
    });
    let floor = 60.min(limits.task_timeout_secs);
    let secs = req_secs.map_or(limits.task_timeout_secs, |s| {
        s.clamp(floor, limits.task_timeout_secs)
    });
    (calls, secs)
}

/// The task's level, else the config's; an empty config value means "send nothing".
pub fn effective_reasoning(req: Option<&str>, config: &str) -> Option<String> {
    req.map(String::from)
        .or_else(|| (!config.is_empty()).then(|| config.to_string()))
}

/// Sent as the instruction when `continue_task` is given none.
const DEFAULT_CONTINUE: &str = "Continue where you stopped. Finish the task, then call finish.";

#[derive(Debug, Clone, Default)]
pub struct ContinueRequest {
    pub task_id: String,
    pub instruction: Option<String>,
    /// Tool calls for this run; default: what the previous run had. Clamped to the global limit.
    pub extra_tool_calls: Option<u32>,
}

/// Marks a task as being continued until dropped; a second claim fails.
struct ContinueClaim<'a> {
    inner: &'a Inner,
    id: TaskId,
}

impl<'a> ContinueClaim<'a> {
    fn new(inner: &'a Inner, id: &str) -> Result<Self, String> {
        if !inner.continuing.lock().unwrap().insert(id.to_string()) {
            return Err(format!("task '{id}' is already being continued"));
        }
        Ok(ContinueClaim {
            inner,
            id: id.to_string(),
        })
    }
}

impl Drop for ContinueClaim<'_> {
    fn drop(&mut self) {
        self.inner.continuing.lock().unwrap().remove(&self.id);
    }
}

/// The per-turn thinking cap to send: only with `low` / `medium` effort, never with
/// `high`, `none` or no effort (measured: a cap on high effort lowers quality).
pub fn effective_thinking_budget(effort: Option<&str>, config_budget: u32) -> Option<u32> {
    (config_budget > 0 && matches!(effort, Some("low" | "medium"))).then_some(config_budget)
}

/// The `(reasoning_effort, thinking_budget)` to put on this task's requests. `requested`
/// is the level the task asked for (or, for `continue_task`, the level saved with it).
/// The level always follows the config; whether it is *sent* follows the server kind and
/// the `send_*` overrides. The budget depends on the level, not on whether the effort is sent.
pub fn request_fields(llm: &LlmConfig, requested: Option<&str>) -> (Option<String>, Option<u32>) {
    let level = effective_reasoning(requested, &llm.reasoning_effort);
    let budget = if llm.sends_thinking_budget() {
        effective_thinking_budget(level.as_deref(), llm.thinking_budget)
    } else {
        None
    };
    let effort = if llm.sends_reasoning_effort() {
        level
    } else {
        None
    };
    (effort, budget)
}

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

    /// Validate, queue and start a task. Returns its id immediately.
    pub async fn delegate(&self, req: DelegateRequest) -> Result<TaskId, String> {
        let sb = Sandbox::new(&req.project_root).map_err(|e| e.to_string())?;
        let root = sb.root().to_path_buf();
        let project = ProjectConfig::load(&root).map_err(|e| e.to_string())?;
        let verify = resolve_verify(req.verify.as_deref(), &project);

        let id = new_task_id();
        let state = TaskState {
            id: id.clone(),
            project_root: root.clone(),
            task: req.task.clone(),
            status: TaskStatus::Queued,
            report: None,
            pid: std::process::id(),
            created_at: now_secs(),
            heartbeat_at: now_secs(),
            progress: None,
            runs: 1,
        };
        self.inner.store.save(&state).map_err(|e| e.to_string())?;
        let limits = &self.inner.config.limits;
        let (max_tool_calls, timeout_secs) =
            effective_limits(req.max_tool_calls, req.timeout_secs, limits);
        let reasoning_effort = effective_reasoning(
            req.reasoning.as_deref(),
            &self.inner.config.llm.reasoning_effort,
        );
        self.inner
            .store
            .save_input(
                &id,
                &SavedInput {
                    task: req.task.clone(),
                    files: req.files.clone(),
                    verify: verify.clone(),
                    reasoning_effort: reasoning_effort.clone(),
                    max_tool_calls,
                    timeout_secs,
                },
            )
            .map_err(|e| e.to_string())?;
        let (send_effort, send_budget) =
            request_fields(&self.inner.config.llm, req.reasoning.as_deref());
        let input = TaskInput {
            id: id.clone(),
            project_root: root.clone(),
            task: req.task,
            files: req.files,
            check: resolve_check(&project, verify.as_deref()),
            verify,
            verify_env: resolve_env(&project),
            thinking_budget: send_budget,
            reasoning_effort: send_effort,
            max_tool_calls,
            timeout_secs,
            resume: None,
        };
        self.start(state, input);
        Ok(id)
    }

    /// Resume a finished task on the same id, from where its saved conversation stops.
    /// Returns as soon as it is queued, like `delegate`.
    pub async fn continue_task(&self, req: ContinueRequest) -> Result<TaskId, String> {
        let id = req.task_id;
        // Two continues of one task must not both pass the check below.
        let _claim = ContinueClaim::new(&self.inner, &id)?;
        let mut state = self.current_state(&id)?;
        if !state.status.is_finished() {
            return Err(format!(
                "task '{id}' is still {}; wait for it or cancel it first",
                state.status.as_str()
            ));
        }
        let nothing = || {
            format!(
                "nothing to continue: no saved conversation for '{id}' (it started before \
continue_task existed, or was cancelled before it started); use delegate_task"
            )
        };
        let history = self
            .inner
            .store
            .load_messages(&id)
            .map_err(|e| e.to_string())?
            .filter(|m| !m.is_empty())
            .ok_or_else(nothing)?;
        let saved = self
            .inner
            .store
            .load_input(&id)
            .map_err(|e| e.to_string())?
            .ok_or_else(nothing)?;
        let root = state.project_root.clone();
        Sandbox::new(&root).map_err(|e| e.to_string())?;
        let project = ProjectConfig::load(&root).map_err(|e| e.to_string())?;
        let limits = &self.inner.config.limits;
        let (max_tool_calls, timeout_secs) = effective_limits(
            Some(req.extra_tool_calls.unwrap_or(saved.max_tool_calls)),
            Some(saved.timeout_secs),
            limits,
        );
        let saved = SavedInput {
            max_tool_calls,
            timeout_secs,
            ..saved
        };
        self.inner
            .store
            .save_input(&id, &saved)
            .map_err(|e| e.to_string())?;

        // Exactly one session may start run n+1, even if several try at the same moment.
        let run = state.runs + 1;
        if !self
            .inner
            .store
            .claim_run(&id, run)
            .map_err(|e| e.to_string())?
        {
            return Err(format!(
                "task '{id}' is already being continued by another session"
            ));
        }
        // The previous run's heartbeat must not write over the new run from here on.
        self.retire(&id);
        let previous_status = state.status;
        state.status = TaskStatus::Queued;
        state.report = None;
        state.runs += 1;
        state.pid = std::process::id();
        state.heartbeat_at = now_secs();
        state.progress = None;
        if let Err(e) = self.inner.store.save(&state) {
            self.inner.store.release_run(&id, run);
            return Err(e.to_string());
        }
        let (send_effort, send_budget) =
            request_fields(&self.inner.config.llm, saved.reasoning_effort.as_deref());
        let input = TaskInput {
            id: id.clone(),
            project_root: root,
            task: saved.task,
            files: saved.files,
            check: resolve_check(&project, saved.verify.as_deref()),
            verify: saved.verify,
            verify_env: resolve_env(&project),
            thinking_budget: send_budget,
            reasoning_effort: send_effort,
            max_tool_calls,
            timeout_secs,
            resume: Some(Resume {
                history,
                instruction: req.instruction.unwrap_or_else(|| DEFAULT_CONTINUE.into()),
                run: state.runs,
                previous_status,
            }),
        };
        self.start(state, input);
        Ok(id)
    }

    /// Queue the (already saved) task and run it in the background: heartbeat, waiting
    /// for the project's turn, the run itself, and publishing its end.
    fn start(&self, state: TaskState, input: TaskInput) {
        let id = state.id.clone();
        let root = input.project_root.clone();
        let slot: Slot = Arc::new(Mutex::new(Persisted {
            state: state.clone(),
            saved: true,
        }));
        let (tx, rx) = watch::channel(state.clone());
        let cancel = CancellationToken::new();
        let (sink, progress_rx) = ProgressSink::new(Progress {
            phase: Phase::Queued,
            max_tool_calls: input.max_tool_calls,
            max_verify_attempts: self.inner.config.limits.max_verify_attempts,
            timeout_secs: input.timeout_secs,
            ..Progress::default()
        });
        let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let replaced = self.inner.tasks.lock().unwrap().insert(
            id,
            Handle {
                state: rx,
                progress: progress_rx,
                cancel: cancel.clone(),
                retired: retired.clone(),
                slot: slot.clone(),
            },
        );
        if let Some(old) = replaced {
            old.retired.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let inner = self.inner.clone();
        tokio::spawn(heartbeat(
            inner.clone(),
            slot.clone(),
            sink.clone(),
            retired,
        ));
        let lock = self.project_lock(&root);
        tokio::spawn(async move {
            let mut state = state;
            let _guard = tokio::select! {
                g = lock.lock_owned() => g,
                _ = cancel.cancelled() => {
                    state.status = TaskStatus::Cancelled;
                    state.report = Some(format!(
                        "task: {}\nstatus: cancelled\nnote: cancelled before it started",
                        state.id
                    ));
                    inner.publish(&slot, &tx, &state);
                    return;
                }
            };
            state.status = TaskStatus::Running;
            sink.update(|p| {
                p.phase = Phase::Starting;
                p.started_at = now_secs();
            });
            inner.publish(&slot, &tx, &state);

            // Run in its own task so a panic surfaces as a JoinError instead of a
            // task stuck in "running" forever.
            let worker = inner.clone();
            let log_path = inner.log_dir.join(format!("{}.jsonl", state.id));
            let run = tokio::spawn(async move {
                let codegraph = worker.pool.get(&root).await;
                run_task(
                    &*worker.backend,
                    input,
                    &worker.config.limits,
                    codegraph,
                    &worker.store,
                    &log_path,
                    cancel,
                    sink,
                )
                .await
            });
            match run.await {
                Ok(outcome) => {
                    state.status = outcome.status;
                    state.report = Some(outcome.report);
                }
                Err(e) => {
                    tracing::error!("task {} failed: {e}", state.id);
                    state.status = TaskStatus::Error;
                    state.report = Some(format!(
                        "task: {}\nstatus: error\nnote: internal error in llm-bridge ({e}). \
Changes made so far are kept; use revert_task to undo them.",
                        state.id
                    ));
                }
            }
            inner.publish(&slot, &tx, &state);
        });
    }

    /// Wait up to `wait_secs` for the task to finish; returns its state either way.
    pub async fn wait(&self, id: &str, wait_secs: u64) -> Result<TaskState, String> {
        self.forget_if_superseded(id);
        let rx = self
            .inner
            .tasks
            .lock()
            .unwrap()
            .get(id)
            .map(|h| h.state.clone());
        let Some(mut rx) = rx else {
            return self.wait_foreign(id, wait_secs).await;
        };
        let _ = tokio::time::timeout(
            Duration::from_secs(wait_secs),
            rx.wait_for(|s| s.status.is_finished()),
        )
        .await;
        let state = rx.borrow().clone();
        Ok(self.with_progress(state))
    }

    /// Cancel a task and give it up to 10s to stop. Only tasks of this process can be
    /// cancelled; a task of another live process is reported as such.
    pub async fn cancel(&self, id: &str) -> Result<CancelOutcome, String> {
        self.forget_if_superseded(id);
        let local = self
            .inner
            .tasks
            .lock()
            .unwrap()
            .get(id)
            .map(|h| (h.state.borrow().clone(), h.cancel.clone()));
        let Some((state, token)) = local else {
            let state = self.load_foreign(id)?;
            return Ok(if state.status.is_finished() {
                CancelOutcome::AlreadyFinished(state)
            } else {
                CancelOutcome::OtherSession
            });
        };
        if state.status.is_finished() {
            return Ok(CancelOutcome::AlreadyFinished(state));
        }
        token.cancel();
        let state = self.wait(id, 10).await?;
        Ok(if state.status.is_finished() {
            CancelOutcome::Stopped(state)
        } else {
            CancelOutcome::Stopping
        })
    }

    pub fn revert(&self, id: &str, force: bool) -> Result<RevertReport, String> {
        let state = self.current_state(id)?;
        if !state.status.is_finished() {
            return Err(format!(
                "task '{id}' is still {}; cancel it or wait for it before reverting",
                state.status.as_str()
            ));
        }
        self.inner
            .store
            .revert(id, force)
            .map_err(|e| e.to_string())
    }

    /// Live progress of a task started by this process.
    pub fn progress(&self, id: &str) -> Option<Progress> {
        self.inner
            .tasks
            .lock()
            .unwrap()
            .get(id)
            .map(|h| h.progress.borrow().clone())
    }

    /// Unfinished tasks started by this process.
    pub fn active(&self) -> Vec<TaskState> {
        self.inner
            .tasks
            .lock()
            .unwrap()
            .values()
            .filter(|h| !h.state.borrow().status.is_finished())
            .map(|h| {
                let mut s = h.state.borrow().clone();
                s.progress = Some(h.progress.borrow().clone());
                s
            })
            .collect()
    }

    /// An unfinished state with its live progress attached.
    fn with_progress(&self, mut state: TaskState) -> TaskState {
        if !state.status.is_finished() {
            state.progress = self.progress(&state.id).or(state.progress);
        }
        state
    }

    /// Wait for a task another process runs, by polling its state file. A stale
    /// heartbeat must stay unchanged for `stale_confirm` before the task counts as dead.
    async fn wait_foreign(&self, id: &str, wait_secs: u64) -> Result<TaskState, String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs);
        let mut last = self
            .inner
            .store
            .load(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("unknown task id '{id}'"))?;
        let mut watch = StaleWatch::new(self.inner.stale_confirm);
        loop {
            if !last.status.is_finished() && watch.dead(&last, now_secs()) {
                last = self
                    .inner
                    .store
                    .interrupt_if_unchanged(&last)
                    .map_err(|e| e.to_string())?;
            }
            if last.status.is_finished() || tokio::time::Instant::now() >= deadline {
                return Ok(last);
            }
            tokio::time::sleep(Duration::from_secs(1).min(deadline - tokio::time::Instant::now()))
                .await;
            // A read can race with the owner's write; keep the last good state.
            if let Ok(Some(s)) = self.inner.store.load(id) {
                last = s;
            }
        }
    }

    /// A finished task this session still holds, but whose run another session has
    /// continued since: drop the handle so the disk (the newer run) is what we see.
    fn forget_if_superseded(&self, id: &str) {
        let finished_run = {
            let tasks = self.inner.tasks.lock().unwrap();
            tasks.get(id).and_then(|h| {
                let s = h.state.borrow();
                s.status.is_finished().then_some(s.runs)
            })
        };
        let Some(run) = finished_run else { return };
        let newer = matches!(self.inner.store.load(id), Ok(Some(d)) if d.runs > run);
        if newer {
            self.retire(id);
            self.inner.tasks.lock().unwrap().remove(id);
        }
    }

    /// Stop the previous run's heartbeat for good, waiting out a write in flight.
    fn retire(&self, id: &str) {
        let old = self
            .inner
            .tasks
            .lock()
            .unwrap()
            .get(id)
            .map(|h| (h.retired.clone(), h.slot.clone()));
        if let Some((retired, slot)) = old {
            retired.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(slot.lock().unwrap());
        }
    }

    fn current_state(&self, id: &str) -> Result<TaskState, String> {
        self.forget_if_superseded(id);
        if let Some(h) = self.inner.tasks.lock().unwrap().get(id) {
            return Ok(h.state.borrow().clone());
        }
        self.load_foreign(id)
    }

    /// A task this process did not start: read it from disk. One whose owner stopped
    /// sending heartbeats is marked interrupted; one whose owner is alive is left alone.
    fn load_foreign(&self, id: &str) -> Result<TaskState, String> {
        let state = self
            .inner
            .store
            .load(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("unknown task id '{id}'"))?;
        if is_stale(&state, now_secs()) {
            return self
                .inner
                .store
                .interrupt_if_unchanged(&state)
                .map_err(|e| e.to_string());
        }
        Ok(state)
    }

    fn project_lock(&self, root: &std::path::Path) -> Arc<tokio::sync::Mutex<()>> {
        self.inner
            .project_locks
            .lock()
            .unwrap()
            .entry(root.to_path_buf())
            .or_default()
            .clone()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Limits, LlmConfig};
    use crate::progress::Phase;
    use crate::server_kind::ServerKind;
    use crate::store::TaskStatus;
    use crate::testing::{ScriptedBackend, git_project, tool_turn};
    use serde_json::json;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    struct Env {
        _data: tempfile::TempDir,
        mgr: TaskManager,
        store: TaskStore,
    }

    fn env(backend: Arc<ScriptedBackend>) -> Env {
        env_with(backend, Config::default())
    }

    fn env_with(backend: Arc<ScriptedBackend>, config: Config) -> Env {
        let data = tempfile::tempdir().unwrap();
        let store = TaskStore::new(data.path()).unwrap();
        let mgr = TaskManager::new(
            backend,
            config,
            store.clone(),
            CodegraphPool::new(None),
            data.path().join("logs"),
        );
        Env {
            _data: data,
            mgr,
            store,
        }
    }

    fn req(root: &std::path::Path) -> DelegateRequest {
        DelegateRequest {
            project_root: root.into(),
            task: "change hello".into(),
            files: vec![],
            verify: None,
            ..Default::default()
        }
    }

    fn edit_and_finish() -> Vec<Result<crate::llm::ChatOutcome, crate::llm::LlmError>> {
        vec![
            tool_turn(
                "edit_file",
                json!({"path": "src/a.txt", "old_text": "hello", "new_text": "bye"}),
            ),
            tool_turn("finish", json!({"summary": "done"})),
        ]
    }

    #[tokio::test]
    async fn delegate_rejects_non_git() {
        let e = env(Arc::new(ScriptedBackend::new(vec![])));
        let d = tempfile::tempdir().unwrap();
        let err = e.mgr.delegate(req(d.path())).await.unwrap_err();
        assert!(err.contains("git"), "{err}");
    }

    #[tokio::test]
    async fn wait_returns_running_after_timeout() {
        let b =
            Arc::new(ScriptedBackend::new(edit_and_finish()).with_delay(Duration::from_secs(1)));
        let e = env(b);
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        let s = e.mgr.wait(&id, 0).await.unwrap();
        assert!(
            matches!(s.status, TaskStatus::Queued | TaskStatus::Running),
            "{:?}",
            s.status
        );
    }

    #[tokio::test]
    async fn wait_returns_final() {
        let e = env(Arc::new(ScriptedBackend::new(edit_and_finish())));
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        let s = e.mgr.wait(&id, 5).await.unwrap();
        assert_eq!(s.status, TaskStatus::Success);
        assert!(s.report.unwrap().contains("changed: src/a.txt"));
        // Persisted for other processes / later sessions.
        assert_eq!(
            e.store.load(&id).unwrap().unwrap().status,
            TaskStatus::Success
        );
    }

    #[tokio::test]
    async fn same_project_runs_serially() {
        let b = Arc::new(
            ScriptedBackend::new(vec![
                tool_turn("finish", json!({"summary": "a"})),
                tool_turn("finish", json!({"summary": "b"})),
            ])
            .with_delay(Duration::from_millis(300)),
        );
        let e = env(b.clone());
        let p = git_project();
        let a = e.mgr.delegate(req(p.path())).await.unwrap();
        let c = e.mgr.delegate(req(p.path())).await.unwrap();
        e.mgr.wait(&a, 10).await.unwrap();
        e.mgr.wait(&c, 10).await.unwrap();
        assert_eq!(b.max_active.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn different_projects_run_concurrently() {
        let b = Arc::new(
            ScriptedBackend::new(vec![
                tool_turn("finish", json!({"summary": "a"})),
                tool_turn("finish", json!({"summary": "b"})),
            ])
            .with_delay(Duration::from_millis(300)),
        );
        let e = env(b.clone());
        let (p1, p2) = (git_project(), git_project());
        let a = e.mgr.delegate(req(p1.path())).await.unwrap();
        let c = e.mgr.delegate(req(p2.path())).await.unwrap();
        e.mgr.wait(&a, 10).await.unwrap();
        e.mgr.wait(&c, 10).await.unwrap();
        assert_eq!(b.max_active.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn cancel_running_task() {
        let b =
            Arc::new(ScriptedBackend::new(edit_and_finish()).with_delay(Duration::from_secs(5)));
        let e = env(b);
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        match e.mgr.cancel(&id).await.unwrap() {
            CancelOutcome::Stopped(s) => assert_eq!(s.status, TaskStatus::Cancelled),
            other => panic!("{other:?}"),
        }
        assert!(e.mgr.active().is_empty());
    }

    #[tokio::test]
    async fn foreign_running_state_is_interrupted() {
        let e = env(Arc::new(ScriptedBackend::new(vec![])));
        let p = git_project();
        foreign(&e.store, "deadbeef", p.path(), now_secs() - 120);
        let e = Env {
            mgr: e.mgr.with_stale_confirm(Duration::ZERO),
            ..e
        };
        let s = e.mgr.wait("deadbeef", 1).await.unwrap();
        assert_eq!(s.status, TaskStatus::Interrupted);
        assert!(s.report.unwrap().contains("revert_task"));
        assert_eq!(
            e.store.load("deadbeef").unwrap().unwrap().status,
            TaskStatus::Interrupted
        );
    }

    #[tokio::test]
    async fn wait_unknown_id_is_error() {
        let e = env(Arc::new(ScriptedBackend::new(vec![])));
        assert!(e.mgr.wait("nope", 0).await.is_err());
    }

    #[tokio::test]
    async fn revert_after_finish() {
        let e = env(Arc::new(ScriptedBackend::new(edit_and_finish())));
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        e.mgr.wait(&id, 5).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(p.path().join("src/a.txt")).unwrap(),
            "bye\n"
        );
        let r = e.mgr.revert(&id, false).unwrap();
        assert_eq!(r.restored, vec!["src/a.txt".to_string()]);
        assert_eq!(
            std::fs::read_to_string(p.path().join("src/a.txt")).unwrap(),
            "hello\n"
        );
    }

    #[tokio::test]
    async fn revert_running_task_is_refused() {
        let b =
            Arc::new(ScriptedBackend::new(edit_and_finish()).with_delay(Duration::from_secs(5)));
        let e = env(b);
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        assert!(e.mgr.revert(&id, false).is_err());
        e.mgr.cancel(&id).await.unwrap();
    }

    #[tokio::test]
    async fn verify_from_project_config_is_used() {
        let e = env(Arc::new(ScriptedBackend::new(edit_and_finish())));
        let p = git_project();
        std::fs::write(p.path().join(".llm-bridge.toml"), "verify = \"exit 0\"\n").unwrap();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        let s = e.mgr.wait(&id, 10).await.unwrap();
        assert!(s.report.unwrap().contains("verify: `exit 0` passed"));
    }

    #[tokio::test]
    async fn panicking_task_ends_as_error() {
        let data = tempfile::tempdir().unwrap();
        let store = TaskStore::new(data.path()).unwrap();
        let mgr = TaskManager::new(
            Arc::new(crate::testing::PanickingBackend),
            Config::default(),
            store.clone(),
            CodegraphPool::new(None),
            data.path().join("logs"),
        );
        let p = git_project();
        let id = mgr.delegate(req(p.path())).await.unwrap();
        let s = mgr.wait(&id, 5).await.unwrap();
        assert_eq!(s.status, TaskStatus::Error);
        assert!(s.report.unwrap().contains("internal error"));
        assert_eq!(store.load(&id).unwrap().unwrap().status, TaskStatus::Error);
        assert!(mgr.active().is_empty());
    }

    #[test]
    fn effective_limits_clamps() {
        let l = Limits {
            max_tool_calls: 40,
            task_timeout_secs: 1800,
            ..Limits::default()
        };
        assert_eq!(effective_limits(None, None, &l), (40, 1800));
        assert_eq!(effective_limits(Some(0), Some(5), &l), (1, 60));
        assert_eq!(effective_limits(Some(99), Some(99999), &l), (40, 1800));
        assert_eq!(effective_limits(Some(15), Some(600), &l), (15, 600));
        let tiny = Limits {
            task_timeout_secs: 30,
            ..l.clone()
        };
        assert_eq!(effective_limits(None, Some(120), &tiny), (40, 30));
    }

    #[test]
    fn effective_thinking_budget_rules() {
        assert_eq!(effective_thinking_budget(Some("low"), 4096), Some(4096));
        assert_eq!(effective_thinking_budget(Some("medium"), 4096), Some(4096));
        assert_eq!(effective_thinking_budget(Some("high"), 4096), None);
        assert_eq!(effective_thinking_budget(Some("none"), 4096), None);
        assert_eq!(effective_thinking_budget(None, 4096), None);
        assert_eq!(effective_thinking_budget(Some("low"), 0), None);
    }

    #[test]
    fn effective_reasoning_rules() {
        assert_eq!(
            effective_reasoning(Some("low"), "medium").as_deref(),
            Some("low")
        );
        assert_eq!(
            effective_reasoning(None, "medium").as_deref(),
            Some("medium")
        );
        assert_eq!(effective_reasoning(None, ""), None);
    }

    fn llm(server: ServerKind) -> LlmConfig {
        LlmConfig {
            server,
            ..LlmConfig::default()
        }
    }

    fn fields(llm: &LlmConfig, requested: Option<&str>) -> (Option<String>, Option<u32>) {
        request_fields(llm, requested)
    }

    fn some(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    #[test]
    fn request_fields_rules() {
        let strata = llm(ServerKind::Strata);
        assert_eq!(fields(&strata, Some("low")), (some("low"), Some(4096)));
        assert_eq!(fields(&strata, None), (some("medium"), Some(4096)));
        assert_eq!(fields(&strata, Some("high")), (some("high"), None));
        assert_eq!(fields(&strata, Some("none")), (some("none"), None));
        let no_cap = LlmConfig {
            thinking_budget: 0,
            ..strata.clone()
        };
        assert_eq!(fields(&no_cap, Some("low")), (some("low"), None));

        let ollama = llm(ServerKind::Ollama);
        assert_eq!(fields(&ollama, Some("low")), (None, None));
        let effort_on = LlmConfig {
            send_reasoning_effort: Some(true),
            ..ollama.clone()
        };
        assert_eq!(fields(&effort_on, Some("low")), (some("low"), None));
        let budget_on = LlmConfig {
            send_thinking_budget: Some(true),
            ..ollama.clone()
        };
        assert_eq!(fields(&budget_on, Some("low")), (None, Some(4096)));
        let effort_off = LlmConfig {
            send_reasoning_effort: Some(false),
            ..strata.clone()
        };
        assert_eq!(fields(&effort_off, Some("low")), (None, Some(4096)));
    }

    #[test]
    fn override_cannot_send_an_empty_reasoning_effort() {
        let cfg = LlmConfig {
            send_reasoning_effort: Some(true),
            reasoning_effort: String::new(),
            ..llm(ServerKind::Ollama)
        };
        assert_eq!(fields(&cfg, None), (None, None));
        assert_eq!(fields(&cfg, Some("low")), (some("low"), None));
    }

    #[tokio::test]
    async fn delegate_on_ollama_sends_no_reasoning_fields() {
        let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
        let e = env_with(
            b.clone(),
            Config {
                llm: llm(ServerKind::Ollama),
                ..Config::default()
            },
        );
        let p = git_project();
        let id = e
            .mgr
            .delegate(DelegateRequest {
                reasoning: some("low"),
                ..req(p.path())
            })
            .await
            .unwrap();
        assert_eq!(
            e.mgr.wait(&id, 5).await.unwrap().status,
            TaskStatus::Success
        );
        assert!(!b.efforts.lock().unwrap().is_empty());
        assert!(b.efforts.lock().unwrap().iter().all(Option::is_none));
        assert!(b.budgets.lock().unwrap().iter().all(Option::is_none));
    }

    #[tokio::test]
    async fn continue_after_switching_server_follows_the_current_config() {
        let b = Arc::new(ScriptedBackend::new(vec![tool_turn(
            "read_file",
            json!({"path": "src/a.txt"}),
        )]));
        let e = env(b.clone());
        let p = git_project();
        let id = e
            .mgr
            .delegate(DelegateRequest {
                reasoning: some("low"),
                ..limited(p.path(), 1)
            })
            .await
            .unwrap();
        assert_eq!(e.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);
        assert_eq!(b.efforts.lock().unwrap()[0], some("low"));
        assert_eq!(b.budgets.lock().unwrap()[0], Some(4096));

        let b2 = Arc::new(ScriptedBackend::new(vec![
            edit_turn("hello", "bye"),
            tool_turn("finish", json!({"summary": "done"})),
        ]));
        let ollama = TaskManager::new(
            b2.clone(),
            Config {
                llm: llm(ServerKind::Ollama),
                ..Config::default()
            },
            e.store.clone(),
            CodegraphPool::new(None),
            e._data.path().join("logs"),
        );
        ollama.continue_task(cont(&id, Some(5))).await.unwrap();
        assert_eq!(
            ollama.wait(&id, 5).await.unwrap().status,
            TaskStatus::Success
        );
        assert!(!b2.efforts.lock().unwrap().is_empty());
        assert!(b2.efforts.lock().unwrap().iter().all(Option::is_none));
        assert!(b2.budgets.lock().unwrap().iter().all(Option::is_none));
        // The saved level is not filtered, so switching back still has it.
        let saved = e.store.load_input(&id).unwrap().unwrap();
        assert_eq!(saved.reasoning_effort, some("low"));
    }

    fn offers_run_check(b: &ScriptedBackend, request: usize) -> bool {
        b.tool_names.lock().unwrap()[request].contains(&"run_check".to_string())
    }

    #[tokio::test]
    async fn delegate_offers_run_check_when_project_has_check() {
        let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
        let e = env(b.clone());
        let p = git_project();
        std::fs::write(
            p.path().join(".llm-bridge.toml"),
            "check = \"exit 0\"
",
        )
        .unwrap();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        e.mgr.wait(&id, 5).await.unwrap();
        assert!(offers_run_check(&b, 0));
    }

    #[tokio::test]
    async fn delegate_falls_back_to_verify_for_check() {
        let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
        let e = env(b.clone());
        let p = git_project();
        let id = e
            .mgr
            .delegate(DelegateRequest {
                verify: Some("exit 0".into()),
                ..req(p.path())
            })
            .await
            .unwrap();
        e.mgr.wait(&id, 5).await.unwrap();
        assert!(offers_run_check(&b, 0));
    }

    #[tokio::test]
    async fn delegate_without_any_command_has_no_run_check() {
        let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
        let e = env(b.clone());
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        e.mgr.wait(&id, 5).await.unwrap();
        assert!(!offers_run_check(&b, 0));
    }

    #[tokio::test]
    async fn continue_task_resolves_check_again() {
        let b = Arc::new(ScriptedBackend::new(vec![
            tool_turn("read_file", json!({"path": "src/a.txt"})),
            tool_turn("finish", json!({"summary": "done"})),
        ]));
        let e = env(b.clone());
        let p = git_project();
        let toml = p.path().join(".llm-bridge.toml");
        std::fs::write(
            &toml,
            "check = \"exit 0\"
",
        )
        .unwrap();
        let id = e.mgr.delegate(limited(p.path(), 1)).await.unwrap();
        assert_eq!(e.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);
        assert!(offers_run_check(&b, 0));
        // The check is gone from the project, and the task had no verify command.
        std::fs::remove_file(&toml).unwrap();
        e.mgr.continue_task(cont(&id, Some(5))).await.unwrap();
        e.mgr.wait(&id, 5).await.unwrap();
        let n = b.tool_names.lock().unwrap().len();
        assert!(!offers_run_check(&b, n - 1));
    }

    #[tokio::test]
    async fn saved_input_has_no_check_key() {
        let b = Arc::new(ScriptedBackend::new(edit_and_finish()));
        let e = env(b);
        let p = git_project();
        std::fs::write(
            p.path().join(".llm-bridge.toml"),
            "check = \"exit 0\"
",
        )
        .unwrap();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        e.mgr.wait(&id, 5).await.unwrap();
        let saved = e.store.load_input(&id).unwrap().unwrap();
        let v = serde_json::to_value(&saved).unwrap();
        assert!(v.get("check").is_none(), "{v}");
    }

    fn edit_turn(from: &str, to: &str) -> Result<crate::llm::ChatOutcome, crate::llm::LlmError> {
        tool_turn(
            "edit_file",
            json!({"path": "src/a.txt", "old_text": from, "new_text": to}),
        )
    }

    fn limited(root: &std::path::Path, calls: u32) -> DelegateRequest {
        DelegateRequest {
            max_tool_calls: Some(calls),
            ..req(root)
        }
    }

    fn cont(id: &str, extra: Option<u32>) -> ContinueRequest {
        ContinueRequest {
            task_id: id.into(),
            instruction: None,
            extra_tool_calls: extra,
        }
    }

    #[tokio::test]
    async fn continue_gave_up_task_to_success() {
        let b = Arc::new(ScriptedBackend::new(vec![
            tool_turn("read_file", json!({"path": "src/a.txt"})),
            edit_turn("hello", "bye"),
            tool_turn("finish", json!({"summary": "done"})),
        ]));
        let e = env(b.clone());
        let p = git_project();
        let id = e.mgr.delegate(limited(p.path(), 1)).await.unwrap();
        let first = e.mgr.wait(&id, 5).await.unwrap();
        assert_eq!(first.status, TaskStatus::GaveUp);

        let again = e.mgr.continue_task(cont(&id, Some(5))).await.unwrap();
        assert_eq!(again, id);
        let second = e.mgr.wait(&id, 5).await.unwrap();
        assert_eq!(second.status, TaskStatus::Success, "{:?}", second.report);
        let report = second.report.unwrap();
        assert!(report.contains("run: 2"), "{report}");
        assert_eq!(second.runs, 2);
        // The second run's first request is the first run's conversation plus the instruction.
        let reqs = b.requests();
        assert_eq!(&reqs[1][..reqs[0].len()], &reqs[0][..]);
        assert_eq!(
            reqs[1].len(),
            5,
            "history of run 1 (4 messages) + the instruction"
        );
        assert_eq!(
            reqs[1].last().unwrap().content.as_deref(),
            Some(DEFAULT_CONTINUE)
        );
    }

    #[tokio::test]
    async fn continue_success_task_is_allowed() {
        let mut script = edit_and_finish();
        script.extend([
            edit_turn("bye", "again"),
            tool_turn("finish", json!({"summary": "ok"})),
        ]);
        let e = env(Arc::new(ScriptedBackend::new(script)));
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        assert_eq!(
            e.mgr.wait(&id, 5).await.unwrap().status,
            TaskStatus::Success
        );
        e.mgr.continue_task(cont(&id, None)).await.unwrap();
        let s = e.mgr.wait(&id, 5).await.unwrap();
        assert_eq!(s.status, TaskStatus::Success);
        assert_eq!(
            std::fs::read_to_string(p.path().join("src/a.txt")).unwrap(),
            "again\n"
        );
    }

    #[tokio::test]
    async fn continue_running_task_is_refused() {
        let b =
            Arc::new(ScriptedBackend::new(edit_and_finish()).with_delay(Duration::from_secs(1)));
        let e = env(b);
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        let err = e.mgr.continue_task(cont(&id, None)).await.unwrap_err();
        assert!(err.contains("still"), "{err}");
    }

    #[tokio::test]
    async fn continue_without_history_is_refused() {
        let e = env(Arc::new(ScriptedBackend::new(vec![])));
        let p = git_project();
        e.store
            .save(&TaskState {
                id: "old9".into(),
                project_root: p.path().into(),
                task: "x".into(),
                status: TaskStatus::GaveUp,
                report: Some("r".into()),
                pid: 1,
                created_at: 0,
                heartbeat_at: 0,
                progress: None,
                runs: 1,
            })
            .unwrap();
        let err = e.mgr.continue_task(cont("old9", None)).await.unwrap_err();
        assert!(err.contains("nothing to continue"), "{err}");
        assert!(e.mgr.continue_task(cont("nope", None)).await.is_err());
    }

    #[tokio::test]
    async fn continue_finished_task_of_another_process() {
        let a = env(Arc::new(ScriptedBackend::new(vec![tool_turn(
            "read_file",
            json!({"path": "src/a.txt"}),
        )])));
        let p = git_project();
        let id = a.mgr.delegate(limited(p.path(), 1)).await.unwrap();
        assert_eq!(a.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);

        let data = tempfile::tempdir().unwrap();
        let other_store = TaskStore::new(data.path())
            .unwrap()
            .with_search_from(p.path());
        let b = TaskManager::new(
            Arc::new(ScriptedBackend::new(vec![
                edit_turn("hello", "bye"),
                tool_turn("finish", json!({"summary": "done"})),
            ])),
            Config::default(),
            other_store,
            CodegraphPool::new(None),
            data.path().join("logs"),
        );
        b.continue_task(cont(&id, Some(5))).await.unwrap();
        assert_eq!(b.wait(&id, 5).await.unwrap().status, TaskStatus::Success);
    }

    #[tokio::test]
    async fn continue_clamps_extra_tool_calls() {
        let reads: Vec<_> = (0..60)
            .map(|_| tool_turn("read_file", json!({"path": "src/a.txt"})))
            .collect();
        let e = env(Arc::new(ScriptedBackend::new(reads)));
        let p = git_project();
        let id = e.mgr.delegate(limited(p.path(), 1)).await.unwrap();
        e.mgr.wait(&id, 5).await.unwrap();
        e.mgr.continue_task(cont(&id, Some(1000))).await.unwrap();
        let s = e.mgr.wait(&id, 20).await.unwrap();
        let report = s.report.unwrap();
        assert!(report.contains("40/40 tool calls"), "{report}");
    }

    /// A delete in run 1 and a continue: revert still goes back to the original file.
    #[tokio::test]
    async fn continue_after_delete_keeps_one_baseline() {
        let e = env(Arc::new(ScriptedBackend::new(vec![
            tool_turn("delete_file", json!({"path": "src/a.txt"})),
            tool_turn(
                "create_file",
                json!({"path": "src/a.txt", "content": "again
"}),
            ),
            tool_turn("finish", json!({"summary": "done"})),
        ])));
        let p = git_project();
        let id = e.mgr.delegate(limited(p.path(), 1)).await.unwrap();
        assert_eq!(e.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);
        assert!(!p.path().join("src/a.txt").exists());
        e.mgr.continue_task(cont(&id, Some(5))).await.unwrap();
        assert_eq!(
            e.mgr.wait(&id, 5).await.unwrap().status,
            TaskStatus::Success
        );
        let r = e.mgr.revert(&id, false).unwrap();
        assert_eq!(r.restored, vec!["src/a.txt".to_string()], "{r:?}");
        assert_eq!(
            std::fs::read_to_string(p.path().join("src/a.txt")).unwrap(),
            "hello
"
        );
    }

    /// Review focus 6: two continues, then revert goes back to before the first run.
    #[tokio::test]
    async fn revert_after_two_continues_restores_the_original() {
        let e = env(Arc::new(ScriptedBackend::new(vec![
            edit_turn("hello", "one"),
            edit_turn("one", "two"),
            edit_turn("two", "three"),
            tool_turn("finish", json!({"summary": "done"})),
        ])));
        let p = git_project();
        let id = e.mgr.delegate(limited(p.path(), 1)).await.unwrap();
        assert_eq!(e.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);
        e.mgr.continue_task(cont(&id, Some(1))).await.unwrap();
        assert_eq!(e.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);
        e.mgr.continue_task(cont(&id, Some(5))).await.unwrap();
        assert_eq!(
            e.mgr.wait(&id, 5).await.unwrap().status,
            TaskStatus::Success
        );
        assert_eq!(
            std::fs::read_to_string(p.path().join("src/a.txt")).unwrap(),
            "three\n"
        );
        let r = e.mgr.revert(&id, false).unwrap();
        assert_eq!(r.restored, vec!["src/a.txt".to_string()], "{r:?}");
        assert_eq!(
            std::fs::read_to_string(p.path().join("src/a.txt")).unwrap(),
            "hello\n"
        );
    }

    #[tokio::test]
    async fn concurrent_continue_runs_only_once() {
        let e = env(Arc::new(
            ScriptedBackend::new(vec![
                tool_turn("read_file", json!({"path": "src/a.txt"})),
                tool_turn("finish", json!({"summary": "done"})),
            ])
            .with_delay(Duration::from_millis(300)),
        ));
        let p = git_project();
        let id = e.mgr.delegate(limited(p.path(), 1)).await.unwrap();
        e.mgr.wait(&id, 5).await.unwrap();
        let (a, b) = tokio::join!(
            e.mgr.continue_task(cont(&id, None)),
            e.mgr.continue_task(cont(&id, None))
        );
        assert_eq!(a.is_ok() as u8 + b.is_ok() as u8, 1, "{a:?} {b:?}");
    }

    #[tokio::test]
    async fn queued_task_shows_queued_phase() {
        let b = Arc::new(
            ScriptedBackend::new(vec![
                tool_turn("finish", json!({"summary": "a"})),
                tool_turn("finish", json!({"summary": "b"})),
            ])
            .with_delay(Duration::from_millis(400)),
        );
        let e = env(b);
        let p = git_project();
        let a = e.mgr.delegate(req(p.path())).await.unwrap();
        let c = e.mgr.delegate(req(p.path())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(e.mgr.progress(&c).unwrap().phase, Phase::Queued);
        assert!(e.mgr.progress(&a).unwrap().started_at > 0);
        e.mgr.wait(&a, 10).await.unwrap();
        e.mgr.wait(&c, 10).await.unwrap();
    }

    /// A running task as another llm-bridge process would have saved it.
    fn foreign(store: &TaskStore, id: &str, root: &std::path::Path, heartbeat_at: u64) {
        store
            .save(&TaskState {
                id: id.into(),
                project_root: root.into(),
                task: "x".into(),
                status: TaskStatus::Running,
                report: None,
                pid: std::process::id() + 1,
                created_at: 0,
                heartbeat_at,
                progress: None,
                runs: 1,
            })
            .unwrap();
    }

    #[tokio::test]
    async fn fresh_foreign_task_is_not_interrupted() {
        let e = env(Arc::new(ScriptedBackend::new(vec![])));
        let p = git_project();
        foreign(&e.store, "f1", p.path(), now_secs());
        let s = e.mgr.wait("f1", 0).await.unwrap();
        assert_eq!(s.status, TaskStatus::Running);
        assert_eq!(
            e.store.load("f1").unwrap().unwrap().status,
            TaskStatus::Running
        );
    }

    #[tokio::test]
    async fn await_foreign_task_until_it_finishes() {
        let e = env(Arc::new(ScriptedBackend::new(vec![])));
        let p = git_project();
        foreign(&e.store, "f2", p.path(), now_secs());
        let store = e.store.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let mut s = store.load("f2").unwrap().unwrap();
            s.status = TaskStatus::Success;
            s.report = Some("done".into());
            store.save(&s).unwrap();
        });
        let start = std::time::Instant::now();
        let s = e.mgr.wait("f2", 10).await.unwrap();
        assert_eq!(s.status, TaskStatus::Success);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn heartbeat_never_overwrites_finished_state() {
        let b = Arc::new(
            ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "a"}))])
                .with_delay(Duration::from_millis(300)),
        );
        let mut e = env(b);
        e.mgr = e.mgr.with_heartbeat(Duration::from_millis(50));
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        e.mgr.wait(&id, 10).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let s = e.store.load(&id).unwrap().unwrap();
        assert_eq!(s.status, TaskStatus::Success);
        assert!(s.heartbeat_at > 0);
    }

    #[tokio::test]
    async fn heartbeat_persists_progress() {
        let b = Arc::new(
            ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "a"}))])
                .with_delay(Duration::from_millis(500)),
        );
        let mut e = env(b);
        e.mgr = e.mgr.with_heartbeat(Duration::from_millis(50));
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        let s = e.store.load(&id).unwrap().unwrap();
        assert_eq!(s.status, TaskStatus::Running);
        assert!(now_secs() - s.heartbeat_at <= 2);
        let phase = s.progress.expect("progress on disk").phase;
        assert!(
            matches!(phase, Phase::ModelThinking | Phase::ModelWriting),
            "{phase:?}"
        );
        e.mgr.wait(&id, 10).await.unwrap();
    }

    #[tokio::test]
    async fn wait_fills_progress_while_running() {
        let b = Arc::new(
            ScriptedBackend::new(vec![tool_turn("finish", json!({"summary": "a"}))])
                .with_delay(Duration::from_millis(500)),
        );
        let e = env(b);
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        let s = e.mgr.wait(&id, 0).await.unwrap();
        assert!(s.progress.is_some());
        assert!(e.mgr.active()[0].progress.is_some());
        e.mgr.wait(&id, 10).await.unwrap();
    }

    #[tokio::test]
    async fn cancel_finished_reports_status() {
        let b = Arc::new(ScriptedBackend::new(vec![tool_turn(
            "finish",
            json!({"summary": "a"}),
        )]));
        let e = env(b);
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        e.mgr.wait(&id, 10).await.unwrap();
        match e.mgr.cancel(&id).await.unwrap() {
            CancelOutcome::AlreadyFinished(s) => assert_eq!(s.status, TaskStatus::Success),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn cancel_fresh_foreign_is_other_session() {
        let e = env(Arc::new(ScriptedBackend::new(vec![])));
        let p = git_project();
        foreign(&e.store, "f3", p.path(), now_secs());
        assert!(matches!(
            e.mgr.cancel("f3").await.unwrap(),
            CancelOutcome::OtherSession
        ));
    }

    #[tokio::test]
    async fn cancel_stale_foreign_marks_interrupted() {
        let e = env(Arc::new(ScriptedBackend::new(vec![])));
        let p = git_project();
        foreign(&e.store, "f4", p.path(), now_secs() - 120);
        match e.mgr.cancel("f4").await.unwrap() {
            CancelOutcome::AlreadyFinished(s) => assert_eq!(s.status, TaskStatus::Interrupted),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn cancel_unknown_is_error() {
        let e = env(Arc::new(ScriptedBackend::new(vec![])));
        assert!(e.mgr.cancel("nope").await.is_err());
    }

    /// Review fix #3: a final state whose save failed is written by the next heartbeat.
    #[tokio::test]
    async fn heartbeat_retries_unsaved_final_state() {
        let mut e = env(Arc::new(ScriptedBackend::new(vec![])));
        e.mgr = e.mgr.with_heartbeat(Duration::from_millis(50));
        let mgr = e.mgr.clone();
        let p = git_project();
        let state = TaskState {
            id: "u1".into(),
            project_root: p.path().into(),
            task: "x".into(),
            status: TaskStatus::Success,
            report: Some("done".into()),
            pid: std::process::id(),
            created_at: 0,
            heartbeat_at: now_secs(),
            progress: None,
            runs: 1,
        };
        let slot: Slot = Arc::new(Mutex::new(Persisted {
            state,
            saved: false,
        }));
        let (sink, _rx) = ProgressSink::new(Progress::default());
        let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        tokio::spawn(heartbeat(mgr.inner.clone(), slot.clone(), sink, retired));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let disk = e.store.load("u1").unwrap().expect("final state written");
        assert_eq!(disk.status, TaskStatus::Success);
        assert!(slot.lock().unwrap().saved);
    }

    /// Review fix #5: once a task is continued, the previous run's heartbeat must stop
    /// retrying its old final state over the new one.
    #[tokio::test]
    async fn superseded_heartbeat_does_not_overwrite_the_new_run() {
        let mut e = env(Arc::new(ScriptedBackend::new(vec![])));
        e.mgr = e.mgr.with_heartbeat(Duration::from_millis(50));
        let p = git_project();
        let base = TaskState {
            id: "u2".into(),
            project_root: p.path().into(),
            task: "x".into(),
            status: TaskStatus::Success,
            report: Some("old report".into()),
            pid: std::process::id(),
            created_at: 0,
            heartbeat_at: now_secs(),
            progress: None,
            runs: 1,
        };
        let slot: Slot = Arc::new(Mutex::new(Persisted {
            state: base.clone(),
            saved: false,
        }));
        let (sink, _rx) = ProgressSink::new(Progress::default());
        let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        tokio::spawn(heartbeat(e.mgr.inner.clone(), slot, sink, retired.clone()));
        // The task is continued: run 2 is on disk, and the old run is retired.
        retired.store(true, std::sync::atomic::Ordering::SeqCst);
        e.store
            .save(&TaskState {
                status: TaskStatus::Running,
                report: None,
                runs: 2,
                ..base
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let disk = e.store.load("u2").unwrap().unwrap();
        assert_eq!((disk.runs, disk.status), (2, TaskStatus::Running));
        assert!(disk.report.is_none());
    }

    /// Review fix #2: this session still holds the finished handle of a task that
    /// another session has since continued; the disk is the truth.
    #[tokio::test]
    async fn stale_finished_handle_defers_to_a_newer_run_on_disk() {
        let e = env(Arc::new(ScriptedBackend::new(edit_and_finish())));
        let p = git_project();
        let id = e.mgr.delegate(req(p.path())).await.unwrap();
        assert_eq!(
            e.mgr.wait(&id, 5).await.unwrap().status,
            TaskStatus::Success
        );
        // Another process continues it: run 2 is now live on disk.
        let mut disk = e.store.load(&id).unwrap().unwrap();
        disk.runs = 2;
        disk.status = TaskStatus::Running;
        disk.report = None;
        disk.heartbeat_at = now_secs();
        disk.pid = std::process::id() + 1;
        e.store.save(&disk).unwrap();

        let err = e.mgr.revert(&id, false).unwrap_err();
        assert!(err.contains("still"), "{err}");
        let err = e.mgr.continue_task(cont(&id, None)).await.unwrap_err();
        assert!(err.contains("still"), "{err}");
        let s = e.mgr.wait(&id, 0).await.unwrap();
        assert_eq!(s.status, TaskStatus::Running);
        assert!(matches!(
            e.mgr.cancel(&id).await.unwrap(),
            CancelOutcome::OtherSession
        ));
    }

    #[tokio::test]
    async fn continue_is_refused_when_another_session_claimed_the_run() {
        let e = env(Arc::new(ScriptedBackend::new(vec![tool_turn(
            "read_file",
            json!({"path": "src/a.txt"}),
        )])));
        let p = git_project();
        let id = e.mgr.delegate(limited(p.path(), 1)).await.unwrap();
        assert_eq!(e.mgr.wait(&id, 5).await.unwrap().status, TaskStatus::GaveUp);
        // Another session got to run 2 first.
        assert!(e.store.claim_run(&id, 2).unwrap());
        let err = e.mgr.continue_task(cont(&id, None)).await.unwrap_err();
        assert!(err.contains("already being continued"), "{err}");
    }

    /// Review fix #2: a heartbeat that resumes (e.g. after sleep) keeps the task alive.
    #[tokio::test]
    async fn await_foreign_survives_resumed_heartbeat() {
        let mut e = env(Arc::new(ScriptedBackend::new(vec![])));
        e.mgr = e.mgr.with_stale_confirm(Duration::from_secs(1));
        let p = git_project();
        foreign(&e.store, "f5", p.path(), now_secs() - 120);
        let store = e.store.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let mut s = store.load("f5").unwrap().unwrap();
            s.heartbeat_at = now_secs();
            store.save(&s).unwrap();
            tokio::time::sleep(Duration::from_millis(1500)).await;
            s.status = TaskStatus::Success;
            s.report = Some("done".into());
            store.save(&s).unwrap();
        });
        let s = e.mgr.wait("f5", 10).await.unwrap();
        assert_eq!(s.status, TaskStatus::Success);
    }
}
