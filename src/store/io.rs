//! Small file helpers shared by the store.

use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::sandbox::BRIDGE_DIR;

/// `<root>/.llm-bridge/tasks/<id>`
pub(super) fn project_task_dir(root: &Path, id: &str) -> PathBuf {
    root.join(BRIDGE_DIR).join("tasks").join(id)
}

/// Task ids are generated hex strings; anything else must not become a path.
pub(super) fn is_safe_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

pub(super) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    // Per process: the owner and a waiter in another process may write the same file.
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&tmp, path)
}

pub(super) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn hash_file(path: &Path) -> io::Result<Option<String>> {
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
