//! The compact result text returned to the cloud agent.

use std::path::PathBuf;
use std::time::Duration;

use crate::sandbox::Sandbox;
use crate::store::TaskStatus;
use crate::verify::VerifyResult;

/// Diffs are attached only when all of them together fit in this many lines.
pub const MAX_INLINE_DIFF_LINES: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub rel: String,
    pub added: usize,
    pub removed: usize,
    /// Unified diff with 3 lines of context.
    pub diff: String,
}

#[derive(Debug, Clone, Default)]
pub struct RunStats {
    pub tool_calls: u32,
    pub verify_attempts: u32,
    pub elapsed: Duration,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

/// Compare each touched file's original content with what is on disk now.
/// Files that end up unchanged are left out.
pub fn compute_changes(
    sb: &Sandbox,
    touched: &[(PathBuf, bool, Option<Vec<u8>>)],
) -> Vec<FileChange> {
    use similar::{ChangeTag, TextDiff};
    let mut out = Vec::new();
    for (abs, _existed, original) in touched {
        let before = String::from_utf8_lossy(original.as_deref().unwrap_or_default()).into_owned();
        let after = std::fs::read(abs)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        if before == after {
            continue;
        }
        let rel = sb.relative(abs);
        let diff = TextDiff::from_lines(&before, &after);
        let (mut added, mut removed) = (0, 0);
        for change in diff.iter_all_changes() {
            match change.tag() {
                ChangeTag::Insert => added += 1,
                ChangeTag::Delete => removed += 1,
                ChangeTag::Equal => {}
            }
        }
        let unified = diff
            .unified_diff()
            .context_radius(3)
            .header(&format!("a/{rel}"), &format!("b/{rel}"))
            .to_string();
        out.push(FileChange {
            rel,
            added,
            removed,
            diff: unified,
        });
    }
    out
}

pub fn render(
    task_id: &str,
    status: TaskStatus,
    changes: &[FileChange],
    verify: Option<&VerifyResult>,
    verify_cmd: Option<&str>,
    stats: &RunStats,
    note: &str,
) -> String {
    let mut lines = vec![
        format!("task: {task_id}"),
        format!("status: {}", status.as_str()),
    ];
    if changes.is_empty() {
        lines.push("changed: (none)".into());
    } else {
        let list: Vec<String> = changes
            .iter()
            .map(|c| format!("{} (+{} -{})", c.rel, c.added, c.removed))
            .collect();
        lines.push(format!("changed: {}", list.join(", ")));
    }
    lines.push(match (verify_cmd, verify) {
        (None, _) => "verify: none configured (unverified)".into(),
        (Some(cmd), None) => format!("verify: `{cmd}` not run"),
        (Some(cmd), Some(v)) if v.passed => format!("verify: `{cmd}` passed"),
        (Some(cmd), Some(v)) => {
            let why = if v.timed_out {
                "timed out".to_string()
            } else {
                match v.exit_code {
                    Some(code) => format!("exit {code}"),
                    None => "no exit code".to_string(),
                }
            };
            format!("verify: `{cmd}` FAILED ({why})\n{}", v.tail)
        }
    });
    lines.push(format!(
        "rounds: {} tool calls, {} verify attempts, {}, local tokens {} in / {} out",
        stats.tool_calls,
        stats.verify_attempts,
        format_duration(stats.elapsed),
        format_tokens(stats.prompt_tokens),
        format_tokens(stats.completion_tokens)
    ));
    if !note.trim().is_empty() {
        lines.push(format!("note: {}", note.trim()));
    }
    let diff_lines: usize = changes.iter().map(|c| c.diff.lines().count()).sum();
    if !changes.is_empty() && diff_lines <= MAX_INLINE_DIFF_LINES {
        lines.push("diff:".into());
        for c in changes {
            lines.push(c.diff.trim_end().to_string());
        }
    }
    lines.join("\n")
}

fn format_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

fn format_tokens(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::read::tests::project;

    fn change(rel: &str, diff_lines: usize) -> FileChange {
        FileChange {
            rel: rel.into(),
            added: diff_lines,
            removed: 0,
            diff: (0..diff_lines).map(|i| format!("+l{i}\n")).collect(),
        }
    }

    fn stats() -> RunStats {
        RunStats {
            tool_calls: 14,
            verify_attempts: 2,
            elapsed: Duration::from_secs(192),
            prompt_tokens: 41_200,
            completion_tokens: 3_100,
        }
    }

    #[test]
    fn counts_added_removed() {
        let (d, sb) = project();
        let f = d.path().join("src/a.txt");
        std::fs::write(&f, "a\nB\nc\nD\n").unwrap();
        let abs = sb.resolve("src/a.txt").unwrap();
        let changes = compute_changes(&sb, &[(abs, true, Some(b"a\nb\nc\n".to_vec()))]);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].rel, "src/a.txt");
        assert_eq!((changes[0].added, changes[0].removed), (2, 1));
        assert!(changes[0].diff.contains("-b"));
        assert!(changes[0].diff.contains("+B"));
    }

    #[test]
    fn new_file_counts_all_added() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/n.txt"), "x\ny\n").unwrap();
        let abs = sb.resolve("src/n.txt").unwrap();
        let changes = compute_changes(&sb, &[(abs, false, None)]);
        assert_eq!((changes[0].added, changes[0].removed), (2, 0));
    }

    #[test]
    fn unchanged_file_is_omitted() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.txt"), "same\n").unwrap();
        let abs = sb.resolve("src/a.txt").unwrap();
        assert!(compute_changes(&sb, &[(abs, true, Some(b"same\n".to_vec()))]).is_empty());
    }

    #[test]
    fn render_success_layout() {
        let v = VerifyResult {
            passed: true,
            exit_code: Some(0),
            tail: String::new(),
            timed_out: false,
        };
        let out = render(
            "t1",
            TaskStatus::Success,
            &[change("src/foo.rs", 2), change("src/bar.rs", 1)],
            Some(&v),
            Some("cargo check"),
            &stats(),
            "Added retry.",
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "task: t1");
        assert_eq!(lines[1], "status: success");
        assert_eq!(lines[2], "changed: src/foo.rs (+2 -0), src/bar.rs (+1 -0)");
        assert_eq!(lines[3], "verify: `cargo check` passed");
        assert_eq!(
            lines[4],
            "rounds: 14 tool calls, 2 verify attempts, 3m12s, local tokens 41.2k in / 3.1k out"
        );
        assert_eq!(lines[5], "note: Added retry.");
    }

    #[test]
    fn render_includes_small_diff() {
        let out = render(
            "t1",
            TaskStatus::Success,
            &[change("a", 10)],
            None,
            None,
            &stats(),
            "",
        );
        assert!(out.contains("\ndiff:\n+l0"));
    }

    #[test]
    fn render_omits_large_diff() {
        let out = render(
            "t1",
            TaskStatus::Success,
            &[change("a", 30), change("b", 30)],
            None,
            None,
            &stats(),
            "",
        );
        assert!(!out.contains("diff:"));
    }

    #[test]
    fn render_unverified() {
        let out = render("t1", TaskStatus::Success, &[], None, None, &stats(), "");
        assert!(out.contains("verify: none configured (unverified)"));
        assert!(out.contains("changed: (none)"));
    }

    #[test]
    fn render_verify_failed_includes_tail() {
        let v = VerifyResult {
            passed: false,
            exit_code: Some(101),
            tail: "error[E0308]: mismatched types".into(),
            timed_out: false,
        };
        let out = render(
            "t1",
            TaskStatus::VerifyFailed,
            &[change("a", 1)],
            Some(&v),
            Some("cargo check"),
            &stats(),
            "",
        );
        assert!(out.contains("status: verify_failed"));
        assert!(
            out.contains("verify: `cargo check` FAILED (exit 101)\nerror[E0308]: mismatched types")
        );
    }
}
