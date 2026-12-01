//! Runs tasks in the background: per-project queueing, long-poll waiting, cancel, revert.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::codegraph::CodegraphPool;
use crate::config::{Config, Limits, ProjectConfig};
use crate::harness::{TaskInput, run_task};
use crate::llm::ChatBackend;
use crate::progress::{Phase, Progress, ProgressSink};
use crate::sandbox::Sandbox;
use crate::store::{RevertReport, TaskId, TaskState, TaskStatus, TaskStore, new_task_id, now_secs};
use crate::verify::{resolve_env, resolve_verify};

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
}

struct Handle {
    state: watch::Receiver<TaskState>,
    progress: watch::Receiver<Progress>,
    cancel: CancellationToken,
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
            }),
        }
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
        };
        self.inner.store.save(&state).map_err(|e| e.to_string())?;
        let (tx, rx) = watch::channel(state.clone());
        let cancel = CancellationToken::new();
        let limits = &self.inner.config.limits;
        let (max_tool_calls, timeout_secs) =
            effective_limits(req.max_tool_calls, req.timeout_secs, limits);
        let (sink, progress_rx) = ProgressSink::new(Progress {
            phase: Phase::Queued,
            max_tool_calls,
            max_verify_attempts: limits.max_verify_attempts,
            timeout_secs,
            ..Progress::default()
        });
        self.inner.tasks.lock().unwrap().insert(
            id.clone(),
            Handle {
                state: rx,
                progress: progress_rx,
                cancel: cancel.clone(),
            },
        );

        let input = TaskInput {
            id: id.clone(),
            project_root: root.clone(),
            task: req.task,
            files: req.files,
            verify,
            verify_env: resolve_env(&project),
            reasoning_effort: effective_reasoning(
                req.reasoning.as_deref(),
                &self.inner.config.llm.reasoning_effort,
            ),
            max_tool_calls,
            timeout_secs,
        };
        let inner = self.inner.clone();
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
                    inner.publish(&tx, &state);
                    return;
                }
            };
            state.status = TaskStatus::Running;
            sink.update(|p| {
                p.phase = Phase::Starting;
                p.started_at = now_secs();
            });
            inner.publish(&tx, &state);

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
            inner.publish(&tx, &state);
        });
        Ok(id)
    }

    /// Wait up to `wait_secs` for the task to finish; returns its state either way.
    pub async fn wait(&self, id: &str, wait_secs: u64) -> Result<TaskState, String> {
        let rx = self
            .inner
            .tasks
            .lock()
            .unwrap()
            .get(id)
            .map(|h| h.state.clone());
        let Some(mut rx) = rx else {
            return self.load_foreign(id);
        };
        let _ = tokio::time::timeout(
            Duration::from_secs(wait_secs),
            rx.wait_for(|s| s.status.is_finished()),
        )
        .await;
        Ok(rx.borrow().clone())
    }

    pub fn cancel(&self, id: &str) -> Result<(), String> {
        let tasks = self.inner.tasks.lock().unwrap();
        let handle = tasks
            .get(id)
            .ok_or_else(|| format!("no running task '{id}' in this session"))?;
        handle.cancel.cancel();
        Ok(())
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
            .map(|h| h.state.borrow().clone())
            .filter(|s| !s.status.is_finished())
            .collect()
    }

    fn current_state(&self, id: &str) -> Result<TaskState, String> {
        if let Some(h) = self.inner.tasks.lock().unwrap().get(id) {
            return Ok(h.state.borrow().clone());
        }
        self.load_foreign(id)
    }

    /// A task this process did not start: read it from disk. One left queued/running
    /// by a process that is gone is marked interrupted.
    fn load_foreign(&self, id: &str) -> Result<TaskState, String> {
        let mut state = self
            .inner
            .store
            .load(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("unknown task id '{id}'"))?;
        if !state.status.is_finished() {
            state.status = TaskStatus::Interrupted;
            state.report = Some(format!(
                "task: {id}\nstatus: interrupted\nnote: the llm-bridge session running this task ended before it finished. \
Changes made so far are kept; use revert_task to undo them."
            ));
            self.inner.store.save(&state).map_err(|e| e.to_string())?;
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
    fn publish(&self, tx: &watch::Sender<TaskState>, state: &TaskState) {
        if let Err(e) = self.store.save(state) {
            tracing::warn!("cannot persist task {}: {e}", state.id);
        }
        let _ = tx.send(state.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Limits;
    use crate::progress::Phase;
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
        let data = tempfile::tempdir().unwrap();
        let store = TaskStore::new(data.path()).unwrap();
        let mgr = TaskManager::new(
            backend,
            Config::default(),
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
        e.mgr.cancel(&id).unwrap();
        let s = e.mgr.wait(&id, 5).await.unwrap();
        assert_eq!(s.status, TaskStatus::Cancelled);
        assert!(e.mgr.active().is_empty());
    }

    #[tokio::test]
    async fn foreign_running_state_is_interrupted() {
        let e = env(Arc::new(ScriptedBackend::new(vec![])));
        let p = git_project();
        e.store
            .save(&TaskState {
                id: "deadbeef".into(),
                project_root: p.path().into(),
                task: "x".into(),
                status: TaskStatus::Running,
                report: None,
                pid: std::process::id() + 1,
                created_at: 0,
            })
            .unwrap();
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
        e.mgr.cancel(&id).unwrap();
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
}
