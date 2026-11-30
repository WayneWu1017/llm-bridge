//! Guess a verify (build/test) command from the files in the project root.

use std::path::Path;

pub fn detect_verify(root: &Path) -> Option<String> {
    let has = |name: &str| root.join(name).is_file();
    if has("Cargo.toml") {
        return Some("cargo check && cargo test --quiet".into());
    }
    if has("package.json") {
        return npm_has_real_test(&root.join("package.json")).then(|| "npm test".into());
    }
    if has("pyproject.toml") || has("setup.py") || has("pytest.ini") {
        return Some("pytest -q".into());
    }
    if has("go.mod") {
        return Some("go build ./... && go test ./...".into());
    }
    None
}

/// `scripts.test` exists and is not npm's placeholder.
fn npm_has_real_test(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    v["scripts"]["test"]
        .as_str()
        .is_some_and(|t| !t.contains("no test specified"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (name, body) in files {
            std::fs::write(d.path().join(name), body).unwrap();
        }
        d
    }

    #[test]
    fn detect_cargo() {
        let d = with(&[("Cargo.toml", "[package]\n")]);
        assert_eq!(
            detect_verify(d.path()).as_deref(),
            Some("cargo check && cargo test --quiet")
        );
    }

    #[test]
    fn detect_npm_with_real_test_script() {
        let d = with(&[("package.json", r#"{"scripts":{"test":"vitest run"}}"#)]);
        assert_eq!(detect_verify(d.path()).as_deref(), Some("npm test"));
    }

    #[test]
    fn detect_npm_default_script_is_none() {
        let d = with(&[(
            "package.json",
            r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#,
        )]);
        assert_eq!(detect_verify(d.path()), None);
        let d = with(&[("package.json", r#"{"name":"x"}"#)]);
        assert_eq!(detect_verify(d.path()), None);
    }

    #[test]
    fn detect_python() {
        let d = with(&[("pyproject.toml", "[project]\n")]);
        assert_eq!(detect_verify(d.path()).as_deref(), Some("pytest -q"));
    }

    #[test]
    fn detect_go() {
        let d = with(&[("go.mod", "module x\n")]);
        assert_eq!(
            detect_verify(d.path()).as_deref(),
            Some("go build ./... && go test ./...")
        );
    }

    #[test]
    fn detect_nothing() {
        let d = with(&[("README.md", "hi")]);
        assert_eq!(detect_verify(d.path()), None);
    }
}
