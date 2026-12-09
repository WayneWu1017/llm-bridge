//! `llm-bridge init` / `uninit` through the real binary.

use std::process::{Command, Stdio};

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_llm-bridge"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn files_except_git(root: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(root).unwrap() {
        let name = e.unwrap().file_name().to_string_lossy().into_owned();
        if name != ".git" {
            out.push(name);
        }
    }
    out
}

#[test]
fn cli_init_and_uninit() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join(".git")).unwrap();
    let path = d.path().to_str().unwrap();

    let out = run(&["init", "--path", path]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("created   .mcp.json"), "{stdout}");
    assert!(
        d.path()
            .join(".agents/plugins/llm-bridge/plugin.json")
            .is_file()
    );

    let out = run(&["uninit", "--path", path]);
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("removed"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        files_except_git(d.path()).is_empty(),
        "{:?}",
        files_except_git(d.path())
    );
}

#[test]
fn cli_init_target_and_verify_flags() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join(".git")).unwrap();
    let path = d.path().to_str().unwrap();
    let out = run(&[
        "init",
        "--path",
        path,
        "--target",
        "claude",
        "--verify",
        "make test",
    ]);
    assert!(out.status.success());
    assert!(d.path().join(".mcp.json").is_file());
    assert!(!d.path().join(".codex").exists());
    let toml = std::fs::read_to_string(d.path().join(".llm-bridge.toml")).unwrap();
    assert!(toml.contains("make test"), "{toml}");
}

#[test]
fn cli_init_not_repo_fails() {
    let d = tempfile::tempdir().unwrap();
    let out = run(&["init", "--path", d.path().to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("git"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn cli_version() {
    let out = run(&["--version"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
    // The list is how a user tells whether this build has the Basalt server type.
    assert!(text.contains("server types: strata, basalt,"), "{text}");
}
