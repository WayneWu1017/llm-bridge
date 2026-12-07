//! edit_file (exact search/replace) and create_file. Both snapshot before writing.

use super::read::human_size;
use super::{MAX_MOVE_BYTES, ToolError, looks_binary};
use crate::sandbox::Sandbox;
use crate::store::TaskRecorder;

pub fn edit_file(
    sb: &Sandbox,
    rec: &TaskRecorder,
    path: &str,
    old_text: &str,
    new_text: &str,
) -> Result<String, ToolError> {
    let abs = sb.resolve(path)?;
    if old_text.is_empty() {
        return Err(ToolError::Invalid(
            "old_text is empty; to add a new file use create_file".into(),
        ));
    }
    let bytes = std::fs::read(&abs)?;
    if looks_binary(&bytes) {
        return Err(ToolError::Binary(path.to_string()));
    }
    let content = String::from_utf8(bytes).map_err(|_| {
        ToolError::Invalid(format!("'{path}' is not valid UTF-8; it cannot be edited"))
    })?;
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
    rec.before_write(&abs)?;
    std::fs::write(&abs, content.replacen(old.as_str(), new.as_str(), 1))?;
    Ok(format!(
        "edited {}: -{} +{} lines",
        sb.relative(&abs),
        old_text.lines().count(),
        new_text.lines().count()
    ))
}

pub fn create_file(
    sb: &Sandbox,
    rec: &TaskRecorder,
    path: &str,
    content: &str,
) -> Result<String, ToolError> {
    let abs = sb.resolve_new(path)?;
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
}
