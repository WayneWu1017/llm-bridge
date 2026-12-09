//! File tools the local model can call.

pub mod glob;
pub mod grep;
pub mod read;
pub mod write;

use std::path::Path;

use crate::sandbox::{Sandbox, SandboxError};

pub const MAX_TOOL_OUTPUT_CHARS: usize = 32_000;
pub const MAX_READ_LINES: usize = 400;
/// `read_file` refuses a larger file unless it is given a line range.
pub const MAX_WHOLE_READ_BYTES: usize = 256 * 1024;
/// `delete_file` and `move_file` refuse a larger file (the snapshot copies it to disk).
pub const MAX_MOVE_BYTES: usize = 8 * 1024 * 1024;
/// `grep` inside a dependency stops after this many seconds.
pub const MAX_DEP_GREP_SECS: u64 = 10;
/// `grep` cuts a matching line longer than this (minified bundles, lockfiles).
pub const MAX_GREP_LINE_CHARS: usize = 300;
/// `glob` lists at most this many files; the rest is left to `path` or a longer pattern.
pub const MAX_GLOB_RESULTS: usize = 200;

/// Errors are shown to the model as tool results, so messages say what to do next.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error(transparent)]
    Sandbox(#[from] SandboxError),
    #[error("'{0}' looks like a binary file; it cannot be read as text")]
    Binary(String),
    #[error(
        "old_text matches {count} places; add more surrounding lines so it matches exactly once"
    )]
    NotUnique { count: usize },
    #[error("{0}")]
    NotFound(String),
    #[error("'{0}' already exists; use edit_file to change it")]
    Exists(String),
    #[error("{0}")]
    Invalid(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Cap a tool result at [`MAX_TOOL_OUTPUT_CHARS`] characters.
pub fn truncate_output(s: String) -> String {
    let total = s.chars().count();
    if total <= MAX_TOOL_OUTPUT_CHARS {
        return s;
    }
    let mut out: String = s.chars().take(MAX_TOOL_OUTPUT_CHARS).collect();
    out.push_str(&format!(
        "\n…[truncated, {} more chars]",
        total - MAX_TOOL_OUTPUT_CHARS
    ));
    out
}

/// True when the first 8 KiB contain a NUL byte.
pub(crate) fn looks_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8192)].contains(&0)
}

/// The walk `grep`, `glob` and `list_dir` share: hidden files stay out except `.gitignore`
/// itself, `.git` and the bridge dir are skipped, and inside a dependency the `.gitignore`
/// rules do not apply. Callers may add their own settings on the result.
pub(crate) fn project_walker(sb: &Sandbox, start: &Path, dep: bool) -> ignore::WalkBuilder {
    let sb_filter = sb.clone();
    let mut walk = ignore::WalkBuilder::new(start);
    walk.hidden(false)
        .filter_entry(move |e| e.file_name() != ".git" && !sb_filter.is_bridge_dir(e.path()));
    if dep {
        // A dependency's own .gitignore says nothing about what the model should see.
        walk.standard_filters(false);
    }
    walk
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_output_marks_cut() {
        let short = "abc".to_string();
        assert_eq!(truncate_output(short.clone()), short);
        let long = "é".repeat(MAX_TOOL_OUTPUT_CHARS + 10);
        let out = truncate_output(long);
        assert!(out.starts_with(&"é".repeat(100)));
        assert!(out.ends_with("[truncated, 10 more chars]"));
    }
}
