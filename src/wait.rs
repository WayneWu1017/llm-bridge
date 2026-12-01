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
    let start = Instant::now();
    let mut last = match store.load(id) {
        Ok(Some(s)) => s,
        Ok(None) => return Err(format!("unknown task id '{id}'")),
        Err(e) => return Err(format!("cannot read task '{id}': {e}")),
    };
    let mut watch = StaleWatch::new(confirm);
    loop {
        if !last.status.is_finished() && watch.dead(&last, now_secs()) {
            last = store
                .interrupt_if_unchanged(&last)
                .map_err(|e| format!("cannot update task '{id}': {e}"))?;
        }
        if last.status.is_finished() {
            return Ok(WaitEnd::Finished(last));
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
