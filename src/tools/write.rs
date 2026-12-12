//! edit_file (exact search/replace) and create_file. Both snapshot before writing.

use super::read::human_size;
use super::{MAX_MOVE_BYTES, ToolError, looks_binary};
use crate::sandbox::Sandbox;
use crate::store::TaskRecorder;

/// One `edit_file` call takes at most this many edits.
pub const MAX_EDITS: usize = 20;

pub fn edit_file(
    sb: &Sandbox,
    rec: &TaskRecorder,
    path: &str,
    old_text: &str,
    new_text: &str,
) -> Result<String, ToolError> {
    edit_file_many(
        sb,
        rec,
        path,
        &[(old_text.to_string(), new_text.to_string())],
    )
}

/// Applies every edit in order to the in-memory content (all or nothing): the file is
/// written once, after all of them succeeded.
pub fn edit_file_many(
    sb: &Sandbox,
    rec: &TaskRecorder,
    path: &str,
    edits: &[(String, String)],
) -> Result<String, ToolError> {
    if edits.is_empty() {
        return Err(ToolError::Invalid(
            "edits is empty; give at least one {old_text, new_text} edit".into(),
        ));
    }
    if edits.len() > MAX_EDITS {
        return Err(ToolError::Invalid(format!(
            "edits has {} items; max {MAX_EDITS} edits per call",
            edits.len()
        )));
    }
    let abs = sb.resolve(path)?;
    sb.check_writable(path, &abs)?;
    let bytes = std::fs::read(&abs)?;
    if looks_binary(&bytes) {
        return Err(ToolError::Binary(path.to_string()));
    }
    let mut content = String::from_utf8(bytes).map_err(|_| {
        ToolError::Invalid(format!("'{path}' is not valid UTF-8; it cannot be edited"))
    })?;
    let n = edits.len();
    for (i, (old_text, new_text)) in edits.iter().enumerate() {
        match apply_edit(&content, path, old_text, new_text) {
            Ok(next) => content = next,
            Err(e) => {
                // With one edit the message stays exactly as a single edit_file always was.
                if n > 1 {
                    return Err(ToolError::Invalid(format!("edit {} of {}: {e}", i + 1, n)));
                }
                return Err(e);
            }
        }
    }
    let (removed, added): (usize, usize) = edits
        .iter()
        .map(|(o, t)| (o.lines().count(), t.lines().count()))
        .fold((0, 0), |(r, a), (o, t)| (r + o, a + t));
    rec.before_write(&abs)?;
    std::fs::write(&abs, content)?;
    if n == 1 {
        Ok(format!(
            "edited {}: -{removed} +{added} lines",
            sb.relative(&abs)
        ))
    } else {
        Ok(format!(
            "edited {}: {n} edits, -{removed} +{added} lines",
            sb.relative(&abs)
        ))
    }
}

/// Applies one edit to `content`: returns the new text, or an error the caller may wrap.
fn apply_edit(
    content: &str,
    path: &str,
    old_text: &str,
    new_text: &str,
) -> Result<String, ToolError> {
    if old_text.is_empty() {
        return Err(ToolError::Invalid(
            "old_text is empty; to add a new file use create_file".into(),
        ));
    }
    let (old, new) = if content.contains("\r\n") {
        (to_crlf(old_text), to_crlf(new_text))
    } else {
        (old_text.to_string(), new_text.to_string())
    };
    match content.matches(old.as_str()).count() {
        0 => {
            return Err(ToolError::NotFound(format!(
                "old_text was not found in '{path}'; read_file it again and copy the exact text (without line numbers)"
            )));
        }
        1 => {}
        count => return Err(ToolError::NotUnique { count }),
    }
    Ok(content.replacen(old.as_str(), new.as_str(), 1))
}

