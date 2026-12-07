//! read_file and list_dir.

use super::{MAX_READ_LINES, MAX_WHOLE_READ_BYTES, ToolError, looks_binary, truncate_output};
use crate::sandbox::{Readable, Sandbox};

/// File contents with 1-based line numbers, at most [`MAX_READ_LINES`] lines per call.
pub fn read_file(
    sb: &Sandbox,
    path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<String, ToolError> {
    let abs = match sb.resolve_readable(path)? {
        Readable::Path { abs, .. } => abs,
        Readable::DepList => {
            return Err(ToolError::Invalid(
                "'dep:' is the dependency list; use list_dir".into(),
            ));
        }
    };
    if abs.is_dir() {
        return Err(ToolError::Invalid(format!(
            "'{path}' is a directory; use list_dir"
        )));
    }
    let size = std::fs::metadata(&abs)?.len();
    if size > MAX_WHOLE_READ_BYTES as u64 && start_line.is_none() && end_line.is_none() {
        return Err(ToolError::Invalid(format!(
            "'{path}' is {} (too large to read whole). Find what you need with grep, then read a range with start_line/end_line.",
            human_size(size)
        )));
    }
    let bytes = std::fs::read(&abs)?;
    if looks_binary(&bytes) {
        return Err(ToolError::Binary(path.to_string()));
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let start = start_line.unwrap_or(1).max(1);
    if total > 0 && start > total {
        return Err(ToolError::Invalid(format!(
            "start_line {start} is past the end of '{path}' ({total} lines)"
        )));
    }
    let max_end = start.saturating_add(MAX_READ_LINES - 1);
    let end = end_line.unwrap_or(max_end).min(max_end).min(total);
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate().take(end).skip(start - 1) {
        out.push_str(&format!("{:>5}│{}\n", i + 1, line.trim_end_matches('\r')));
    }
    if start > 1 || end < total {
        out.push_str(&format!(
            "[showing lines {start}-{end} of {total}; use start_line to read more]\n"
        ));
    }
    Ok(truncate_output(out))
}

pub(crate) fn human_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes / 1024)
    }
}

