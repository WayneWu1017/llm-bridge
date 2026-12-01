//! `llm-bridge wait`: block until a task ends, by reading its state file.
//!
//! The CLI runs as its own process (a background command of the cloud agent), so it
//! cannot see the MCP server's memory; the heartbeat in the state file tells whether
//! the server running the task is still alive.

use std::time::{Duration, Instant};

use crate::store::{TaskState, TaskStore, is_stale, now_secs};

#[derive(Debug)]
pub enum WaitEnd {
    /// The task ended (or its process is gone and it was marked interrupted).
    Finished(TaskState),
    /// `timeout` passed first; this is the last state read.
    TimedOut(TaskState),
}

/// Poll `id`'s state every `poll` until it ends or `timeout` passes.
/// Errors only when the id is unknown at the first read.
pub fn wait_on_disk(
    store: &TaskStore,
    id: &str,
    poll: Duration,
    timeout: Option<Duration>,
) -> Result<WaitEnd, String> {
    let start = Instant::now();
    let mut last = match store.load(id) {
        Ok(Some(s)) => s,
        Ok(None) => return Err(format!("unknown task id '{id}'")),
        Err(e) => return Err(format!("cannot read task '{id}': {e}")),
    };
    loop {
        if last.status.is_finished() {
            return Ok(WaitEnd::Finished(last));
        }
        if is_stale(&last, now_secs()) {
            let state = store
                .interrupt(last)
                .map_err(|e| format!("cannot update task '{id}': {e}"))?;
            return Ok(WaitEnd::Finished(state));
        }
        if timeout.is_some_and(|t| start.elapsed() >= t) {
            return Ok(WaitEnd::TimedOut(last));
        }
        std::thread::sleep(poll);
        // A read can race with the server's write; just try again next round.
        if let Ok(Some(s)) = store.load(id) {
            last = s;
        }
    }
}