pub fn create_file(
    sb: &Sandbox,
    rec: &TaskRecorder,
    path: &str,
    content: &str,
) -> Result<String, ToolError> {
    let abs = sb.resolve_new(path)?;
    sb.check_writable(path, &abs)?;
    if std::fs::symlink_metadata(&abs).is_ok() {
        return Err(ToolError::Exists(path.to_string()));
    }
    rec.before_write(&abs)?;
    if let Some(parent) = abs.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // create_new (O_EXCL) refuses anything that appeared meanwhile, symlinks included.
    let mut f = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&abs)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(ToolError::Exists(path.to_string()));
        }
        Err(e) => return Err(e.into()),
    };
    std::io::Write::write_all(&mut f, content.as_bytes())?;
    Ok(format!(
        "created {}: {} lines",
        sb.relative(&abs),
        content.lines().count()
    ))
}

/// Checks shared by `delete_file` and `move_file`; returns the file's absolute path.
fn check_movable(sb: &Sandbox, path: &str) -> Result<std::path::PathBuf, ToolError> {
    // resolve() follows symlinks, so a link must be refused before it is resolved.
    let lexical = sb.lexical_path(path)?;
    if std::fs::symlink_metadata(&lexical).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(ToolError::Invalid(format!(
            "'{path}' is a symbolic link; symbolic links are not supported"
        )));
    }
    let abs = sb.resolve(path)?;
    sb.check_writable(path, &abs)?;
    if abs.is_dir() {
        return Err(ToolError::Invalid(format!(
            "'{path}' is a directory; use these tools on files: list_dir it and handle each file"
        )));
    }
    let size = std::fs::metadata(&abs)?.len();
    if size > MAX_MOVE_BYTES as u64 {
        return Err(ToolError::Invalid(format!(
            "'{path}' is {}; too large to delete or move",
            human_size(size)
        )));
    }
    Ok(abs)
}

pub fn delete_file(sb: &Sandbox, rec: &TaskRecorder, path: &str) -> Result<String, ToolError> {
    let abs = check_movable(sb, path)?;
    rec.before_write(&abs)?;
    std::fs::remove_file(&abs)?;
    Ok(format!("deleted {}", sb.relative(&abs)))
}

pub fn move_file(
    sb: &Sandbox,
    rec: &TaskRecorder,
    from: &str,
    to: &str,
) -> Result<String, ToolError> {
    let from_abs = check_movable(sb, from)?;
    let to_abs = sb.resolve_new(to)?;
    sb.check_writable(to, &to_abs)?;
    // resolve_new canonicalizes an existing path, so the same file (whatever its
    // spelling or case) compares equal here, before the "already exists" check.
    if to_abs == from_abs {
        return Err(ToolError::Invalid(format!(
            "'{from}' and '{to}' are the same file"
        )));
    }
    if std::fs::symlink_metadata(&to_abs).is_ok() {
        return Err(ToolError::Exists(to.to_string()));
    }
    rec.before_write(&from_abs)?;
    rec.before_write(&to_abs)?;
    if let Some(parent) = to_abs.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&from_abs, &to_abs)?;
    Ok(format!(
        "moved {} -> {}",
        sb.relative(&from_abs),
        sb.relative(&to_abs)
    ))
}

