//! `TaskStore`: where tasks live on disk, and how they are found, saved, and reverted.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::llm::ChatMessage;
use crate::sandbox::BRIDGE_DIR;

use super::io::*;
use super::recorder::*;
use super::state::*;

/// Where task data lives. New tasks go in `<project>/.llm-bridge/tasks/<id>/`; this
/// finds a task by id alone through (in order) the folders above `search_from`, the
/// global index `<data>/index/<id>`, and the pre-project layout `<data>/tasks/<id>/`.
#[derive(Debug, Clone)]
pub struct TaskStore {
    /// `<data>/tasks`: where tasks were kept before they moved into projects.
    legacy: PathBuf,
    /// `<data>/index`: one file per task id holding its project root.
    index: PathBuf,
    /// Also look in `.llm-bridge/tasks/<id>` of this folder and every folder above it.
    search_from: Option<PathBuf>,
}

impl TaskStore {
    pub fn new(data_dir: &Path) -> io::Result<Self> {
        // Nothing is created here: a sandboxed `wait` may be unable to create (or even
        // see) the data folder, and it only reads. The index folder appears on first write.
        Ok(TaskStore {
            legacy: data_dir.join("tasks"),
            index: data_dir.join("index"),
            search_from: None,
        })
    }

    /// Also search upward from `dir` (a sandboxed agent's working directory is inside
    /// the project even when the global data folder is hidden from it).
    pub fn with_search_from(mut self, dir: &Path) -> Self {
        self.search_from = Some(dir.to_path_buf());
        self
    }

