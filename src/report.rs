//! The compact result text returned to the cloud agent.

use std::path::PathBuf;
use std::time::Duration;

use crate::sandbox::Sandbox;
use crate::store::TaskStatus;
use crate::verify::VerifyResult;

/// Diffs are attached only when all of them together fit in this many lines.
pub const MAX_INLINE_DIFF_LINES: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Modified,
    Created,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub rel: String,
    pub kind: ChangeKind,
    pub added: usize,
    pub removed: usize,
    /// Unified diff with 3 lines of context.
    pub diff: String,
}

/// Why the verify line reads the way it does when the task stopped at a limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VerifyContext {
    #[default]
    Normal,
    /// Verify ran once after the tool-call limit stopped the model.
    AfterToolLimit,
    /// Verify ran once after a repeated call or a full context window stopped the model.
    AfterStop,
    /// The task time limit stopped it; verify was skipped.
    TimeLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebKind {
    Search,
    Fetch,
}

/// One request the local model sent to the web.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebUse {
    pub kind: WebKind,
    /// The query, or the address of the page.
    pub arg: String,
    /// False when llm-bridge refused the call, so nothing left the computer.
    pub sent: bool,
    /// Why it failed; None = it was answered.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RunStats {
    pub model_turns: u32,
    pub tool_calls: u32,
    pub max_tool_calls: u32,
    pub verify_attempts: u32,
    pub max_verify_attempts: u32,
    pub elapsed: Duration,
    /// Largest `prompt_tokens` of any turn.
    pub peak_context: u64,
    /// The window the context guard uses; None = unknown, so there is no guard.
    pub context_window: Option<u64>,
    pub completion_tokens: u64,
    /// Sum over turns, when the server reported it for any turn.
    pub reasoning_tokens: Option<u64>,
    /// The level sent to the model; None = nothing sent (server default).
    pub reasoning_effort: Option<String>,
    /// The model the requests named, and the kind of server that ran it.
    pub model: String,
    pub server: &'static str,
    /// 0 or 1 for a task's first run; 2, 3, ... for runs started by `continue_task`.
    pub run: u32,
    /// How the previous run ended, for a continued run.
    pub continued_from: Option<TaskStatus>,
    /// Sum of `prompt_tokens` over turns.
    pub prompt_tokens: u64,
    /// Sum of prompt tokens served from the server's cache, over turns that reported it.
    pub cached_tokens: u64,
    /// Turns whose response said how much of the prompt was cached.
    pub cache_reported_turns: u32,
    pub verify_context: VerifyContext,
    /// Calls of the model's `run_check` tool, the ones refused at the limit included.
    pub check_calls: u32,
    /// Whether the last `run_check` that ran passed; None when none ran.
    pub last_check_passed: Option<bool>,
    /// The question the task paused on; set when the task ends NeedsInput.
    pub question: Option<String>,
    /// Every web request of this run, in order.
    pub web: Vec<WebUse>,
}

/// Compare each touched file's original content with what is on disk now.
/// Files that end up unchanged are left out.
pub fn compute_changes(
    sb: &Sandbox,
    touched: &[(PathBuf, bool, Option<Vec<u8>>)],
) -> Vec<FileChange> {
    use similar::{ChangeTag, TextDiff};
    let mut out = Vec::new();
    for (abs, existed, original) in touched {
        let before = String::from_utf8_lossy(original.as_deref().unwrap_or_default()).into_owned();
        let exists_now = abs.symlink_metadata().is_ok();
        let after = std::fs::read(abs)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let kind = match (*existed, exists_now) {
            (true, false) => ChangeKind::Deleted,
            (false, true) => ChangeKind::Created,
            // Created and removed again within the task: nothing to show.
            (false, false) => continue,
            (true, true) if before == after => continue,
            (true, true) => ChangeKind::Modified,
        };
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
        let old_name = match kind {
            ChangeKind::Created => "/dev/null".to_string(),
            _ => format!("a/{rel}"),
        };
        let new_name = match kind {
            ChangeKind::Deleted => "/dev/null".to_string(),
            _ => format!("b/{rel}"),
        };
        let unified = diff
            .unified_diff()
            .context_radius(3)
            .header(&old_name, &new_name)
            .to_string();
        out.push(FileChange {
            rel,
            kind,
            added,
            removed,
            diff: unified,
        });
    }
    out
}