/// Normalize any mix of `\n` / `\r\n` to `\r\n`.
fn to_crlf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::TaskStore;
    use crate::tools::read::tests::project;

    fn recorder(sb: &Sandbox) -> (tempfile::TempDir, TaskStore, TaskRecorder) {
        let data = tempfile::tempdir().unwrap();
        let store = TaskStore::new(data.path()).unwrap();
        let rec = store.recorder("t1", sb.root()).unwrap();
        (data, store, rec)
    }

    #[test]
    fn writers_refuse_dependency_paths() {
        use crate::deps::test_support::{fake_home, lock_for};
        use crate::sandbox::SandboxError;
        use std::sync::Arc;
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "x").unwrap();
        let home = fake_home(d.path(), &[("foo", "1.0.0")]);
        std::fs::write(d.path().join("Cargo.lock"), lock_for(&[("foo", "1.0.0")])).unwrap();
        let sb = sb.with_deps(Arc::new(crate::deps::DepRoots::discover_in(
            d.path(),
            Some(&home),
        )));
        let lib = home.join("registry/src/index.crates.io-abc/foo-1.0.0/src/lib.rs");
        let (_x, _s, rec) = recorder(&sb);
        let p = "dep:foo/src/lib.rs";
        let errs = [
            edit_file(&sb, &rec, p, "marker", "x").unwrap_err(),
            create_file(&sb, &rec, "dep:foo/new.rs", "x").unwrap_err(),
            delete_file(&sb, &rec, p).unwrap_err(),
            move_file(&sb, &rec, p, "src/x.rs").unwrap_err(),
            move_file(&sb, &rec, "src/a.rs", "dep:foo/src/x.rs").unwrap_err(),
        ];
        for e in errs {
            assert!(
                matches!(e, ToolError::Sandbox(SandboxError::DepReadOnly)),
                "{e}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(lib).unwrap(),
            "pub fn marker() {}
"
        );
        assert!(rec.touched().is_empty());
    }

    #[test]
    fn writers_refuse_files_that_run_commands() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "x").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let mut protected = vec![
            ".llm-bridge.toml",
            ".mcp.json",
            ".claude/settings.json",
            ".codex/config.toml",
            ".agents/x.json",
            ".vscode/tasks.json",
            ".MCP.json",
        ];
        // Windows opens the same file under these spellings.
        if cfg!(windows) {
            protected.extend([".mcp.json.", ".mcp.json ", ".mcp.json::$DATA"]);
        }
        let refused = |r: Result<String, ToolError>, p: &str| {
            let e = r.expect_err(p).to_string();
            assert!(e.contains("can run commands"), "{p}: {e}");
        };
        for p in &protected {
            refused(create_file(&sb, &rec, p, "y"), p);
            assert!(!d.path().join(p).exists(), "{p} was created");
            refused(move_file(&sb, &rec, "src/a.rs", p), p);
        }
        for dir in [".claude", ".codex", ".agents", ".vscode"] {
            std::fs::create_dir(d.path().join(dir)).unwrap();
        }
        for p in &protected[..6] {
            std::fs::write(d.path().join(p), "x").unwrap();
        }
        for p in &protected {
            // Where the spelling is a different file that does not exist, skip.
            if !d.path().join(p).exists() {
                continue;
            }
            refused(edit_file(&sb, &rec, p, "x", "y"), p);
            refused(delete_file(&sb, &rec, p), p);
            refused(move_file(&sb, &rec, p, "src/moved"), p);
        }
        for p in &protected[..6] {
            assert_eq!(
                std::fs::read_to_string(d.path().join(p)).unwrap(),
                "x",
                "{p}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(d.path().join("src/a.rs")).unwrap(),
            "x"
        );
        assert!(rec.touched().is_empty());
    }

    #[test]
    fn protected_files_are_refused_through_dots_and_links() {
        let (d, sb) = project();
        std::fs::create_dir(d.path().join(".vscode")).unwrap();
        // Joined one part at a time: `mklink` reads a `/` in a path as an option.
        let link = d.path().join("src").join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.path().join(".vscode"), &link).unwrap();
        // A junction needs no special right on Windows, unlike a symbolic link.
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(d.path().join(".vscode"))
                .output()
                .unwrap()
                .status
                .success()
        );
        let (_x, _s, rec) = recorder(&sb);
        for p in ["src/../.mcp.json", "./.mcp.json", "src/link/tasks.json"] {
            let e = create_file(&sb, &rec, p, "y").expect_err(p).to_string();
            assert!(e.contains("can run commands"), "{p}: {e}");
        }
        assert!(!d.path().join(".mcp.json").exists());
        assert!(!d.path().join(".vscode/tasks.json").exists());
    }

    #[test]
    fn files_that_instruct_agents_are_refused_in_any_folder() {
        let (d, sb) = project();
        std::fs::write(d.path().join("CLAUDE.md"), "x").unwrap();
        std::fs::write(d.path().join("src/a.rs"), "a").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        for p in [
            "sub/dir/AGENTS.md",
            "GEMINI.md",
            "CLAUDE.local.md",
            "AGENTS.override.md",
            "docs/claude.MD::$DATA",
            "src/.claude/skills/x/SKILL.md",
            "a/.codex/config.toml",
            "a/.agents/rules/x.md",
        ] {
            let e = create_file(&sb, &rec, p, "y").expect_err(p).to_string();
            assert!(e.contains("can run commands"), "{p}: {e}");
        }
        let e = edit_file(&sb, &rec, "CLAUDE.md", "x", "y").unwrap_err();
        assert!(e.to_string().contains("can run commands"), "{e}");
        let e = move_file(&sb, &rec, "src/a.rs", "src/CLAUDE.md").unwrap_err();
        assert!(e.to_string().contains("can run commands"), "{e}");
        assert_eq!(std::fs::read(d.path().join("CLAUDE.md")).unwrap(), b"x");
    }

    #[test]
    fn protected_names_elsewhere_are_ordinary_files() {
        let (_d, sb) = project();
        let (_x, _s, rec) = recorder(&sb);
        for p in [
            "docs/.mcp.json",
            ".claude-notes.md",
            ".llm-bridge.toml.example",
            "docs/CLAUDE.md.bak",
            "my-AGENTS.md",
            "sub/.vscode/settings.json",
        ] {
            create_file(&sb, &rec, p, "y").unwrap_or_else(|e| panic!("{p}: {e}"));
        }
    }

    fn revert(store: &TaskStore, rec: &TaskRecorder) -> crate::store::RevertReport {
        rec.finalize().unwrap();
        store.revert("t1", false).unwrap()
    }

    #[test]
    fn delete_removes_the_file_and_revert_restores_it() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), b"fn a() {}\r\n\x01").unwrap();
        let (_x, store, rec) = recorder(&sb);
        assert_eq!(
            delete_file(&sb, &rec, "src/a.rs").unwrap(),
            "deleted src/a.rs"
        );
        assert!(!d.path().join("src/a.rs").exists());
        let r = revert(&store, &rec);
        assert_eq!(r.restored, vec!["src/a.rs".to_string()]);
        assert_eq!(
            std::fs::read(d.path().join("src/a.rs")).unwrap(),
            b"fn a() {}\r\n\x01"
        );
    }

    #[test]
    fn delete_missing_file_is_not_found() {
        let (_d, sb) = project();
        let (_x, _s, rec) = recorder(&sb);
        let err = delete_file(&sb, &rec, "src/none.rs").unwrap_err();
        assert!(matches!(err, ToolError::Sandbox(_)), "{err}");
    }

    #[test]
    fn delete_directory_is_refused() {
        let (d, sb) = project();
        std::fs::create_dir(d.path().join("src/sub")).unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let err = delete_file(&sb, &rec, "src/sub").unwrap_err();
        assert!(matches!(err, ToolError::Invalid(_)));
        assert!(err.to_string().contains("list_dir"), "{err}");
        assert!(d.path().join("src/sub").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn delete_symlink_is_refused() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/real.rs"), "x").unwrap();
        std::os::unix::fs::symlink(d.path().join("src/real.rs"), d.path().join("src/link.rs"))
            .unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let err = delete_file(&sb, &rec, "src/link.rs").unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert!(d.path().join("src/real.rs").exists());
        assert!(d.path().join("src/link.rs").symlink_metadata().is_ok());
    }

    #[test]
    fn delete_rejects_escape_git_and_bridge_dir() {
        let (d, sb) = project();
        std::fs::write(d.path().join(".git/config"), "c").unwrap();
        std::fs::create_dir(d.path().join(".llm-bridge")).unwrap();
        std::fs::write(d.path().join(".llm-bridge/x"), "x").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        for p in ["../x", ".git/config", ".llm-bridge/x"] {
            let err = delete_file(&sb, &rec, p).unwrap_err();
            assert!(matches!(err, ToolError::Sandbox(_)), "{p}: {err}");
        }
        assert!(d.path().join(".git/config").exists());
        assert!(d.path().join(".llm-bridge/x").exists());
    }

    #[test]
    fn delete_too_large_file_is_refused() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/big.bin"), vec![0u8; MAX_MOVE_BYTES + 1]).unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let err = delete_file(&sb, &rec, "src/big.bin").unwrap_err();
        assert!(matches!(err, ToolError::Invalid(_)), "{err}");
        assert!(d.path().join("src/big.bin").exists());
        assert!(rec.touched().is_empty(), "no snapshot for a refused delete");
    }

    #[test]
    fn delete_a_file_the_task_created_leaves_nothing() {
        let (d, sb) = project();
        let (_x, store, rec) = recorder(&sb);
        create_file(&sb, &rec, "src/new.rs", "x\n").unwrap();
        delete_file(&sb, &rec, "src/new.rs").unwrap();
        let r = revert(&store, &rec);
        assert!(!d.path().join("src/new.rs").exists());
        assert!(r.restored.is_empty());
    }

    #[test]
    fn delete_after_edit_restores_the_original_content() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "one\n").unwrap();
        let (_x, store, rec) = recorder(&sb);
        edit_file(&sb, &rec, "src/a.rs", "one", "two").unwrap();
        delete_file(&sb, &rec, "src/a.rs").unwrap();
        revert(&store, &rec);
        assert_eq!(
            std::fs::read_to_string(d.path().join("src/a.rs")).unwrap(),
            "one\n"
        );
    }

    #[test]
    fn move_renames_and_revert_restores_both_sides() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "body\n").unwrap();
        let (_x, store, rec) = recorder(&sb);
        assert_eq!(
            move_file(&sb, &rec, "src/a.rs", "src/b.rs").unwrap(),
            "moved src/a.rs -> src/b.rs"
        );
        assert!(!d.path().join("src/a.rs").exists());
        assert_eq!(
            std::fs::read_to_string(d.path().join("src/b.rs")).unwrap(),
            "body\n"
        );
        let r = revert(&store, &rec);
        assert_eq!(r.restored, vec!["src/a.rs".to_string()]);
        assert_eq!(r.deleted, vec!["src/b.rs".to_string()]);
        assert_eq!(
            std::fs::read_to_string(d.path().join("src/a.rs")).unwrap(),
            "body\n"
        );
        assert!(!d.path().join("src/b.rs").exists());
    }

    #[test]
    fn move_creates_parent_dirs() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "x").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        move_file(&sb, &rec, "src/a.rs", "src/deep/er/a.rs").unwrap();
        assert!(d.path().join("src/deep/er/a.rs").is_file());
    }

    #[test]
    fn move_refuses_existing_destination() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "from").unwrap();
        std::fs::write(d.path().join("src/b.rs"), "to").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let err = move_file(&sb, &rec, "src/a.rs", "src/b.rs").unwrap_err();
        assert!(matches!(err, ToolError::Exists(_)), "{err}");
        assert_eq!(
            std::fs::read_to_string(d.path().join("src/a.rs")).unwrap(),
            "from"
        );
        assert_eq!(
            std::fs::read_to_string(d.path().join("src/b.rs")).unwrap(),
            "to"
        );
    }

    #[test]
    fn move_same_path_is_refused() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "x").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        for to in ["src/a.rs", "src/../src/a.rs"] {
            let err = move_file(&sb, &rec, "src/a.rs", to).unwrap_err();
            assert!(matches!(err, ToolError::Invalid(_)), "{to}: {err}");
            assert!(err.to_string().contains("same file"), "{err}");
        }
        assert!(d.path().join("src/a.rs").exists());
    }

    #[cfg(windows)]
    #[test]
    fn move_same_file_with_other_case_is_refused() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "x").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let err = move_file(&sb, &rec, "src/a.rs", "src/A.rs").unwrap_err();
        assert!(err.to_string().contains("same file"), "{err}");
        assert!(d.path().join("src/a.rs").exists());
    }

    #[test]
    fn move_rejects_escape() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "x").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let err = move_file(&sb, &rec, "src/a.rs", "../x").unwrap_err();
        assert!(matches!(err, ToolError::Sandbox(_)), "{err}");
        let err = move_file(&sb, &rec, "../x", "src/b.rs").unwrap_err();
        assert!(matches!(err, ToolError::Sandbox(_)), "{err}");
        assert!(d.path().join("src/a.rs").exists());
    }

    #[test]
    fn move_directory_is_refused() {
        let (d, sb) = project();
        std::fs::create_dir(d.path().join("src/sub")).unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let err = move_file(&sb, &rec, "src/sub", "src/sub2").unwrap_err();
        assert!(matches!(err, ToolError::Invalid(_)), "{err}");
        assert!(d.path().join("src/sub").is_dir());
    }

    #[test]
    fn move_then_revert_after_second_move() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "body\n").unwrap();
        let (_x, store, rec) = recorder(&sb);
        move_file(&sb, &rec, "src/a.rs", "src/b.rs").unwrap();
        move_file(&sb, &rec, "src/b.rs", "src/c.rs").unwrap();
        revert(&store, &rec);
        assert_eq!(
            std::fs::read_to_string(d.path().join("src/a.rs")).unwrap(),
            "body\n"
        );
        assert!(!d.path().join("src/b.rs").exists());
        assert!(!d.path().join("src/c.rs").exists());
    }

    #[test]
    fn create_file_into_bridge_dir_is_refused() {
        let (d, sb) = project();
        let (_x, _s, rec) = recorder(&sb);
        let err = create_file(&sb, &rec, ".llm-bridge/x.txt", "hi").unwrap_err();
        assert!(err.to_string().contains(".llm-bridge"), "{err}");
        assert!(!d.path().join(".llm-bridge/x.txt").exists());
    }

    #[test]
    fn edit_replaces_unique_match() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "fn a() {\n    1\n}\n").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let out = edit_file(&sb, &rec, "src/a.rs", "    1\n", "    2\n    3\n").unwrap();
        assert_eq!(out, "edited src/a.rs: -1 +2 lines");
        assert_eq!(
            std::fs::read_to_string(d.path().join("src/a.rs")).unwrap(),
            "fn a() {\n    2\n    3\n}\n"
        );
    }

    #[test]
    fn edit_rejects_zero_matches() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "abc").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let err = edit_file(&sb, &rec, "src/a.rs", "zzz", "y").unwrap_err();
        assert!(matches!(err, ToolError::NotFound(_)));
        assert!(err.to_string().contains("read_file"));
    }

    #[test]
    fn edit_rejects_multiple_matches() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "x\nx\n").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let err = edit_file(&sb, &rec, "src/a.rs", "x", "y").unwrap_err();
        assert!(matches!(err, ToolError::NotUnique { count: 2 }));
        assert!(err.to_string().contains("surrounding lines"));
    }

    #[test]
    fn edit_crlf_file_with_lf_old_text() {
        let (d, sb) = project();
        let f = d.path().join("src/w.rs");
        std::fs::write(&f, "line1\r\nline2\r\nline3\r\n").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        edit_file(&sb, &rec, "src/w.rs", "line1\nline2\n", "one\ntwo\nmore\n").unwrap();
        let after = std::fs::read_to_string(&f).unwrap();
        assert_eq!(after, "one\r\ntwo\r\nmore\r\nline3\r\n");
        assert_eq!(after.matches('\n').count(), after.matches("\r\n").count());
    }

    #[test]
    fn edit_calls_recorder_before_writing() {
        let (d, sb) = project();
        let f = d.path().join("src/a.rs");
        std::fs::write(&f, "before").unwrap();
        let (_x, store, rec) = recorder(&sb);
        edit_file(&sb, &rec, "src/a.rs", "before", "after").unwrap();
        rec.finalize().unwrap();
        store.revert("t1", false).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "before");
    }

    #[test]
    fn create_rejects_existing() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "x").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        assert!(matches!(
            create_file(&sb, &rec, "src/a.rs", "y"),
            Err(ToolError::Exists(_))
        ));
    }

    #[test]
    fn create_makes_parent_dirs() {
        let (d, sb) = project();
        let (_x, _s, rec) = recorder(&sb);
        let out = create_file(&sb, &rec, "src/deep/new.rs", "a\nb\n").unwrap();
        assert_eq!(out, "created src/deep/new.rs: 2 lines");
        assert_eq!(
            std::fs::read_to_string(d.path().join("src/deep/new.rs")).unwrap(),
            "a\nb\n"
        );
    }

    #[test]
    fn edit_rejects_escape() {
        let (_d, sb) = project();
        let (_x, _s, rec) = recorder(&sb);
        assert!(matches!(
            edit_file(&sb, &rec, "../x", "a", "b"),
            Err(ToolError::Sandbox(_))
        ));
        assert!(matches!(
            create_file(&sb, &rec, "../x", "a"),
            Err(ToolError::Sandbox(_))
        ));
    }

    #[test]
    fn edits_apply_in_order() {
        let (d, sb) = project();
        let f = d.path().join("src/a.rs");
        std::fs::write(&f, "one two").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let edits = [
            ("one".to_string(), "1".to_string()),
            ("two".to_string(), "2".to_string()),
        ];
        let out = edit_file_many(&sb, &rec, "src/a.rs", &edits).unwrap();
        assert_eq!(out, "edited src/a.rs: 2 edits, -2 +2 lines");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "1 2");
    }

    #[test]
    fn edits_later_item_sees_earlier_result() {
        let (d, sb) = project();
        let f = d.path().join("src/a.rs");
        std::fs::write(&f, "a c").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let edits = [
            ("a".to_string(), "b".to_string()),
            ("b c".to_string(), "d".to_string()),
        ];
        edit_file_many(&sb, &rec, "src/a.rs", &edits).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "d");
    }

    #[test]
    fn edits_failure_leaves_the_file_untouched() {
        let (d, sb) = project();
        let f = d.path().join("src/a.rs");
        let before: Vec<u8> = b"one two three".to_vec();
        std::fs::write(&f, &before).unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let edits = [
            ("one".to_string(), "1".to_string()),
            ("nope".to_string(), "2".to_string()),
            ("three".to_string(), "3".to_string()),
        ];
        let err = edit_file_many(&sb, &rec, "src/a.rs", &edits).unwrap_err();
        assert!(err.to_string().starts_with("edit 2 of 3: "), "{err}");
        assert_eq!(std::fs::read(&f).unwrap(), before);
        assert!(rec.touched().is_empty());
    }

    #[test]
    fn edits_not_unique_names_the_item() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "x\nx\n").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let edits = [
            ("x".to_string(), "y".to_string()),
            ("x".to_string(), "z".to_string()),
        ];
        let err = edit_file_many(&sb, &rec, "src/a.rs", &edits).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("edit 1 of 2:"), "{msg}");
        assert!(msg.contains("matches 2 places"), "{msg}");
    }

    #[test]
    fn edits_keep_crlf() {
        let (d, sb) = project();
        let f = d.path().join("src/w.rs");
        std::fs::write(&f, "line1\r\nline2\r\nline3\r\n").unwrap();
        let edits = [
            ("line1\nline2\n".to_string(), "one\ntwo\n".to_string()),
            ("line3\n".to_string(), "three\n".to_string()),
        ];
        let (_x, _s, rec) = recorder(&sb);
        edit_file_many(&sb, &rec, "src/w.rs", &edits).unwrap();
        let after = std::fs::read_to_string(&f).unwrap();
        assert_eq!(after, "one\r\ntwo\r\nthree\r\n");
        assert_eq!(after.matches('\n').count(), after.matches("\r\n").count());
        // The 2nd edit is not found: the bytes stay as they were.
        let (d, sb) = project();
        let f = d.path().join("src/w.rs");
        let before = b"line1\r\nline2\r\nline3\r\n".to_vec();
        std::fs::write(&f, &before).unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let edits = [
            ("line1\nline2\n".to_string(), "one\ntwo\n".to_string()),
            ("nope\n".to_string(), "x\n".to_string()),
        ];
        let err = edit_file_many(&sb, &rec, "src/w.rs", &edits).unwrap_err();
        assert!(err.to_string().starts_with("edit 2 of 2: "), "{err}");
        assert_eq!(std::fs::read(&f).unwrap(), before);
    }

    #[test]
    fn edits_snapshot_once_and_revert_restores() {
        let (d, sb) = project();
        let f = d.path().join("src/a.rs");
        std::fs::write(&f, "one two three\n").unwrap();
        let (_x, store, rec) = recorder(&sb);
        let edits = [
            ("one".to_string(), "1".to_string()),
            ("two".to_string(), "2".to_string()),
            ("three".to_string(), "3".to_string()),
        ];
        edit_file_many(&sb, &rec, "src/a.rs", &edits).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "1 2 3\n");
        revert(&store, &rec);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "one two three\n");
    }

    #[test]
    fn edits_empty_list_is_invalid() {
        let (_d, sb) = project();
        let (_x, _s, rec) = recorder(&sb);
        let err = edit_file_many(&sb, &rec, "src/a.rs", &[]).unwrap_err();
        assert!(matches!(err, ToolError::Invalid(_)), "{err}");
        assert!(rec.touched().is_empty());
    }

    #[test]
    fn edits_over_the_cap_is_invalid() {
        let (_d, sb) = project();
        let (_x, _s, rec) = recorder(&sb);
        let edits: Vec<(String, String)> = (0..21)
            .map(|i| (format!("x{i}"), format!("y{i}")))
            .collect();
        let err = edit_file_many(&sb, &rec, "src/a.rs", &edits).unwrap_err();
        assert!(matches!(err, ToolError::Invalid(_)), "{err}");
        assert!(err.to_string().contains("max 20"), "{err}");
        assert!(rec.touched().is_empty());
    }

    #[test]
    fn edits_empty_old_text_is_invalid() {
        let (d, sb) = project();
        let f = d.path().join("src/a.rs");
        std::fs::write(&f, "a").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        let edits = [
            ("a".to_string(), "b".to_string()),
            (String::new(), "c".to_string()),
        ];
        let err = edit_file_many(&sb, &rec, "src/a.rs", &edits).unwrap_err();
        assert!(matches!(err, ToolError::Invalid(_)), "{err}");
        assert!(err.to_string().starts_with("edit 2 of 2: "), "{err}");
        assert!(err.to_string().contains("create_file"), "{err}");
        // The first edit was fine, but nothing is written.
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "a");
    }

    #[test]
    fn single_edit_message_and_errors_are_unchanged() {
        let (d, sb) = project();
        let f = d.path().join("src/a.rs");
        std::fs::write(&f, "old\n").unwrap();
        let (_x, _s, rec) = recorder(&sb);
        assert_eq!(
            edit_file(&sb, &rec, "src/a.rs", "old", "new").unwrap(),
            "edited src/a.rs: -1 +1 lines"
        );
        let err = edit_file(&sb, &rec, "src/a.rs", "nope", "x").unwrap_err();
        let msg = err.to_string();
        assert!(!msg.contains("edit 1 of 1"), "{msg}");
        assert!(msg.contains("old_text was not found"), "{msg}");
    }
}
