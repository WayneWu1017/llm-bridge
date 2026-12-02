//! Task state, pre-write snapshots and revert, persisted under `<project>/.llm-bridge/tasks/<id>/`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::llm::ChatMessage;
use crate::progress::Progress;
use crate::sandbox::BRIDGE_DIR;

pub type TaskId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Running,
    Success,
    VerifyFailed,
    GaveUp,
    Error,
    Cancelled,
    Interrupted,
}

impl TaskStatus {
    pub fn is_finished(self) -> bool {
        !matches!(self, TaskStatus::Queued | TaskStatus::Running)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Queued => "queued",
            TaskStatus::Running => "running",
            TaskStatus::Success => "success",
            TaskStatus::VerifyFailed => "verify_failed",
            TaskStatus::GaveUp => "gave_up",
            TaskStatus::Error => "error",
            TaskStatus::Cancelled => "cancelled",
            TaskStatus::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskState {
    pub id: TaskId,
    pub project_root: PathBuf,
    pub task: String,
    pub status: TaskStatus,
    pub report: Option<String>,
    pub pid: u32,
    pub created_at: u64,
    /// Unix seconds of the owning process's last write while the task was unfinished.
    /// Missing in files written before heartbeats existed (reads as 0 = stale).
    #[serde(default)]
    pub heartbeat_at: u64,
    /// Last known progress, written with each heartbeat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    /// How many times the task has been started: 1, plus one per `continue_task`.
    #[serde(default = "first_run")]
    pub runs: u32,
}

fn first_run() -> u32 {
    1
}

/// What `continue_task` needs to start a task again, saved when it is first delegated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedInput {
    pub task: String,
    pub files: Vec<String>,
    pub verify: Option<String>,
    pub reasoning_effort: Option<String>,
    pub max_tool_calls: u32,
    pub timeout_secs: u64,
}

/// The owning process rewrites an unfinished task's state this often.
pub const HEARTBEAT_SECS: u64 = 15;
/// An unfinished task whose heartbeat is older than this has lost its process.
pub const STALE_SECS: u64 = 60;

/// A waiter declares a stale task dead only after its heartbeat stayed unchanged this
/// long in its own observation; longer than [`HEARTBEAT_SECS`], so an owner that was
/// merely suspended (sleep/resume, a clock jump) gets to write again first.
pub const STALE_CONFIRM_SECS: u64 = 20;

/// True for an unfinished task whose owner stopped writing heartbeats.
pub fn is_stale(s: &TaskState, now: u64) -> bool {
    !s.status.is_finished() && now.saturating_sub(s.heartbeat_at) > STALE_SECS
}

/// Tracks one task's heartbeat across polls to decide when it is really dead.
pub struct StaleWatch {
    confirm: std::time::Duration,
    seen: Option<(u64, std::time::Instant)>,
}

impl StaleWatch {
    pub fn new(confirm: std::time::Duration) -> Self {
        StaleWatch {
            confirm,
            seen: None,
        }
    }

