//! Starting a task: `delegate`, `continue_task` and the run they spawn.

use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::config::ProjectConfig;
use crate::deps::DepRoots;
use crate::harness::{Resume, TaskInput, awaits_answer, run_task};
use crate::progress::{Phase, Progress, ProgressSink};
use crate::sandbox::Sandbox;
use crate::store::{SavedInput, TaskId, TaskState, TaskStatus, new_task_id, now_secs};
use crate::verify::{resolve_check, resolve_env, resolve_verify};

use super::request::*;
use super::*;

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

impl TaskManager {
    /// Validate, queue and start a task. Returns its id immediately.
    pub async fn delegate(&self, req: DelegateRequest) -> Result<TaskId, String> {
        let sb = Sandbox::new(&req.project_root).map_err(|e| e.to_string())?;
        let root = sb.root().to_path_buf();
        let project = ProjectConfig::load(&root).map_err(|e| e.to_string())?;
        let verify = resolve_verify(req.verify.as_deref(), &project);
        // Before any state is saved: a refused model must not leave a queued task behind.
        let model = self.resolve_model(req.model.as_deref()).await?;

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
                    model: Some(model.clone()),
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
            deps: Arc::new(DepRoots::discover(&root)),
            verify,
            verify_env: resolve_env(&project),
            model,
            server: self.inner.config.llm.server.as_str(),
            thinking_budget: send_budget,
            reasoning_effort: send_effort,
            max_tool_calls,
            timeout_secs,
            resume: None,
            context_window: None,
            web: crate::web::access(&self.inner.config.web, limits, project.web),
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
        // A question nobody answered: the task paused on it, or the run that carried the
        // answer ended before the model saw it. The answer is then required. (A task stopped
        // for a full context never reported its question.)
        let answer = req
            .instruction
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty());
        let answering = state.status == TaskStatus::NeedsInput
            || (state.status != TaskStatus::GaveUp && awaits_answer(&history));
        if answering && answer.is_none() {
            return Err(format!(
                "task '{id}' is waiting for an answer to its question: \
call continue_task with instruction=<your answer>"
            ));
        }
        let instruction = match answer {
            Some(a) if answering => format!(
                "Answer to your question:\n{a}\nFiles may have changed while you were stopped: \
re-read a file before you edit it."
            ),
            _ => req.instruction.unwrap_or_else(|| DEFAULT_CONTINUE.into()),
        };
        let saved = self
            .inner
            .store
            .load_input(&id)
            .map_err(|e| e.to_string())?
            .ok_or_else(nothing)?;
        // The task keeps the model it started on; refuse before anything is changed.
        if plan_model(&self.inner.config.llm, saved.model.as_deref()).is_err() {
            let started_on = saved.model.as_deref().unwrap_or_default().trim();
            return Err(format!(
                "task '{id}' started on model '{started_on}', but this server ({}) cannot switch models per task; \
set `model` in the llm-bridge config back to '{started_on}' and restart the client, or start over with delegate_task",
                self.inner.config.llm.server.as_str()
            ));
        }
        let model = self.resolve_model(saved.model.as_deref()).await?;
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
            model: Some(model.clone()),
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
            project_root: root.clone(),
            task: saved.task,
            files: saved.files,
            check: resolve_check(&project, saved.verify.as_deref()),
            deps: Arc::new(DepRoots::discover(&root)),
            verify: saved.verify,
            verify_env: resolve_env(&project),
            model,
            server: self.inner.config.llm.server.as_str(),
            thinking_budget: send_budget,
            reasoning_effort: send_effort,
            max_tool_calls,
            timeout_secs,
            resume: Some(Resume {
                history,
                instruction,
                run: state.runs,
                previous_status,
            }),
            context_window: None,
            web: crate::web::access(&self.inner.config.web, limits, project.web),
        };
        self.start(state, input);
        Ok(id)
    }

    /// The model a task runs on: the configured one, or a requested one this server may switch
    /// to and lists. Errors are meant for the cloud agent.
    async fn resolve_model(&self, requested: Option<&str>) -> Result<String, String> {
        let llm = &self.inner.config.llm;
        let Some(name) = plan_model(llm, requested)? else {
            return Ok(llm.model.clone());
        };
        let listed = tokio::time::timeout(Duration::from_secs(5), self.inner.backend.models())
            .await
            .map_err(|_| "cannot list the server's models: no answer within 5s".to_string())?
            .map_err(|e| format!("cannot list the server's models: {e}"))?;
        check_listed(&name, &listed)?;
        Ok(name)
    }

    /// Queue the (already saved) task and run it in the background: heartbeat, waiting
    /// for the project's turn, the run itself, and publishing its end.
    fn start(&self, state: TaskState, mut input: TaskInput) {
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
                // Learn the model's context window: the configured one, or a quick
                // question to the server; anything unavailable leaves it unknown.
                input.context_window = Some(worker.config.llm.context_length);
                if input.context_window == Some(0) {
                    input.context_window = tokio::time::timeout(
                        Duration::from_secs(5),
                        worker.backend.context_length(&input.model),
                    )
                    .await
                    .ok()
                    .flatten();
                }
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
}
