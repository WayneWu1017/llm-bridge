//! edit_file (exact search/replace) and create_file. Both snapshot before writing.

use super::{ToolError, looks_binary};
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
