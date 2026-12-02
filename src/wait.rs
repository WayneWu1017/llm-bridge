//! `llm-bridge wait`: block until a task ends, by reading its state file.
//!
//! The CLI runs as its own process (a background command of the cloud agent), so it
//! cannot see the MCP server's memory; the heartbeat in the state file tells whether
//! the server running the task is still alive.

use std::time::{Duration, Instant};

use crate::store::{StaleWatch, TaskState, TaskStore, now_secs};

#[derive(Debug)]
pub enum WaitEnd {
    /// The task ended (or its process is gone and it was marked interrupted).
    Finished(TaskState),
    /// `timeout` passed first; this is the last state read.
    TimedOut(TaskState),
}

/// What `wait_all_on_disk` ended with.
#[derive(Debug)]
pub struct WaitAll {
    /// The last state read of each task, in the order of the ids given.
    pub states: Vec<TaskState>,
    /// `timeout` passed while some task was still running.
    pub timed_out: bool,
}

/// Poll every task of `ids` each `poll` until all have ended or `timeout` passes. A stale
/// heartbeat must stay unchanged for `confirm` before that task is declared interrupted.
/// Errors, before waiting at all, when any id is unknown.
pub fn wait_all_on_disk(
    store: &TaskStore,
    ids: &[String],
    poll: Duration,
    timeout: Option<Duration>,
    confirm: Duration,
) -> Result<WaitAll, String> {
    let start = Instant::now();
    let mut states = Vec::new();
    let mut unknown = Vec::new();
    for id in ids {
        match store.load(id) {
            Ok(Some(s)) => states.push(s),
            Ok(None) => unknown.push(format!("'{id}'")),
            Err(e) => return Err(format!("cannot read task '{id}': {e}")),
        }
    }
    if !unknown.is_empty() {
        return Err(format!("unknown task id {}", unknown.join(", ")));
    }
    let mut watches: Vec<StaleWatch> = ids.iter().map(|_| StaleWatch::new(confirm)).collect();
    loop {
        for (state, watch) in states.iter_mut().zip(watches.iter_mut()) {
            if !state.status.is_finished() && watch.dead(state, now_secs()) {
                *state = store
                    .interrupt_if_unchanged(state)
                    .map_err(|e| format!("cannot update task '{}': {e}", state.id))?;
            }
        }
        if states.iter().all(|s| s.status.is_finished()) {
            return Ok(WaitAll {
                states,
                timed_out: false,
            });
        }
        if timeout.is_some_and(|t| start.elapsed() >= t) {
            return Ok(WaitAll {
                states,
                timed_out: true,
            });
        }
        std::thread::sleep(poll);
        for state in states.iter_mut().filter(|s| !s.status.is_finished()) {
            // A read can race with the server's write; just try again next round.
            if let Ok(Some(s)) = store.load(&state.id) {
                *state = s;
            }
        }
    }
}

/// Poll `id`'s state every `poll` until it ends or `timeout` passes. A stale heartbeat
/// must stay unchanged for `confirm` before the task is declared interrupted.
/// Errors only when the id is unknown at the first read.
pub fn wait_on_disk(
    store: &TaskStore,
    id: &str,
    poll: Duration,
    timeout: Option<Duration>,
    confirm: Duration,
) -> Result<WaitEnd, String> {
    let mut all = wait_all_on_disk(store, &[id.to_string()], poll, timeout, confirm)?;
    let state = all.states.remove(0);
    Ok(if all.timed_out {
        WaitEnd::TimedOut(state)
    } else {
        WaitEnd::Finished(state)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_all_reports_every_unknown_id() {
        let d = tempfile::tempdir().unwrap();
        let store = TaskStore::new(d.path()).unwrap();
        let err = wait_all_on_disk(
            &store,
            &["x1".to_string(), "y2".to_string()],
            Duration::from_millis(10),
            Some(Duration::from_millis(50)),
            Duration::ZERO,
        )
        .map(|_| ())
        .unwrap_err();
        assert!(err.contains("x1") && err.contains("y2"), "{err}");
    }
}
