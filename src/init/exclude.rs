//! `<git dir>/info/exclude`: the local, never-committed ignore list. `init --local` keeps
//! the files it writes in one marked block there.

use std::path::{Path, PathBuf};

pub const START: &str = "# llm-bridge:start";
pub const END: &str = "# llm-bridge:end";

/// `<git dir>/info/exclude`. Follows a `.git` *file* (`gitdir: <path>`, relative paths are
/// relative to `root`) and, if that git dir has a `commondir` file (a linked worktree),
/// the common dir it names: `info/exclude` lives there.
pub fn exclude_path(root: &Path) -> Result<PathBuf, String> {
    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).map_err(|e| format!(".git: {e}"))?;
        let target = text
            .lines()
            .find_map(|l| l.strip_prefix("gitdir:"))
            .map(str::trim)
            .ok_or_else(|| ".git is a file without a `gitdir:` line".to_string())?;
        root.join(target) // an absolute `target` replaces `root`
    } else {
        return Err(format!("{}: no .git here", root.display()));
    };
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => git_dir.join(text.trim()),
        Err(_) => git_dir,
    };
    Ok(common.join("info").join("exclude"))
}

/// New text of the exclude file. `add` / `remove` are project-relative paths ("/"-separated,
/// no leading slash). Block entries = (old entries ∪ add) − remove, each written as
/// `/<path>`. Text outside the block is never changed. `None` = the file ends up empty.
///
/// Appending to a file without a final newline puts the block right after a separator
/// newline and leaves the block's last line unterminated, so removing the block can tell
/// and give the original bytes back.
pub fn update(existing: Option<&str>, add: &[&str], remove: &[&str]) -> Option<String> {
    let text = existing.unwrap_or("");
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let bare = |l: &str| l.trim_end_matches(['\r', '\n']).to_string();
    // The first END and the nearest START above it: a stray marker earlier in the file
    // (or an unpaired one) is not ours.
    let end = lines.iter().position(|l| bare(l) == END);
    let start = end.and_then(|e| (0..e).rev().find(|&i| bare(lines[i]) == START));
    let block = start.zip(end);

    let old_entries: Vec<String> = match block {
        Some((s, e)) => lines[s + 1..e]
            .iter()
            .map(|l| bare(l))
            .filter(|l| !l.is_empty())
            .collect(),
        None => Vec::new(),
    };
    let mut entries = old_entries.clone();
    for path in add {
        let entry = format!("/{path}");
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    let gone: Vec<String> = remove.iter().map(|p| format!("/{p}")).collect();
    entries.retain(|e| !gone.contains(e));
    if entries == old_entries {
        return existing.map(String::from);
    }

    let (before, after, end_suffix) = match block {
        Some((s, e)) => {
            let end_line = lines[e];
            let suffix = &end_line[end_line.trim_end_matches(['\r', '\n']).len()..];
            (
                lines[..s].concat(),
                lines[e + 1..].concat(),
                suffix.to_string(),
            )
        }
        None if text.is_empty() || text.ends_with('\n') => {
            (text.to_string(), String::new(), eol.to_string())
        }
        None => (format!("{text}{eol}"), String::new(), String::new()),
    };
    let result = if entries.is_empty() {
        // The END line had no newline only if we appended after an unterminated line.
        let before = if after.is_empty() && end_suffix.is_empty() {
            before.strip_suffix(eol).unwrap_or(&before).to_string()
        } else {
            before
        };
        format!("{before}{after}")
    } else {
        let body: String = entries.iter().map(|e| format!("{e}{eol}")).collect();
        format!("{before}{START}{eol}{body}{END}{end_suffix}{after}")
    };
    (!result.is_empty()).then_some(result)
}

/// `git ls-files --error-unmatch` succeeds for `rel`. Any failure (no git, not a repo) → false.
pub fn is_tracked(root: &Path, rel: &str) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--error-unmatch", "--", rel])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canon(p: &Path) -> PathBuf {
        dunce::canonicalize(p).unwrap()
    }

    #[test]
    fn path_for_plain_git_dir() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".git/info")).unwrap();
        let p = exclude_path(d.path()).unwrap();
        assert_eq!(
            canon(p.parent().unwrap()),
            canon(&d.path().join(".git/info"))
        );
        assert_eq!(p.file_name().unwrap(), "exclude");
    }

    #[test]
    fn path_follows_gitdir_file() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(d.path().join("real.git/info")).unwrap();
        std::fs::write(root.join(".git"), "gitdir: ../real.git\n").unwrap();
        let p = exclude_path(&root).unwrap();
        assert_eq!(
            canon(p.parent().unwrap()),
            canon(&d.path().join("real.git/info"))
        );
    }

    #[test]
    fn path_follows_commondir() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("wt");
        std::fs::create_dir_all(&root).unwrap();
        let common = d.path().join("main.git");
        std::fs::create_dir_all(common.join("info")).unwrap();
        std::fs::create_dir_all(common.join("worktrees/w")).unwrap();
        std::fs::write(common.join("worktrees/w/commondir"), "../..\n").unwrap();
        std::fs::write(
            root.join(".git"),
            format!("gitdir: {}\n", common.join("worktrees/w").display()),
        )
        .unwrap();
        let p = exclude_path(&root).unwrap();
        assert_eq!(canon(p.parent().unwrap()), canon(&common.join("info")));
    }

    #[test]
    fn path_without_git_is_error() {
        let d = tempfile::tempdir().unwrap();
        assert!(exclude_path(d.path()).is_err());
    }

    const BLOCK: &str = "# llm-bridge:start\n/.mcp.json\n# llm-bridge:end\n";

    #[test]
    fn adds_block_to_missing_file() {
        assert_eq!(update(None, &[".mcp.json"], &[]), Some(BLOCK.to_string()));
    }

    #[test]
    fn keeps_outside_text_byte_for_byte() {
        for original in [
            "*.log\nmine",
            "*.log\nmine\n",
            "*.log\r\nmine\r\n",
            "*.log\r\nmine",
        ] {
            let added = update(Some(original), &["a", "b"], &[]).unwrap();
            assert!(
                added.starts_with(original.trim_end_matches(['\r', '\n'])),
                "{added:?}"
            );
            assert!(added.contains("/a") && added.contains("/b"), "{added:?}");
            let removed = update(Some(&added), &[], &["a", "b"]);
            assert_eq!(removed.as_deref(), Some(original), "from {original:?}");
        }
    }

    #[test]
    fn adds_merge_into_existing_block() {
        let once = update(Some("x\n"), &["a"], &[]).unwrap();
        let twice = update(Some(&once), &["b"], &[]).unwrap();
        assert_eq!(twice.matches("# llm-bridge:start").count(), 1);
        assert_eq!(twice.matches("/a\n").count(), 1);
        assert_eq!(twice.matches("/b\n").count(), 1);
        assert_eq!(update(Some(&twice), &["b"], &[]).unwrap(), twice);
    }

    #[test]
    fn remove_shrinks_then_drops_block() {
        let both = update(Some("x\n"), &["a", "b"], &[]).unwrap();
        let one = update(Some(&both), &[], &["a"]).unwrap();
        assert!(one.contains("/b") && !one.contains("/a"), "{one:?}");
        assert_eq!(update(Some(&one), &[], &["b"]).as_deref(), Some("x\n"));
    }

    #[test]
    fn empty_result_is_none() {
        assert_eq!(update(Some(BLOCK), &[], &[".mcp.json"]), None);
    }

    #[test]
    fn unchanged_when_nothing_to_do() {
        assert_eq!(update(Some("x\n"), &[], &["nope"]), Some("x\n".to_string()));
        assert_eq!(update(None, &[], &["nope"]), None);
        assert_eq!(update(Some(BLOCK), &[], &["nope"]), Some(BLOCK.to_string()));
    }

    #[test]
    fn unpaired_marker_is_not_a_block() {
        let text = "# llm-bridge:start\n/stray\n";
        let out = update(Some(text), &["a"], &[]).unwrap();
        assert!(out.starts_with(text), "{out:?}");
        // Our own block is found, not the stray marker above it.
        assert_eq!(update(Some(&out), &[], &["a"]).as_deref(), Some(text));
    }

    fn git_available() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn tracked_true_for_added_file() {
        if !git_available() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(d.path())
                .args(args)
                .output()
                .unwrap()
        };
        git(&["init", "-q"]);
        std::fs::write(d.path().join("f"), "x").unwrap();
        std::fs::write(d.path().join("g"), "x").unwrap();
        git(&["add", "f"]);
        assert!(is_tracked(d.path(), "f"));
        assert!(!is_tracked(d.path(), "g"));
    }

    #[test]
    fn tracked_false_for_fake_repo() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(".git")).unwrap();
        std::fs::write(d.path().join("f"), "x").unwrap();
        assert!(!is_tracked(d.path(), "f"));
    }
}
