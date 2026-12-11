//! Looking at and controlling tasks: wait, cancel, revert, progress.

use std::sync::Arc;
use std::time::Duration;

use crate::progress::Progress;
use crate::store::{RevertReport, StaleWatch, TaskState, TaskStatus, is_stale, now_secs};

use super::*;

impl TaskManager {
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

    /// Tasks of this session that wait for an answer to their question, so a caller that
    /// lost the task id can still find it.
    pub fn paused(&self) -> Vec<TaskState> {
        let ids: Vec<String> = self
            .inner
            .tasks
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, h)| h.state.borrow().status == TaskStatus::NeedsInput)
            .map(|(id, _)| id.clone())
            .collect();
        // Read again: another session may have answered one since.
        ids.iter()
            .filter_map(|id| self.current_state(id).ok())
            .filter(|s| s.status == TaskStatus::NeedsInput)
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
    pub(super) fn retire(&self, id: &str) {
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

    pub(super) fn current_state(&self, id: &str) -> Result<TaskState, String> {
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

    pub(super) fn project_lock(&self, root: &std::path::Path) -> Arc<tokio::sync::Mutex<()>> {
        self.inner
            .project_locks
            .lock()
            .unwrap()
            .entry(root.to_path_buf())
            .or_default()
            .clone()
    }
}
