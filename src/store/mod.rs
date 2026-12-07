//! Task state, pre-write snapshots and revert, persisted under `<project>/.llm-bridge/tasks/<id>/`.

mod io;
mod recorder;
mod state;
mod task_store;
#[cfg(test)]
mod tests;

pub use recorder::{RevertReport, TaskRecorder};
pub use state::*;
pub use task_store::TaskStore;