/// One level of a directory, honoring .gitignore. Directories end with `/`.
pub fn list_dir(sb: &Sandbox, path: &str) -> Result<String, ToolError> {
    let (abs, dep) = match sb.resolve_readable(path)? {
        Readable::DepList => return Ok(sb.deps().list()),
        Readable::Path { abs, dep } => (abs, dep),
    };
    if !abs.is_dir() {
        return Err(ToolError::Invalid(format!("'{path}' is not a directory")));
    }
    let mut names = Vec::new();
    let sb_filter = sb.clone();
    let mut walk = ignore::WalkBuilder::new(&abs);
    walk.max_depth(Some(1))
        .hidden(false)
        .filter_entry(move |e| e.file_name() != ".git" && !sb_filter.is_bridge_dir(e.path()));
    if dep {
        // A dependency's own .gitignore says nothing about what the model should see.
        walk.standard_filters(false);
    }
    let walker = walk.build();
    for entry in walker {
        let entry = entry.map_err(|e| ToolError::Invalid(e.to_string()))?;
        if entry.depth() == 0 {
            continue;
        }
        let mut name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_some_and(|t| t.is_dir()) {
            name.push('/');
        }
        names.push(name);
    }
    names.sort();
    if names.is_empty() {
        return Ok("(empty directory)".into());
    }
    Ok(truncate_output(names.join("\n")))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A git project with `.gitignore` = `target/`.
    pub(crate) fn project() -> (tempfile::TempDir, Sandbox) {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(".git")).unwrap();
        std::fs::write(d.path().join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        std::fs::create_dir_all(d.path().join("target")).unwrap();
        let sb = Sandbox::new(d.path()).unwrap();
        (d, sb)
    }

    /// A project plus a fake `CARGO_HOME` holding `foo 1.0.0` (and `bar 1.0.0`);
    /// returns the canonical source directory of `foo`.
    pub(crate) fn project_with_deps() -> (tempfile::TempDir, Sandbox, std::path::PathBuf) {
        use crate::deps::DepRoots;
        use crate::deps::test_support::{fake_home, lock_for};
        let (d, sb) = project();
        let pkgs = [("foo", "1.0.0"), ("bar", "1.0.0")];
        let home = fake_home(d.path(), &pkgs);
        std::fs::write(d.path().join("Cargo.lock"), lock_for(&pkgs)).unwrap();
        let roots = DepRoots::discover_in(d.path(), Some(&home));
        let dir =
            dunce::canonicalize(home.join("registry/src/index.crates.io-abc/foo-1.0.0")).unwrap();
        (d, sb.with_deps(std::sync::Arc::new(roots)), dir)
    }

    #[test]
    fn read_file_reads_dependency_source() {
        let (_d, sb, _dir) = project_with_deps();
        let out = read_file(&sb, "dep:foo/src/lib.rs", None, None).unwrap();
        assert!(out.contains("    1│pub fn marker() {}"), "{out}");
    }

    #[test]
    fn read_file_dep_list_is_a_directory_error() {
        let (_d, sb, _dir) = project_with_deps();
        let err = read_file(&sb, "dep:", None, None).unwrap_err();
        assert!(err.to_string().contains("list_dir"), "{err}");
    }

    #[test]
    fn read_file_dep_escape_is_refused() {
        let (_d, sb, _dir) = project_with_deps();
        let err = read_file(&sb, "dep:foo/../bar-1.0.0/src/lib.rs", None, None).unwrap_err();
        assert!(err.to_string().contains("escapes"), "{err}");
    }

    #[test]
    fn list_dir_lists_dependencies() {
        let (_d, sb, _dir) = project_with_deps();
        let out = list_dir(&sb, "dep:").unwrap();
        assert_eq!(
            out,
            "bar@1.0.0
foo@1.0.0"
        );
    }

    #[test]
    fn list_dir_in_a_package_ignores_gitignore() {
        let (_d, sb, dir) = project_with_deps();
        std::fs::write(
            dir.join(".gitignore"),
            "target/
src/hidden.rs
",
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::write(dir.join("src/hidden.rs"), "x").unwrap();
        let top = list_dir(&sb, "dep:foo").unwrap();
        assert!(top.contains("target/"), "{top}");
        assert!(list_dir(&sb, "dep:foo/src").unwrap().contains("hidden.rs"));
    }

    #[test]
    fn read_file_numbers_lines() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.txt"), "one\ntwo\nthree\n").unwrap();
        let out = read_file(&sb, "src/a.txt", None, None).unwrap();
        assert!(out.contains("    1│one"));
        assert!(out.contains("    3│three"));
    }

    #[test]
    fn read_file_range() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.txt"), "one\ntwo\nthree\n").unwrap();
        let out = read_file(&sb, "src/a.txt", Some(2), Some(2)).unwrap();
        assert!(out.contains("    2│two"));
        assert!(!out.contains("one"));
        assert!(!out.contains("three"));
    }

    #[test]
    fn read_file_caps_at_400_lines() {
        let (d, sb) = project();
        let text: String = (1..=1000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(d.path().join("src/big.txt"), text).unwrap();
        let out = read_file(&sb, "src/big.txt", None, None).unwrap();
        assert!(out.contains("  400│line 400"));
        assert!(!out.contains("line 401"));
        assert!(out.contains("of 1000"));
    }

    fn write_sized(d: &tempfile::TempDir, name: &str, bytes: usize) {
        let line = "0123456789abcdef\n";
        let mut text = line.repeat(bytes / line.len() + 1);
        text.truncate(bytes);
        std::fs::write(d.path().join(name), text).unwrap();
    }

    #[test]
    fn read_file_refuses_large_file_without_range() {
        let (d, sb) = project();
        write_sized(&d, "src/big.txt", MAX_WHOLE_READ_BYTES + 1);
        let err = read_file(&sb, "src/big.txt", None, None).unwrap_err();
        assert!(matches!(err, ToolError::Invalid(_)), "{err:?}");
        let msg = err.to_string();
        for word in ["too large", "grep", "start_line"] {
            assert!(msg.contains(word), "{msg}");
        }
    }

    #[test]
    fn read_file_large_file_with_range_is_read() {
        let (d, sb) = project();
        write_sized(&d, "src/big.txt", MAX_WHOLE_READ_BYTES + 1);
        let out = read_file(&sb, "src/big.txt", Some(1), Some(3)).unwrap();
        assert!(out.contains("    1│0123456789abcdef"));
        assert!(out.contains("    3│"));
        assert!(!out.contains("    4│"));
    }

    #[test]
    fn read_file_at_threshold_is_read() {
        let (d, sb) = project();
        write_sized(&d, "src/edge.txt", MAX_WHOLE_READ_BYTES);
        assert!(read_file(&sb, "src/edge.txt", None, None).is_ok());
    }

    #[test]
    fn read_file_rejects_binary() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/b.bin"), b"ab\0cd").unwrap();
        assert!(matches!(
            read_file(&sb, "src/b.bin", None, None),
            Err(ToolError::Binary(_))
        ));
    }

    #[test]
    fn read_file_huge_start_line_does_not_panic() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/empty.txt"), "").unwrap();
        std::fs::write(d.path().join("src/one.txt"), "x\n").unwrap();
        let _ = read_file(&sb, "src/empty.txt", Some(usize::MAX), None);
        let _ = read_file(&sb, "src/one.txt", Some(usize::MAX), None);
    }

    #[test]
    fn read_file_lossy_non_utf8() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/l.txt"), b"caf\xe9\n").unwrap();
        let out = read_file(&sb, "src/l.txt", None, None).unwrap();
        assert!(out.contains("caf\u{FFFD}"));
    }

    #[test]
    fn list_dir_hides_bridge_dir() {
        let (d, sb) = project();
        // No .gitignore of its own in here: the hiding must not depend on one.
        std::fs::create_dir_all(d.path().join(".llm-bridge/tasks")).unwrap();
        std::fs::write(d.path().join("README.md"), "x").unwrap();
        let out = list_dir(&sb, ".").unwrap();
        assert!(out.contains("README.md"));
        assert!(!out.contains(".llm-bridge"), "{out}");
    }

    #[test]
    fn list_dir_respects_gitignore() {
        let (d, sb) = project();
        std::fs::write(d.path().join("README.md"), "x").unwrap();
        let out = list_dir(&sb, ".").unwrap();
        assert!(out.contains("src/"));
        assert!(out.contains("README.md"));
        assert!(!out.contains("target"));
        assert!(!out.contains(".git/"));
    }
}