    /// True once `s` has been stale with the same heartbeat for the whole confirm window.
    pub fn dead(&mut self, s: &TaskState, now: u64) -> bool {
        if !is_stale(s, now) {
            self.seen = None;
            return false;
        }
        match self.seen {
            Some((beat, since)) if beat == s.heartbeat_at => since.elapsed() >= self.confirm,
            _ => {
                self.seen = Some((s.heartbeat_at, std::time::Instant::now()));
                self.confirm.is_zero()
            }
        }
    }
}

pub fn new_task_id() -> TaskId {
    uuid::Uuid::now_v7().simple().to_string()
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RevertReport {
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
    pub skipped_conflicts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManifestEntry {
    rel: String,
    abs: PathBuf,
    existed: bool,
    snapshot: Option<String>,
    final_hash: Option<String>,
    /// The file was changed by someone else between two runs of the task.
    #[serde(default)]
    outside_edit: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Manifest {
    finalized: bool,
    entries: Vec<ManifestEntry>,
}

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
    fn locate(&self, id: &str) -> Option<PathBuf> {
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

/// `<root>/.llm-bridge/tasks/<id>`
fn project_task_dir(root: &Path, id: &str) -> PathBuf {
    root.join(BRIDGE_DIR).join("tasks").join(id)
}

/// Task ids are generated hex strings; anything else must not become a path.
fn is_safe_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    // Per process: the owner and a waiter in another process may write the same file.
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&tmp, path)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn hash_file(path: &Path) -> io::Result<Option<String>> {
    use sha2::{Digest, Sha256};
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(
            Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Records each file's original content before the task first writes it.
#[derive(Debug, Clone)]
pub struct TaskRecorder {
    inner: Arc<Mutex<RecorderInner>>,
}

#[derive(Debug)]
struct RecorderInner {
    task_dir: PathBuf,
    root: PathBuf,
    manifest: Manifest,
}

impl TaskRecorder {
    pub fn before_write(&self, abs: &Path) -> io::Result<()> {
        let mut inner = self.inner.lock().expect("recorder lock");
        if inner.manifest.entries.iter().any(|e| e.abs == abs) {
            return Ok(());
        }
        let existed = abs.exists();
        let snapshot = if existed {
            let name = inner.manifest.entries.len().to_string();
            std::fs::copy(abs, inner.task_dir.join("snapshots").join(&name))?;
            Some(name)
        } else {
            None
        };
        let rel = abs
            .strip_prefix(&inner.root)
            .unwrap_or(abs)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        inner.manifest.entries.push(ManifestEntry {
            rel,
            abs: abs.to_path_buf(),
            existed,
            snapshot,
            final_hash: None,
            outside_edit: false,
        });
        inner.save_manifest()
    }

    pub fn finalize(&self) -> io::Result<()> {
        let mut inner = self.inner.lock().expect("recorder lock");
        for e in inner.manifest.entries.iter_mut() {
            e.final_hash = hash_file(&e.abs)?;
        }
        inner.manifest.finalized = true;
        inner.save_manifest()
    }

    /// `(abs path, existed before the task, original bytes)` for every touched file.
    pub fn touched(&self) -> Vec<(PathBuf, bool, Option<Vec<u8>>)> {
        let inner = self.inner.lock().expect("recorder lock");
        inner
            .manifest
            .entries
            .iter()
            .map(|e| {
                let original = e
                    .snapshot
                    .as_ref()
                    .and_then(|s| std::fs::read(inner.task_dir.join("snapshots").join(s)).ok());
                (e.abs.clone(), e.existed, original)
            })
            .collect()
    }
}

impl RecorderInner {
    fn save_manifest(&self) -> io::Result<()> {
        write_json_atomic(&self.task_dir.join("manifest.json"), &self.manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, tempfile::TempDir, TaskStore) {
        let data = tempfile::tempdir().unwrap();
        let proj = tempfile::tempdir().unwrap();
        let store = TaskStore::new(data.path()).unwrap();
        (data, proj, store)
    }

    fn state(id: &str, root: &Path) -> TaskState {
        TaskState {
            id: id.into(),
            project_root: root.into(),
            task: "do it".into(),
            status: TaskStatus::Running,
            report: None,
            pid: 7,
            created_at: 1,
            heartbeat_at: 0,
            progress: None,
            runs: 1,
        }
    }

    #[test]
    fn old_state_without_heartbeat_loads_and_is_stale() {
        let (d, p, store) = setup();
        let dir = d.path().join("tasks/old1");
        std::fs::create_dir_all(&dir).unwrap();
        let json = serde_json::json!({
            "id": "old1", "project_root": p.path(), "task": "x",
            "status": "running", "report": null, "pid": 7, "created_at": 1
        });
        std::fs::write(dir.join("state.json"), json.to_string()).unwrap();
        let s = store.load("old1").unwrap().unwrap();
        assert_eq!(s.heartbeat_at, 0);
        assert!(s.progress.is_none());
        assert!(is_stale(&s, now_secs()));
    }

    #[test]
    fn new_task_lives_in_the_project() {
        let (d, p, store) = setup();
        store.save(&state("t1", p.path())).unwrap();
        assert!(p.path().join(".llm-bridge/tasks/t1/state.json").is_file());
        assert_eq!(
            std::fs::read_to_string(p.path().join(".llm-bridge/.gitignore")).unwrap(),
            "*
"
        );
        assert!(!d.path().join("tasks").exists());
    }

    #[test]
    fn gitignore_is_not_overwritten() {
        let (_d, p, store) = setup();
        std::fs::create_dir_all(p.path().join(".llm-bridge")).unwrap();
        std::fs::write(p.path().join(".llm-bridge/.gitignore"), "custom\n").unwrap();
        store.save(&state("t1", p.path())).unwrap();
        assert_eq!(
            std::fs::read_to_string(p.path().join(".llm-bridge/.gitignore")).unwrap(),
            "custom
"
        );
    }

    #[test]
    fn other_store_finds_task_through_the_index() {
        let (d, p, a) = setup();
        a.save(&state("t2", p.path())).unwrap();
        let b = TaskStore::new(d.path()).unwrap();
        assert_eq!(b.load("t2").unwrap().unwrap().id, "t2");
    }

    #[test]
    fn legacy_global_task_is_found_and_updated_in_place() {
        let (d, p, store) = setup();
        let dir = d.path().join("tasks/leg1");
        std::fs::create_dir_all(&dir).unwrap();
        let json = serde_json::json!({
            "id": "leg1", "project_root": p.path(), "task": "x",
            "status": "running", "report": null, "pid": 7, "created_at": 1
        });
        std::fs::write(dir.join("state.json"), json.to_string()).unwrap();
        let s = store.load("leg1").unwrap().unwrap();
        store.interrupt(s).unwrap();
        let raw = std::fs::read_to_string(dir.join("state.json")).unwrap();
        assert!(raw.contains("interrupted"), "{raw}");
        assert!(!p.path().join(".llm-bridge").exists());
    }

    #[test]
    fn search_from_finds_project_state_without_index() {
        let (_d, p, a) = setup();
        a.save(&state("t3", p.path())).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let sub = p.path().join("sub/dir");
        std::fs::create_dir_all(&sub).unwrap();
        let b = TaskStore::new(elsewhere.path())
            .unwrap()
            .with_search_from(&sub);
        assert_eq!(b.load("t3").unwrap().unwrap().id, "t3");
        let plain = TaskStore::new(elsewhere.path()).unwrap();
        assert!(plain.load("t3").unwrap().is_none());
    }

    #[test]
    fn searched_places_names_every_lookup() {
        let (d, p, _s) = setup();
        let sub = p.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let store = TaskStore::new(d.path()).unwrap().with_search_from(&sub);
        let places: Vec<String> = store
            .searched_places("zz")
            .iter()
            .map(|x| x.display().to_string())
            .collect();
        let text = places.join("\n");
        assert!(text.contains(".llm-bridge"), "{text}");
        assert!(text.contains("index"), "{text}");
        assert!(text.contains("tasks"), "{text}");
    }

    #[test]
    fn recorder_writes_into_the_project() {
        let (_d, p, store) = setup();
        store.save(&state("t4", p.path())).unwrap();
        let f = p.path().join("a.txt");
        std::fs::write(&f, "one").unwrap();
        let rec = store.recorder("t4", p.path()).unwrap();
        rec.before_write(&f).unwrap();
        assert!(
            p.path()
                .join(".llm-bridge/tasks/t4/manifest.json")
                .is_file()
        );
        assert!(p.path().join(".llm-bridge/tasks/t4/snapshots/0").is_file());
    }

    #[test]
    fn staleness_rules() {
        let (_d, p, _store) = setup();
        let now = 10_000;
        let mut s = state("t", p.path());
        s.heartbeat_at = now - STALE_SECS;
        assert!(!is_stale(&s, now));
        s.heartbeat_at = now - STALE_SECS - 1;
        assert!(is_stale(&s, now));
        s.status = TaskStatus::Success;
        assert!(!is_stale(&s, now));
    }

    /// Review fix #2: the owner wrote again after we read: do not overwrite its state.
    #[test]
    fn interrupt_if_unchanged_skips_a_changed_state() {
        let (_d, p, store) = setup();
        let mut seen = state("t8", p.path());
        seen.heartbeat_at = 100;
        store.save(&seen).unwrap();
        let mut fresh = seen.clone();
        fresh.heartbeat_at = 200;
        store.save(&fresh).unwrap();
        let out = store.interrupt_if_unchanged(&seen).unwrap();
        assert_eq!(out.status, TaskStatus::Running);
        assert_eq!(out.heartbeat_at, 200);
        assert_eq!(
            store.load("t8").unwrap().unwrap().status,
            TaskStatus::Running
        );
        // Unchanged since we read it: now it is interrupted.
        let out = store.interrupt_if_unchanged(&fresh).unwrap();
        assert_eq!(out.status, TaskStatus::Interrupted);
    }

    #[test]
    fn stale_watch_needs_a_steady_stale_heartbeat() {
        let (_d, p, _store) = setup();
        let now = 10_000;
        let mut s = state("t", p.path());
        s.heartbeat_at = now - 120;
        let mut quick = StaleWatch::new(std::time::Duration::ZERO);
        assert!(quick.dead(&s, now));
        let mut slow = StaleWatch::new(std::time::Duration::from_millis(150));
        assert!(!slow.dead(&s, now));
        std::thread::sleep(std::time::Duration::from_millis(200));
        // A new heartbeat restarts the observation, even if it is stale too.
        let mut moved = s.clone();
        moved.heartbeat_at = now - 100;
        assert!(!slow.dead(&moved, now));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(slow.dead(&moved, now));
        // A fresh heartbeat is never dead.
        moved.heartbeat_at = now;
        assert!(!slow.dead(&moved, now));
    }

    /// Review fix #3: an edit made by someone else between two runs stays a revert conflict.
    #[test]
    fn outside_edit_between_runs_is_still_a_revert_conflict() {
        let (_d, p, store) = setup();
        let (hand, task) = (p.path().join("hand.txt"), p.path().join("task.txt"));
        std::fs::write(&hand, "before").unwrap();
        std::fs::write(&task, "before").unwrap();
        let rec = store.recorder("t1", p.path()).unwrap();
        rec.before_write(&hand).unwrap();
        rec.before_write(&task).unwrap();
        std::fs::write(&hand, "run 1").unwrap();
        std::fs::write(&task, "run 1").unwrap();
        rec.finalize().unwrap();
        // The cloud agent fixes one file by hand before continuing.
        std::fs::write(&hand, "hand fix").unwrap();
        let rec2 = store.recorder("t1", p.path()).unwrap();
        std::fs::write(&task, "run 2").unwrap();
        rec2.finalize().unwrap();

        let r = store.revert("t1", false).unwrap();
        assert_eq!(r.skipped_conflicts, vec!["hand.txt".to_string()], "{r:?}");
        assert_eq!(r.restored, vec!["task.txt".to_string()], "{r:?}");
        assert_eq!(std::fs::read_to_string(&hand).unwrap(), "hand fix");
        assert_eq!(std::fs::read_to_string(&task).unwrap(), "before");
        let r = store.revert("t1", true).unwrap();
        assert!(r.restored.contains(&"hand.txt".to_string()), "{r:?}");
        assert_eq!(std::fs::read_to_string(&hand).unwrap(), "before");
    }

    #[test]
    fn claim_run_is_exclusive_and_can_be_released() {
        let (_d, p, store) = setup();
        store.save(&state("c1", p.path())).unwrap();
        assert!(store.claim_run("c1", 2).unwrap());
        assert!(!store.claim_run("c1", 2).unwrap());
        assert!(store.claim_run("c1", 3).unwrap());
        store.release_run("c1", 2);
        assert!(store.claim_run("c1", 2).unwrap());
    }

    #[test]
    fn messages_roundtrip_and_append() {
        let (_d, p, store) = setup();
        store.save(&state("m1", p.path())).unwrap();
        assert!(store.load_messages("m1").unwrap().is_none());
        store
            .append_messages("m1", &[ChatMessage::system("s"), ChatMessage::user("u")])
            .unwrap();
        store
            .append_messages(
                "m1",
                &[tool_call_msg("c1"), ChatMessage::tool_result("c1", "r")],
            )
            .unwrap();
        let got = store.load_messages("m1").unwrap().unwrap();
        assert_eq!(
            got,
            vec![
                ChatMessage::system("s"),
                ChatMessage::user("u"),
                tool_call_msg("c1"),
                ChatMessage::tool_result("c1", "r")
            ]
        );
    }

    fn tool_call_msg(id: &str) -> ChatMessage {
        ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(vec![crate::llm::ToolCall {
                id: id.into(),
                kind: "function".into(),
                function: crate::llm::FunctionCall {
                    name: "read_file".into(),
                    arguments: "{}".into(),
                },
            }]),
            tool_call_id: None,
        }
    }

    fn write_lines(store: &TaskStore, id: &str, raw: &str) {
        std::fs::write(store.locate(id).unwrap().join("messages.jsonl"), raw).unwrap();
    }

    fn line(m: &ChatMessage) -> String {
        format!(
            "{}
",
            serde_json::to_string(m).unwrap()
        )
    }

    /// Review fix #4: a crash can leave half a line at the end of the saved conversation.
    #[test]
    fn load_messages_ignores_a_partial_last_line() {
        let (_d, p, store) = setup();
        store.save(&state("p1", p.path())).unwrap();
        let raw = format!(
            "{}{}{{\"role\":\"assi",
            line(&ChatMessage::system("s")),
            line(&ChatMessage::user("u"))
        );
        write_lines(&store, "p1", &raw);
        let got = store.load_messages("p1").unwrap().unwrap();
        assert_eq!(got, vec![ChatMessage::system("s"), ChatMessage::user("u")]);
    }

    #[test]
    fn load_messages_cuts_back_to_a_consistent_point() {
        let (_d, p, store) = setup();
        store.save(&state("p2", p.path())).unwrap();
        let raw = format!(
            "{}{}{}{}{}",
            line(&ChatMessage::system("s")),
            line(&ChatMessage::user("u")),
            line(&tool_call_msg("c1")),
            line(&ChatMessage::tool_result("c1", "r")),
            line(&tool_call_msg("c2")), // its result never made it to disk
        );
        write_lines(&store, "p2", &raw);
        let got = store.load_messages("p2").unwrap().unwrap();
        assert_eq!(got.len(), 4, "{got:?}");
        assert_eq!(got.last().unwrap().role, "tool");
    }

    #[test]
    fn load_messages_still_fails_on_a_bad_line_in_the_middle() {
        let (_d, p, store) = setup();
        store.save(&state("p3", p.path())).unwrap();
        let raw = format!(
            "{}garbage
{}",
            line(&ChatMessage::system("s")),
            line(&ChatMessage::user("u"))
        );
        write_lines(&store, "p3", &raw);
        assert!(store.load_messages("p3").is_err());
    }

    #[test]
    fn append_after_a_partial_line_does_not_glue_onto_it() {
        let (_d, p, store) = setup();
        store.save(&state("p4", p.path())).unwrap();
        let raw = format!("{}{{\"role\":\"use", line(&ChatMessage::system("s")));
        write_lines(&store, "p4", &raw);
        store
            .append_messages("p4", &[ChatMessage::user("u")])
            .unwrap();
        let got = store.load_messages("p4").unwrap().unwrap();
        assert_eq!(got, vec![ChatMessage::system("s"), ChatMessage::user("u")]);
    }

    #[test]
    fn input_roundtrip() {
        let (_d, p, store) = setup();
        store.save(&state("i1", p.path())).unwrap();
        assert!(store.load_input("i1").unwrap().is_none());
        let input = SavedInput {
            task: "t".into(),
            files: vec!["a".into()],
            verify: Some("make".into()),
            reasoning_effort: Some("low".into()),
            max_tool_calls: 15,
            timeout_secs: 600,
        };
        store.save_input("i1", &input).unwrap();
        assert_eq!(store.load_input("i1").unwrap(), Some(input));
    }

    #[test]
    fn old_state_without_runs_reads_as_one() {
        let (d, p, store) = setup();
        let dir = d.path().join("tasks/r1");
        std::fs::create_dir_all(&dir).unwrap();
        let json = serde_json::json!({
            "id": "r1", "project_root": p.path(), "task": "x",
            "status": "success", "report": "r", "pid": 7, "created_at": 1
        });
        std::fs::write(dir.join("state.json"), json.to_string()).unwrap();
        assert_eq!(store.load("r1").unwrap().unwrap().runs, 1);
    }

    #[test]
    fn recorder_reopen_unfinalizes() {
        let (_d, p, store) = setup();
        let f = p.path().join("a.txt");
        std::fs::write(&f, "before").unwrap();
        let rec = store.recorder("t1", p.path()).unwrap();
        rec.before_write(&f).unwrap();
        std::fs::write(&f, "run 1 edit").unwrap();
        rec.finalize().unwrap();
        // A second run starts and changes the file again, then dies without finalizing.
        let _rec2 = store.recorder("t1", p.path()).unwrap();
        std::fs::write(&f, "run 2 edit").unwrap();
        let r = store.revert("t1", false).unwrap();
        assert_eq!(r.restored, vec!["a.txt".to_string()], "{r:?}");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "before");
    }

    #[test]
    fn interrupt_marks_and_saves() {
        let (_d, p, store) = setup();
        let s = state("t9", p.path());
        store.save(&s).unwrap();
        let out = store.interrupt(s).unwrap();
        assert_eq!(out.status, TaskStatus::Interrupted);
        assert!(out.report.as_deref().unwrap().contains("revert_task"));
        assert_eq!(
            store.load("t9").unwrap().unwrap().status,
            TaskStatus::Interrupted
        );
    }

    #[test]
    fn save_load_roundtrip() {
        let (_d, p, store) = setup();
        let mut s = state("t1", p.path());
        store.save(&s).unwrap();
        s.status = TaskStatus::Success;
        s.report = Some("ok".into());
        store.save(&s).unwrap();
        let back = store.load("t1").unwrap().unwrap();
        assert_eq!(back.status, TaskStatus::Success);
        assert_eq!(back.report.as_deref(), Some("ok"));
        assert!(store.load("missing").unwrap().is_none());
    }

    #[test]
    fn before_write_snapshots_once() {
        let (_d, p, store) = setup();
        let f = p.path().join("a.txt");
        std::fs::write(&f, "original").unwrap();
        let rec = store.recorder("t1", p.path()).unwrap();
        rec.before_write(&f).unwrap();
        std::fs::write(&f, "first edit").unwrap();
        rec.before_write(&f).unwrap();
        std::fs::write(&f, "second edit").unwrap();
        rec.finalize().unwrap();
        let r = store.revert("t1", false).unwrap();
        assert_eq!(r.restored, vec!["a.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "original");
    }

    #[test]
    fn revert_restores_and_deletes_new() {
        let (_d, p, store) = setup();
        let changed = p.path().join("a.txt");
        let created = p.path().join("sub/new.txt");
        std::fs::write(&changed, "before").unwrap();
        let rec = store.recorder("t1", p.path()).unwrap();
        rec.before_write(&changed).unwrap();
        std::fs::write(&changed, "after").unwrap();
        rec.before_write(&created).unwrap();
        std::fs::create_dir_all(created.parent().unwrap()).unwrap();
        std::fs::write(&created, "new").unwrap();
        rec.finalize().unwrap();

        let touched = rec.touched();
        assert_eq!(touched.len(), 2);
        assert_eq!(touched[0].2.as_deref(), Some(b"before".as_slice()));
        assert!(!touched[1].1);

        let r = store.revert("t1", false).unwrap();
        assert_eq!(r.restored, vec!["a.txt".to_string()]);
        assert_eq!(r.deleted, vec!["sub/new.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(&changed).unwrap(), "before");
        assert!(!created.exists());
    }

    #[test]
    fn revert_skips_files_changed_after_finalize() {
        let (_d, p, store) = setup();
        let f = p.path().join("a.txt");
        std::fs::write(&f, "before").unwrap();
        let rec = store.recorder("t1", p.path()).unwrap();
        rec.before_write(&f).unwrap();
        std::fs::write(&f, "task edit").unwrap();
        rec.finalize().unwrap();
        std::fs::write(&f, "someone else").unwrap();
        let r = store.revert("t1", false).unwrap();
        assert_eq!(r.skipped_conflicts, vec!["a.txt".to_string()]);
        assert!(r.restored.is_empty());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "someone else");
    }

    #[test]
    fn revert_force_overwrites_conflicts() {
        let (_d, p, store) = setup();
        let f = p.path().join("a.txt");
        std::fs::write(&f, "before").unwrap();
        let rec = store.recorder("t1", p.path()).unwrap();
        rec.before_write(&f).unwrap();
        std::fs::write(&f, "task edit").unwrap();
        rec.finalize().unwrap();
        std::fs::write(&f, "someone else").unwrap();
        let r = store.revert("t1", true).unwrap();
        assert_eq!(r.restored, vec!["a.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "before");
    }

    #[test]
    fn revert_without_snapshots_is_empty() {
        let (_d, p, store) = setup();
        store.save(&state("t1", p.path())).unwrap();
        assert_eq!(store.revert("t1", false).unwrap(), RevertReport::default());
    }
}
