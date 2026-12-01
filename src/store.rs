//! Task state, pre-write snapshots and revert, persisted under `<data_dir>/tasks/<id>/`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::progress::Progress;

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
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Manifest {
    finalized: bool,
    entries: Vec<ManifestEntry>,
}

#[derive(Debug, Clone)]
pub struct TaskStore {
    dir: PathBuf,
}

impl TaskStore {
    pub fn new(data_dir: &Path) -> io::Result<Self> {
        let dir = data_dir.join("tasks");
        std::fs::create_dir_all(&dir)?;
        Ok(TaskStore { dir })
    }

    fn task_dir(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    pub fn save(&self, s: &TaskState) -> io::Result<()> {
        let dir = self.task_dir(&s.id);
        std::fs::create_dir_all(&dir)?;
        write_json_atomic(&dir.join("state.json"), s)
    }

    pub fn load(&self, id: &str) -> io::Result<Option<TaskState>> {
        if !is_safe_id(id) {
            return Ok(None);
        }
        read_json(&self.task_dir(id).join("state.json"))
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
        let task_dir = self.task_dir(id);
        std::fs::create_dir_all(task_dir.join("snapshots"))?;
        let manifest = read_json(&task_dir.join("manifest.json"))?.unwrap_or_default();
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
        if !is_safe_id(id) {
            return Ok(report);
        }
        let task_dir = self.task_dir(id);
        let Some(manifest) = read_json::<Manifest>(&task_dir.join("manifest.json"))? else {
            return Ok(report);
        };
        for e in &manifest.entries {
            // Without finalize (interrupted task) there is no baseline to detect conflicts.
            if !force && manifest.finalized && hash_file(&e.abs)? != e.final_hash {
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
        }
    }

    #[test]
    fn old_state_without_heartbeat_loads_and_is_stale() {
        let (_d, p, store) = setup();
        let dir = store.task_dir("old1");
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