    /// Every place `locate` looks for `id`, for error messages.
    pub fn searched_places(&self, id: &str) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self
            .search_from
            .iter()
            .flat_map(|d| d.ancestors())
            .map(|d| project_task_dir(d, id))
            .collect();
        out.push(self.index.join(id));
        out.push(self.legacy.join(id));
        out
    }

    /// The existing folder of task `id`, if there is one.
    pub(super) fn locate(&self, id: &str) -> Option<PathBuf> {
        if !is_safe_id(id) {
            return None;
        }
        let from_cwd = self
            .search_from
            .iter()
            .flat_map(|d| d.ancestors())
            .map(|d| project_task_dir(d, id))
            .find(|p| p.is_dir());
        from_cwd
            .or_else(|| {
                let root = std::fs::read_to_string(self.index.join(id)).ok()?;
                Some(project_task_dir(Path::new(root.trim()), id)).filter(|p| p.is_dir())
            })
            .or_else(|| Some(self.legacy.join(id)).filter(|p| p.is_dir()))
    }

    /// The folder of task `id`, created in `project_root` when it does not exist yet.
    fn locate_or_create(&self, id: &str, project_root: &Path) -> io::Result<PathBuf> {
        if let Some(dir) = self.locate(id) {
            return Ok(dir);
        }
        if !is_safe_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid task id '{id}'"),
            ));
        }
        let dir = project_task_dir(project_root, id);
        std::fs::create_dir_all(&dir)?;
        let ignore = project_root.join(BRIDGE_DIR).join(".gitignore");
        if !ignore.exists() {
            std::fs::write(&ignore, "*\n")?;
        }
        std::fs::create_dir_all(&self.index)?;
        std::fs::write(
            self.index.join(id),
            project_root.to_string_lossy().as_bytes(),
        )?;
        Ok(dir)
    }

    pub fn save(&self, s: &TaskState) -> io::Result<()> {
        let dir = self.locate_or_create(&s.id, &s.project_root)?;
        write_json_atomic(&dir.join("state.json"), s)
    }

    pub fn load(&self, id: &str) -> io::Result<Option<TaskState>> {
        match self.locate(id) {
            Some(dir) => read_json(&dir.join("state.json")),
            None => Ok(None),
        }
    }

    pub fn save_input(&self, id: &str, input: &SavedInput) -> io::Result<()> {
        match self.locate(id) {
            Some(dir) => write_json_atomic(&dir.join("input.json"), input),
            None => Err(io::Error::new(io::ErrorKind::NotFound, "unknown task")),
        }
    }

    pub fn load_input(&self, id: &str) -> io::Result<Option<SavedInput>> {
        match self.locate(id) {
            Some(dir) => read_json(&dir.join("input.json")),
            None => Ok(None),
        }
    }

    /// Claim the right to start run `run` of the task: true for exactly one caller, even
    /// across processes (an exclusive file create).
    pub fn claim_run(&self, id: &str, run: u32) -> io::Result<bool> {
        let Some(dir) = self.locate(id) else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "unknown task"));
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(format!("run-{run}.claim")))
        {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Give a claim back (the run could not be started after all).
    pub fn release_run(&self, id: &str, run: u32) {
        if let Some(dir) = self.locate(id) {
            let _ = std::fs::remove_file(dir.join(format!("run-{run}.claim")));
        }
    }

    /// Append `msgs` to the task's conversation (`messages.jsonl`, one message per line).
    /// A half-written last line left by a crash is cut off first, so the new batch never
    /// glues onto it.
    pub fn append_messages(&self, id: &str, msgs: &[ChatMessage]) -> io::Result<()> {
        use std::io::Write;
        let Some(dir) = self.locate(id) else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "unknown task"));
        };
        let path = dir.join("messages.jsonl");
        if let Ok(old) = std::fs::read(&path)
            && old.last().is_some_and(|b| *b != b'\n')
        {
            let keep = old.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)?
                .set_len(keep as u64)?;
        }
        let mut text = String::new();
        for m in msgs {
            text.push_str(&serde_json::to_string(m)?);
            text.push('\n');
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        f.write_all(text.as_bytes())
    }

    /// The saved conversation, up to the last point where every tool call has its result;
    /// None when the task never saved one. A half-written last line (a crash mid-write)
    /// is ignored; a broken line anywhere else is an error.
    pub fn load_messages(&self, id: &str) -> io::Result<Option<Vec<ChatMessage>>> {
        let Some(dir) = self.locate(id) else {
            return Ok(None);
        };
        let text = match std::fs::read_to_string(dir.join("messages.jsonl")) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let mut msgs = Vec::with_capacity(lines.len());
        for (i, l) in lines.iter().enumerate() {
            match serde_json::from_str::<ChatMessage>(l) {
                Ok(m) => msgs.push(m),
                Err(_) if i + 1 == lines.len() => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Some(consistent_prefix(msgs)))
    }

    /// Interrupt the task only if its file still holds what the caller judged dead;
    /// if the owner wrote meanwhile, return that newer state and write nothing.
    pub fn interrupt_if_unchanged(&self, seen: &TaskState) -> io::Result<TaskState> {
        if let Some(current) = self.load(&seen.id)?
            && (current.status != seen.status || current.heartbeat_at != seen.heartbeat_at)
        {
            return Ok(current);
        }
        self.interrupt(seen.clone())
    }

    /// Mark a task whose process is gone as interrupted, and save that.
    pub fn interrupt(&self, mut s: TaskState) -> io::Result<TaskState> {
        s.status = TaskStatus::Interrupted;
        s.report = Some(format!(
            "task: {}\nstatus: interrupted\nnote: the llm-bridge session running this task ended before it finished. \
Changes made so far are kept; use revert_task to undo them.",
            s.id
        ));
        self.save(&s)?;
        Ok(s)
    }

    pub fn recorder(&self, id: &str, project_root: &Path) -> io::Result<TaskRecorder> {
        let task_dir = self.locate_or_create(id, project_root)?;
        std::fs::create_dir_all(task_dir.join("snapshots"))?;
        let mut manifest: Manifest =
            read_json(&task_dir.join("manifest.json"))?.unwrap_or_default();
        if manifest.finalized {
            // A continued run starts again: until it finalizes there is no baseline to
            // detect later edits against. Remember what was changed in between, so
            // revert keeps warning about those files.
            for e in manifest.entries.iter_mut() {
                if hash_file(&e.abs)? != e.final_hash {
                    e.outside_edit = true;
                }
            }
            manifest.finalized = false;
            write_json_atomic(&task_dir.join("manifest.json"), &manifest)?;
        }
        Ok(TaskRecorder {
            inner: Arc::new(Mutex::new(RecorderInner {
                task_dir,
                root: project_root.to_path_buf(),
                manifest,
            })),
        })
    }

    pub fn revert(&self, id: &str, force: bool) -> io::Result<RevertReport> {
        let mut report = RevertReport::default();
        let Some(task_dir) = self.locate(id) else {
            return Ok(report);
        };
        let Some(manifest) = read_json::<Manifest>(&task_dir.join("manifest.json"))? else {
            return Ok(report);
        };
        for e in &manifest.entries {
            // Without finalize (interrupted task) there is no baseline to detect conflicts.
            let changed_since = manifest.finalized && hash_file(&e.abs)? != e.final_hash;
            if !force && (e.outside_edit || changed_since) {
                report.skipped_conflicts.push(e.rel.clone());
                continue;
            }
            match &e.snapshot {
                Some(snap) if e.existed => {
                    if let Some(parent) = e.abs.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::copy(task_dir.join("snapshots").join(snap), &e.abs)?;
                    report.restored.push(e.rel.clone());
                }
                _ => {
                    if e.abs.exists() {
                        std::fs::remove_file(&e.abs)?;
                    }
                    report.deleted.push(e.rel.clone());
                }
            }
        }
        Ok(report)
    }
}

/// The longest start of `msgs` in which every assistant tool call has its tool result
/// before anything else follows (what the model server accepts as a history).
fn consistent_prefix(mut msgs: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let mut pending: Vec<String> = Vec::new();
    let mut ok_len = 0;
    for (i, m) in msgs.iter().enumerate() {
        if m.role == "tool" {
            let Some(at) = m
                .tool_call_id
                .as_ref()
                .and_then(|id| pending.iter().position(|p| p == id))
            else {
                break;
            };
            pending.remove(at);
        } else {
            if !pending.is_empty() {
                break;
            }
            if let Some(calls) = &m.tool_calls {
                pending = calls.iter().map(|c| c.id.clone()).collect();
            }
        }
        if pending.is_empty() {
            ok_len = i + 1;
        }
    }
    msgs.truncate(ok_len);
    msgs
}
