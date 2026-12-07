//! Pre-write snapshots of a task's files, the manifest, and what revert reports.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::io::*;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RevertReport {
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
    pub skipped_conflicts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ManifestEntry {
    pub(super) rel: String,
    pub(super) abs: PathBuf,
    pub(super) existed: bool,
    pub(super) snapshot: Option<String>,
    pub(super) final_hash: Option<String>,
    /// The file was changed by someone else between two runs of the task.
    #[serde(default)]
    pub(super) outside_edit: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(super) struct Manifest {
    pub(super) finalized: bool,
    pub(super) entries: Vec<ManifestEntry>,
}

/// Records each file's original content before the task first writes it.
#[derive(Debug, Clone)]
pub struct TaskRecorder {
    pub(super) inner: Arc<Mutex<RecorderInner>>,
}

#[derive(Debug)]
pub(super) struct RecorderInner {
    pub(super) task_dir: PathBuf,
    pub(super) root: PathBuf,
    pub(super) manifest: Manifest,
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
