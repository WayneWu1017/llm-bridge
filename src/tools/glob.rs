//! Find files by name with a glob, with the same rules `grep` follows.

use std::time::{Duration, Instant};

use super::{MAX_DEP_GREP_SECS, MAX_GLOB_RESULTS, ToolError, project_walker, truncate_output};
use crate::sandbox::{Readable, Sandbox};

/// Matching FILES under `path` (default: the project root), relative paths sorted
/// alphabetically, at most [`MAX_GLOB_RESULTS`] of them.
pub fn glob(sb: &Sandbox, pattern: &str, path: Option<&str>) -> Result<String, ToolError> {
    glob_with_limit(sb, pattern, path, Duration::from_secs(MAX_DEP_GREP_SECS))
}

/// [`glob`] with an explicit wall-clock limit, which only applies inside a dependency.
pub fn glob_with_limit(
    sb: &Sandbox,
    pattern: &str,
    path: Option<&str>,
    dep_limit: Duration,
) -> Result<String, ToolError> {
    if pattern.is_empty() {
        return Err(ToolError::Invalid(
            "pattern must not be empty; e.g. \"*.rs\" or \"src/**/Button*\"".into(),
        ));
    }
    let (start, dep) = match sb.resolve_readable(path.unwrap_or("."))? {
        Readable::Path { abs, dep } => (abs, dep),
        Readable::DepList => {
            return Err(ToolError::Invalid(
                "search inside one package, e.g. path \"dep:<package>\"; list_dir {\"path\": \"dep:\"} shows them"
                    .into(),
            ));
        }
    };
    let mut ob = ignore::overrides::OverrideBuilder::new(&start);
    ob.add(pattern)
        .map_err(|e| ToolError::Invalid(format!("invalid glob: {e}")))?;
    let ov = ob
        .build()
        .map_err(|e| ToolError::Invalid(format!("invalid glob: {e}")))?;
    let mut walk = project_walker(sb, &start, dep);
    walk.overrides(ov);
    let began = Instant::now();
    let mut timed_out = false;
    let mut hits: Vec<String> = Vec::new();
    for entry in walk.build() {
        if dep && began.elapsed() >= dep_limit {
            timed_out = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        hits.push(sb.display_path(entry.path()));
    }
    if hits.is_empty() {
        return Ok(if timed_out {
            format!(
                "no files found before the search timed out after {}s; narrow with path",
                dep_limit.as_secs()
            )
        } else {
            format!("no files match {pattern}")
        });
    }
    hits.sort();
    let mut out = if hits.len() > MAX_GLOB_RESULTS {
        hits.truncate(MAX_GLOB_RESULTS);
        hits.join("\n")
            + &format!(
                "\n[showing first {MAX_GLOB_RESULTS}; more files match, narrow with a longer pattern or path]"
            )
    } else {
        hits.join("\n")
    };
    if timed_out {
        out.push_str(&format!(
            "
[search timed out after {}s; narrow with path]",
            dep_limit.as_secs()
        ));
    }
    Ok(truncate_output(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::read::tests::{project, project_with_deps};

    #[test]
    fn glob_finds_files_at_any_depth() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "x").unwrap();
        std::fs::create_dir_all(d.path().join("src/deep")).unwrap();
        std::fs::write(d.path().join("src/deep/b.rs"), "x").unwrap();
        std::fs::write(d.path().join("c.txt"), "x").unwrap();
        let out = glob(&sb, "*.rs", None).unwrap();
        assert_eq!(out, "src/a.rs\nsrc/deep/b.rs", "{out}");
    }

    #[test]
    fn glob_respects_gitignore() {
        let (d, sb) = project();
        std::fs::write(d.path().join("target/x.rs"), "x").unwrap();
        let out = glob(&sb, "*.rs", None).unwrap();
        assert!(!out.contains("target"), "{out}");
    }

    #[test]
    fn glob_hides_bridge_dir_and_git() {
        let (d, sb) = project();
        std::fs::create_dir_all(d.path().join(".llm-bridge")).unwrap();
        std::fs::write(d.path().join(".llm-bridge/x.rs"), "x").unwrap();
        std::fs::write(d.path().join(".git/x.rs"), "x").unwrap();
        let out = glob(&sb, "*.rs", None).unwrap();
        assert!(!out.contains(".llm-bridge"), "{out}");
        assert!(!out.contains(".git"), "{out}");
    }

    #[test]
    fn glob_lists_files_not_directories() {
        let (d, sb) = project();
        std::fs::create_dir_all(d.path().join("src/deep")).unwrap();
        std::fs::write(d.path().join("src/a.rs"), "x").unwrap();
        let out = glob(&sb, "**/*", None).unwrap();
        // `src` and `src/deep` match the pattern too, but only files are listed.
        assert!(out.lines().any(|l| l == "src/a.rs"), "{out}");
        assert!(
            !out.lines().any(|l| l.trim_end_matches('/') == "src"),
            "{out}"
        );
        assert!(
            !out.lines().any(|l| l.trim_end_matches('/') == "src/deep"),
            "{out}"
        );
    }

    #[test]
    fn glob_caps_results_at_200() {
        let (d, sb) = project();
        // Alphabetically, f000..f199 come first and f200..f249 are cut.
        for i in 0..250 {
            std::fs::write(d.path().join(format!("src/f{i:03}.txt")), "x").unwrap();
        }
        let out = glob(&sb, "*.txt", None).unwrap();
        let file_lines: Vec<&str> = out.lines().filter(|l| !l.starts_with('[')).collect();
        assert_eq!(file_lines.len(), 200, "{out}");
        assert_eq!(file_lines.last().unwrap(), &"src/f199.txt".to_string());
        assert!(!out.contains("f200"), "{out}");
        assert!(
            out.contains(
                "[showing first 200; more files match, narrow with a longer pattern or path]"
            ),
            "{out}"
        );
    }

    #[test]
    fn glob_no_match_says_so() {
        let (_d, sb) = project();
        let out = glob(&sb, "*.zzz", None).unwrap();
        assert_eq!(out, "no files match *.zzz", "{out}");
    }

    #[test]
    fn glob_invalid_pattern_is_invalid() {
        let (_d, sb) = project();
        assert!(matches!(glob(&sb, "[", None), Err(ToolError::Invalid(_))));
    }

    #[test]
    fn glob_empty_pattern_is_invalid() {
        let (_d, sb) = project();
        assert!(matches!(glob(&sb, "", None), Err(ToolError::Invalid(_))));
    }

    #[test]
    fn glob_path_limits_the_search() {
        let (d, sb) = project();
        std::fs::create_dir_all(d.path().join("src/keep")).unwrap();
        std::fs::write(d.path().join("src/keep/a.rs"), "x").unwrap();
        std::fs::write(d.path().join("src/b.rs"), "x").unwrap();
        let out = glob(&sb, "*.rs", Some("src/keep")).unwrap();
        assert_eq!(out, "src/keep/a.rs", "{out}");
    }

    #[test]
    fn glob_path_outside_the_root_is_refused() {
        let (_d, sb) = project();
        assert!(matches!(
            glob(&sb, "*.rs", Some("../x")),
            Err(ToolError::Sandbox(_))
        ));
    }

    #[test]
    fn glob_searches_a_dependency() {
        let (_d, sb, _dir) = project_with_deps();
        let out = glob(&sb, "*.rs", Some("dep:foo")).unwrap();
        assert!(out.contains("dep:foo@1.0.0/src/lib.rs"), "{out}");
    }

    #[test]
    fn glob_dep_list_path_is_an_error() {
        let (_d, sb, _dir) = project_with_deps();
        let err = glob(&sb, "*.rs", Some("dep:")).unwrap_err();
        assert!(err.to_string().contains("dep:<package>"), "{err}");
    }

    #[test]
    fn glob_dependency_time_limit_returns_a_hint() {
        let (_d, sb, _dir) = project_with_deps();
        let out = glob_with_limit(&sb, "*.rs", Some("dep:foo"), Duration::ZERO).unwrap();
        assert!(out.contains("timed out"), "{out}");
    }
}
