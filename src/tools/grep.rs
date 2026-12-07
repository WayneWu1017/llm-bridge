//! Regex search that respects .gitignore and skips binary files.

use grep_regex::RegexMatcher;
use grep_searcher::{BinaryDetection, SearcherBuilder, sinks};

use std::time::{Duration, Instant};

use super::{MAX_DEP_GREP_SECS, MAX_GREP_LINE_CHARS, ToolError, looks_binary, truncate_output};
use crate::sandbox::{Readable, Sandbox};

pub const MAX_GREP_MATCHES: usize = 100;

/// Lines matching `pattern` as `rel/path:line: text`, at most [`MAX_GREP_MATCHES`].
pub fn grep(
    sb: &Sandbox,
    pattern: &str,
    path: Option<&str>,
    glob: Option<&str>,
) -> Result<String, ToolError> {
    grep_with_limit(
        sb,
        pattern,
        path,
        glob,
        Duration::from_secs(MAX_DEP_GREP_SECS),
    )
}

/// [`grep`] with an explicit wall-clock limit, which only applies inside a dependency.
pub fn grep_with_limit(
    sb: &Sandbox,
    pattern: &str,
    path: Option<&str>,
    glob: Option<&str>,
    dep_limit: Duration,
) -> Result<String, ToolError> {
    let matcher = RegexMatcher::new_line_matcher(pattern)
        .map_err(|e| ToolError::Invalid(format!("invalid regex: {e}")))?;
    let (start, dep) = match sb.resolve_readable(path.unwrap_or("."))? {
        Readable::Path { abs, dep } => (abs, dep),
        Readable::DepList => {
            return Err(ToolError::Invalid(
                "search inside one package, e.g. path \"dep:<package>\"; list_dir {\"path\": \"dep:\"} shows them"
                    .into(),
            ));
        }
    };
    let mut walk = ignore::WalkBuilder::new(&start);
    let sb_filter = sb.clone();
    walk.hidden(false)
        .filter_entry(move |e| e.file_name() != ".git" && !sb_filter.is_bridge_dir(e.path()));
    if dep {
        walk.standard_filters(false);
    }
    let began = Instant::now();
    let mut timed_out = false;
    if let Some(g) = glob {
        let mut ob = ignore::overrides::OverrideBuilder::new(&start);
        ob.add(g)
            .map_err(|e| ToolError::Invalid(format!("invalid glob: {e}")))?;
        let ov = ob
            .build()
            .map_err(|e| ToolError::Invalid(format!("invalid glob: {e}")))?;
        walk.overrides(ov);
    }
    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\0'))
        .line_number(true)
        .build();

    let mut hits: Vec<String> = Vec::new();
    let mut more = false;
    for entry in walk.build() {
        if dep && began.elapsed() >= dep_limit {
            timed_out = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = sb.display_path(entry.path());
        let mut file_hits = Vec::new();
        let _ = searcher.search_path(
            &matcher,
            entry.path(),
            sinks::Lossy(|lnum, line| {
                file_hits.push(format!("{rel}:{lnum}: {}", cut_line(line.trim_end())));
                Ok(true)
            }),
        );
        // quit-on-NUL can still report hits that appear before the NUL byte.
        if file_hits.is_empty() || is_binary_file(entry.path()) {
            continue;
        }
        for h in file_hits {
            if hits.len() == MAX_GREP_MATCHES {
                more = true;
                break;
            }
            hits.push(h);
        }
        if more {
            break;
        }
    }
    if hits.is_empty() {
        return Ok(if timed_out {
            "no matches found before the search timed out; narrow with path or glob".to_string()
        } else {
            format!("no matches for /{pattern}/")
        });
    }
    let mut out = hits.join("\n");
    if more {
        out.push_str(&format!(
            "\n[showing first {MAX_GREP_MATCHES}; more matches exist, narrow with path or glob]"
        ));
    }
    if timed_out {
        out.push_str(&format!(
            "
[search timed out after {}s; narrow with path or glob]",
            dep_limit.as_secs()
        ));
    }
    Ok(truncate_output(out))
}

/// At most [`MAX_GREP_LINE_CHARS`] characters, with `…` when something was cut.
fn cut_line(line: &str) -> String {
    match line.char_indices().nth(MAX_GREP_LINE_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_string(),
    }
}

fn is_binary_file(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut buf = [0u8; 8192];
    std::fs::File::open(path)
        .and_then(|mut f| f.read(&mut buf))
        .map(|n| looks_binary(&buf[..n]))
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::read::tests::project;

    use crate::tools::read::tests::project_with_deps;

    #[test]
    fn grep_searches_a_dependency_and_prefixes_paths() {
        let (_d, sb, _dir) = project_with_deps();
        let out = grep(&sb, "marker", Some("dep:foo"), None).unwrap();
        assert!(
            out.contains("dep:foo@1.0.0/src/lib.rs:1: pub fn marker() {}"),
            "{out}"
        );
        assert!(!out.contains("bar"), "{out}");
    }

    #[test]
    fn grep_in_a_dependency_ignores_gitignore() {
        let (_d, sb, dir) = project_with_deps();
        std::fs::write(
            dir.join(".gitignore"),
            "src/hidden.rs
",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/hidden.rs"),
            "needle
",
        )
        .unwrap();
        let out = grep(&sb, "needle", Some("dep:foo"), None).unwrap();
        assert!(
            out.contains("dep:foo@1.0.0/src/hidden.rs:1: needle"),
            "{out}"
        );
    }

    #[test]
    fn grep_dep_list_path_is_an_error() {
        let (_d, sb, _dir) = project_with_deps();
        let err = grep(&sb, "x", Some("dep:"), None).unwrap_err();
        assert!(err.to_string().contains("dep:<package>"), "{err}");
    }

    #[test]
    fn grep_dependency_time_limit_returns_a_hint() {
        let (_d, sb, _dir) = project_with_deps();
        let out = grep_with_limit(&sb, "marker", Some("dep:foo"), None, Duration::ZERO).unwrap();
        assert!(out.contains("timed out"), "{out}");
    }

    #[test]
    fn grep_project_paths_do_not_time_out() {
        let (d, sb, _dir) = project_with_deps();
        std::fs::write(
            d.path().join("src/a.rs"),
            "marker
",
        )
        .unwrap();
        let out = grep_with_limit(&sb, "marker", Some("src"), None, Duration::ZERO).unwrap();
        assert!(out.contains("src/a.rs:1: marker"), "{out}");
    }

    #[test]
    fn grep_finds_matches_and_skips_ignored() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "fn alpha() {}\nfn beta() {}\n").unwrap();
        std::fs::write(d.path().join("target/a.rs"), "fn alpha() {}\n").unwrap();
        let out = grep(&sb, "alpha", None, None).unwrap();
        assert!(out.contains("src/a.rs:1: fn alpha() {}"));
        assert!(!out.contains("target"));
    }

    #[test]
    fn grep_glob_filters_files() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/a.rs"), "needle\n").unwrap();
        std::fs::write(d.path().join("src/b.txt"), "needle\n").unwrap();
        let out = grep(&sb, "needle", None, Some("*.rs")).unwrap();
        assert!(out.contains("src/a.rs"));
        assert!(!out.contains("src/b.txt"));
    }

    #[test]
    fn grep_caps_results() {
        let (d, sb) = project();
        let text: String = (0..200).map(|i| format!("hit {i}\n")).collect();
        std::fs::write(d.path().join("src/many.txt"), text).unwrap();
        let out = grep(&sb, "hit", None, None).unwrap();
        assert_eq!(out.lines().filter(|l| l.starts_with("src/")).count(), 100);
        assert!(out.contains("more matches"));
    }

    #[test]
    fn grep_skips_bridge_dir() {
        let (d, sb) = project();
        std::fs::create_dir_all(d.path().join(".llm-bridge/tasks")).unwrap();
        std::fs::write(d.path().join(".llm-bridge/tasks/s.json"), "needle\n").unwrap();
        std::fs::write(d.path().join("src/a.txt"), "needle\n").unwrap();
        let out = grep(&sb, "needle", None, None).unwrap();
        assert!(out.contains("src/a.txt"));
        assert!(!out.contains(".llm-bridge"), "{out}");
    }

    #[test]
    fn grep_truncates_long_lines() {
        let (d, sb) = project();
        let long = format!("needle {}\n", "x".repeat(1000));
        std::fs::write(d.path().join("src/min.js"), long).unwrap();
        let out = grep(&sb, "needle", None, None).unwrap();
        let line = out.lines().next().unwrap();
        let prefix = "src/min.js:1: ";
        assert!(line.starts_with(prefix), "{line}");
        assert!(line.ends_with('…'), "{line}");
        assert_eq!(
            line.chars().count(),
            prefix.chars().count() + MAX_GREP_LINE_CHARS + 1
        );
    }

    #[test]
    fn grep_keeps_lines_at_the_limit() {
        let (d, sb) = project();
        let text = format!("{}\n", "y".repeat(MAX_GREP_LINE_CHARS));
        std::fs::write(d.path().join("src/ok.txt"), text).unwrap();
        let out = grep(&sb, "y", None, None).unwrap();
        assert!(!out.contains('…'), "{out}");
    }

    #[test]
    fn grep_skips_binary() {
        let (d, sb) = project();
        std::fs::write(d.path().join("src/b.bin"), b"needle\0\x01\x02").unwrap();
        std::fs::write(d.path().join("src/t.txt"), "needle\n").unwrap();
        let out = grep(&sb, "needle", None, None).unwrap();
        assert!(out.contains("src/t.txt"));
        assert!(!out.contains("b.bin"));
    }

    #[test]
    fn grep_bad_regex_is_invalid() {
        let (_d, sb) = project();
        assert!(matches!(
            grep(&sb, "(", None, None),
            Err(ToolError::Invalid(_))
        ));
    }
}