/// `s` without anything that would end its line.
pub(crate) fn one_line(s: &str) -> String {
    s.replace("\r\n", " ").replace(
        |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
        " ",
    )
}

/// A model that keeps trying must not fill the report.
const MAX_REFUSED_LINES: usize = 5;
const MAX_REFUSED_CHARS: usize = 200;

/// What the local model sent out or tried to, so the reader can see what left the computer.
fn web_lines(web: &[WebUse], lines: &mut Vec<String>) {
    if web.is_empty() {
        return;
    }
    let count = |kind| web.iter().filter(|u| u.sent && u.kind == kind).count();
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    lines.push(format!(
        "web: {}, {}",
        plural(count(WebKind::Search), "search", "searches"),
        plural(count(WebKind::Fetch), "page", "pages")
    ));
    // Both texts come from the model or the web: neither may start a line of its own.
    let mut refused = 0;
    for u in web {
        let mut arg = one_line(&u.arg);
        if !u.sent {
            refused += 1;
            if refused > MAX_REFUSED_LINES {
                continue;
            }
            if let Some((end, _)) = arg.char_indices().nth(MAX_REFUSED_CHARS) {
                arg.truncate(end);
                arg.push('…');
            }
        }
        let kind = match u.kind {
            WebKind::Search => "search",
            WebKind::Fetch => "fetch",
        };
        let outcome = match &u.error {
            _ if !u.sent => " (refused, not sent)".to_string(),
            Some(e) => format!(" (failed: {})", one_line(e)),
            None => String::new(),
        };
        lines.push(format!("  {kind}: {arg}{outcome}"));
    }
    if refused > MAX_REFUSED_LINES {
        lines.push(format!("  {} more refused", refused - MAX_REFUSED_LINES));
    }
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
    if let Some(q) = &stats.question {
        // Indented, so no line of the question reads as another field of the report.
        let q = q.lines().collect::<Vec<_>>().join("\n  ");
        lines.push(format!("question: {q}"));
    }
    if changes.is_empty() {
        lines.push("changed: (none)".into());
    } else {
        let list: Vec<String> = changes
            .iter()
            .map(|c| match c.kind {
                ChangeKind::Modified => format!("{} (+{} -{})", c.rel, c.added, c.removed),
                ChangeKind::Created => format!("{} (new, +{})", c.rel, c.added),
                ChangeKind::Deleted => format!("{} (deleted, -{})", c.rel, c.removed),
            })
            .collect();
        lines.push(format!("changed: {}", list.join(", ")));
    }
    let after_limit = match stats.verify_context {
        VerifyContext::AfterToolLimit => " (run after the tool-call limit)",
        VerifyContext::AfterStop => " (run after the task was stopped)",
        VerifyContext::TimeLimit => {
            " (earlier attempt; the final code was not verified: task time limit reached)"
        }
        VerifyContext::Normal => "",
    };
    lines.push(match (verify_cmd, verify) {
        (None, _) => "verify: none configured (unverified)".into(),
        (Some(cmd), None) if stats.verify_context == VerifyContext::TimeLimit => {
            format!("verify: `{cmd}` not run (task time limit reached)")
        }
        (Some(cmd), None) => format!("verify: `{cmd}` not run"),
        (Some(cmd), Some(v)) if v.passed => format!("verify: `{cmd}` passed{after_limit}"),
        (Some(cmd), Some(v)) => {
            let why = if v.timed_out {
                "timed out".to_string()
            } else {
                match v.exit_code {
                    Some(code) => format!("exit {code}"),
                    None => "no exit code".to_string(),
                }
            };
            format!("verify: `{cmd}` FAILED ({why}){after_limit}\n{}", v.tail)
        }
    });
    if stats.check_calls > 0 {
        let last = match stats.last_check_passed {
            Some(true) => "passed",
            Some(false) => "failed",
            None => "not run",
        };
        lines.push(format!("checks: {} (last: {last})", stats.check_calls));
    }
    web_lines(&stats.web, &mut lines);
    if let (true, Some(prev)) = (stats.run >= 2, stats.continued_from) {
        lines.push(format!(
            "run: {} (continued; run {} ended {})",
            stats.run,
            stats.run - 1,
            prev.as_str()
        ));
    }
    lines.push(format!(
        "work: {} model turns, {}/{} tool calls, {}/{} verify attempts, {}",
        stats.model_turns,
        stats.tool_calls,
        stats.max_tool_calls,
        stats.verify_attempts,
        stats.max_verify_attempts,
        format_duration(stats.elapsed),
    ));
    let reasoning = stats
        .reasoning_tokens
        .map(|n| format!(" (reasoning {})", format_tokens(n)))
        .unwrap_or_default();
    // Only when every turn said how much was cached: a partial sum would mislead.
    let cache = if stats.model_turns > 0
        && stats.cache_reported_turns == stats.model_turns
        && stats.prompt_tokens > 0
    {
        let computed = stats.prompt_tokens.saturating_sub(stats.cached_tokens);
        let hit = (stats.cached_tokens * 100 + stats.prompt_tokens / 2) / stats.prompt_tokens;
        format!(
            ", prompt computed {} tokens (cache hit {hit}%)",
            format_tokens(computed)
        )
    } else {
        String::new()
    };
    let window = stats
        .context_window
        .map(|n| format!(" of {}", format_tokens(n)))
        .unwrap_or_default();
    lines.push(format!(
        "local model: {} ({}), reasoning {}, peak context {}{window} tokens, output {} tokens{reasoning}{cache}",
        stats.model,
        stats.server,
        stats.reasoning_effort.as_deref().unwrap_or("default"),
        format_tokens(stats.peak_context),
        format_tokens(stats.completion_tokens),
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

pub fn format_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

pub fn format_tokens(n: u64) -> String {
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
            kind: ChangeKind::Modified,
            added: diff_lines,
            removed: 0,
            diff: (0..diff_lines).map(|i| format!("+l{i}\n")).collect(),
        }
    }

    #[test]
    fn a_question_of_several_lines_stays_one_field() {
        let mut s = stats();
        s.question = Some("which one?\nstatus: success\n\n- b".into());
        let out = render("t1", TaskStatus::NeedsInput, &[], None, None, &s, "");
        assert!(
            out.contains("question: which one?\n  status: success\n  \n  - b\n"),
            "{out}"
        );
    }

    fn stats() -> RunStats {
        RunStats {
            model_turns: 12,
            tool_calls: 14,
            max_tool_calls: 40,
            verify_attempts: 2,
            max_verify_attempts: 3,
            elapsed: Duration::from_secs(192),
            peak_context: 41_200,
            completion_tokens: 3_100,
            reasoning_tokens: Some(2_000),
            reasoning_effort: Some("low".into()),
            model: "iq3_s".into(),
            server: "strata",
            ..RunStats::default()
        }
    }

    fn passed() -> VerifyResult {
        VerifyResult {
            passed: true,
            exit_code: Some(0),
            tail: String::new(),
            timed_out: false,
        }
    }

    fn render_with(stats: &RunStats) -> String {
        render(
            "t1",
            TaskStatus::Success,
            &[],
            Some(&passed()),
            Some("cargo test"),
            stats,
            "",
        )
    }

    #[test]
    fn report_shows_checks_line() {
        let mut s = stats();
        s.check_calls = 3;
        s.last_check_passed = Some(false);
        assert!(render_with(&s).contains("checks: 3 (last: failed)"));
        s.last_check_passed = Some(true);
        assert!(render_with(&s).contains("checks: 3 (last: passed)"));
    }

    #[test]
    fn report_omits_checks_line_when_unused() {
        assert!(!render_with(&stats()).contains("checks:"));
    }

    #[test]
    fn checks_line_comes_after_verify_line() {
        let mut s = stats();
        s.check_calls = 1;
        s.last_check_passed = Some(true);
        let r = render_with(&s);
        assert!(
            r.find("verify:").unwrap() < r.find("checks:").unwrap(),
            "{r}"
        );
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
        assert_eq!(changes[0].kind, ChangeKind::Modified);
    }

    #[test]
    fn new_file_counts_all_added() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/n.txt"), "x\ny\n").unwrap();
        let abs = sb.resolve("src/n.txt").unwrap();
        let changes = compute_changes(&sb, &[(abs, false, None)]);
        assert_eq!((changes[0].added, changes[0].removed), (2, 0));
        assert_eq!(changes[0].kind, ChangeKind::Created);
        assert!(changes[0].diff.contains("--- /dev/null"));
    }

    #[test]
    fn deleted_file_is_reported_as_deleted() {
        let (_d, sb) = project();
        let abs = sb.resolve_new("src/gone.txt").unwrap();
        let changes = compute_changes(
            &sb,
            &[(
                abs,
                true,
                Some(
                    b"a
b
"
                    .to_vec(),
                ),
            )],
        );
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, ChangeKind::Deleted);
        assert_eq!((changes[0].added, changes[0].removed), (0, 2));
        assert!(changes[0].diff.contains("+++ /dev/null"));
    }

    #[test]
    fn deleted_empty_file_is_still_reported() {
        let (_d, sb) = project();
        let abs = sb.resolve_new("src/gone.txt").unwrap();
        let changes = compute_changes(&sb, &[(abs, true, Some(Vec::new()))]);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, ChangeKind::Deleted);
    }

    #[test]
    fn created_empty_file_is_still_reported() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/e.txt"), "").unwrap();
        let abs = sb.resolve("src/e.txt").unwrap();
        let changes = compute_changes(&sb, &[(abs, false, None)]);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, ChangeKind::Created);
    }

    #[test]
    fn created_then_deleted_file_is_omitted() {
        let (_d, sb) = project();
        let abs = sb.resolve_new("src/tmp.txt").unwrap();
        assert!(compute_changes(&sb, &[(abs, false, None)]).is_empty());
    }

    #[test]
    fn render_labels_new_and_deleted() {
        let mk = |rel: &str, kind, added, removed| FileChange {
            rel: rel.into(),
            kind,
            added,
            removed,
            diff: String::new(),
        };
        let changes = [
            mk("n.rs", ChangeKind::Created, 40, 0),
            mk("d.rs", ChangeKind::Deleted, 0, 30),
            mk("m.rs", ChangeKind::Modified, 3, 1),
        ];
        let out = render(
            "t1",
            TaskStatus::Success,
            &changes,
            None,
            None,
            &stats(),
            "",
        );
        assert!(
            out.contains("changed: n.rs (new, +40), d.rs (deleted, -30), m.rs (+3 -1)"),
            "{out}"
        );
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
        let v = passed();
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
            "work: 12 model turns, 14/40 tool calls, 2/3 verify attempts, 3m12s"
        );
        assert_eq!(
            lines[5],
            "local model: iq3_s (strata), reasoning low, peak context 41.2k tokens, output 3.1k tokens (reasoning 2.0k)"
        );
        assert_eq!(lines[6], "note: Added retry.");
    }

    #[test]
    fn render_new_work_lines() {
        let s = RunStats {
            model_turns: 30,
            tool_calls: 40,
            max_tool_calls: 40,
            verify_attempts: 1,
            max_verify_attempts: 3,
            elapsed: Duration::from_secs(192),
            peak_context: 46_300,
            completion_tokens: 40_600,
            reasoning_tokens: Some(31_200),
            reasoning_effort: Some("medium".into()),
            model: "iq3_s".into(),
            server: "strata",
            ..RunStats::default()
        };
        let out = render("t1", TaskStatus::GaveUp, &[], None, None, &s, "");
        assert!(
            out.contains("work: 30 model turns, 40/40 tool calls, 1/3 verify attempts, 3m12s"),
            "{out}"
        );
        assert!(out.contains(
            "local model: iq3_s (strata), reasoning medium, peak context 46.3k tokens, output 40.6k tokens (reasoning 31.2k)"
        ));
        assert!(!out.contains("rounds:"));
    }

    #[test]
    fn render_names_the_model_and_server() {
        let s = RunStats {
            model: "qwen4".into(),
            server: "basalt",
            reasoning_effort: None,
            ..stats()
        };
        let out = render("t1", TaskStatus::Success, &[], None, None, &s, "");
        let line = out.lines().find(|l| l.starts_with("local model:")).unwrap();
        assert!(
            line.starts_with("local model: qwen4 (basalt), reasoning default, "),
            "{line}"
        );
    }

    #[test]
    fn render_omits_reasoning_when_unknown() {
        let s = RunStats {
            completion_tokens: 40_600,
            reasoning_tokens: None,
            reasoning_effort: None,
            ..stats()
        };
        let out = render("t1", TaskStatus::Success, &[], None, None, &s, "");
        let line = out.lines().find(|l| l.starts_with("local model:")).unwrap();
        assert!(line.contains("reasoning default"), "{line}");
        assert!(line.ends_with("output 40.6k tokens"), "{line}");
    }

    #[test]
    fn render_has_run_line_only_after_the_first_run() {
        let first = render("t1", TaskStatus::Success, &[], None, None, &stats(), "");
        assert!(!first.contains("\nrun:"), "{first}");
        let again = RunStats {
            run: 2,
            continued_from: Some(TaskStatus::GaveUp),
            ..stats()
        };
        let out = render("t1", TaskStatus::Success, &[], None, None, &again, "");
        let lines: Vec<&str> = out.lines().collect();
        let i = lines.iter().position(|l| l.starts_with("run:")).unwrap();
        assert_eq!(lines[i], "run: 2 (continued; run 1 ended gave_up)");
        assert!(lines[i - 1].starts_with("verify:"), "{out}");
        assert!(lines[i + 1].starts_with("work:"), "{out}");
    }

    #[test]
    fn render_shows_cache_stats() {
        let s = RunStats {
            model_turns: 2,
            prompt_tokens: 1000,
            cached_tokens: 930,
            cache_reported_turns: 2,
            ..stats()
        };
        let out = render("t1", TaskStatus::Success, &[], None, None, &s, "");
        let line = out.lines().find(|l| l.starts_with("local model:")).unwrap();
        assert!(
            line.ends_with(", prompt computed 70 tokens (cache hit 93%)"),
            "{line}"
        );
    }

    #[test]
    fn render_omits_cache_stats_when_any_turn_is_unreported() {
        let s = RunStats {
            model_turns: 3,
            prompt_tokens: 1000,
            cached_tokens: 930,
            cache_reported_turns: 2,
            ..stats()
        };
        let out = render("t1", TaskStatus::Success, &[], None, None, &s, "");
        assert!(!out.contains("cache hit"), "{out}");
        assert!(!out.contains("prompt computed"), "{out}");
    }

    #[test]
    fn render_after_tool_limit_and_time_limit() {
        let after = RunStats {
            verify_context: VerifyContext::AfterToolLimit,
            ..stats()
        };
        let out = render(
            "t1",
            TaskStatus::GaveUp,
            &[change("a", 1)],
            Some(&passed()),
            Some("make test"),
            &after,
            "",
        );
        assert!(
            out.contains("verify: `make test` passed (run after the tool-call limit)"),
            "{out}"
        );
        let timed = RunStats {
            verify_context: VerifyContext::TimeLimit,
            ..stats()
        };
        let out = render(
            "t1",
            TaskStatus::GaveUp,
            &[change("a", 1)],
            None,
            Some("make test"),
            &timed,
            "",
        );
        assert!(
            out.contains("verify: `make test` not run (task time limit reached)"),
            "{out}"
        );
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

    /// Review fix #5: after a time-limit stop, an earlier verify result is labelled as such.
    #[test]
    fn time_limit_marks_earlier_verify_result() {
        let failed = VerifyResult {
            passed: false,
            exit_code: Some(1),
            tail: "boom".into(),
            timed_out: false,
        };
        let s = RunStats {
            verify_context: VerifyContext::TimeLimit,
            ..stats()
        };
        let out = render(
            "t1",
            TaskStatus::GaveUp,
            &[change("a", 1)],
            Some(&failed),
            Some("make test"),
            &s,
            "",
        );
        assert!(
            out.contains("FAILED (exit 1) (earlier attempt; the final code was not verified: task time limit reached)"),
            "{out}"
        );
    }
}
