//! Runs the project's verify command (build/test) after the model says it is done.

use std::path::Path;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::config::ProjectConfig;

pub const VERIFY_TAIL_LINES: usize = 30;

/// Tool parameter first, then `.llm-bridge.toml`; blank means none.
pub fn resolve_verify(param: Option<&str>, project: &ProjectConfig) -> Option<String> {
    param
        .and_then(non_blank)
        .or_else(|| project.verify.as_deref().and_then(non_blank))
}

/// `check` from `.llm-bridge.toml`, else this task's verify command; blank means none.
pub fn resolve_check(project: &ProjectConfig, verify: Option<&str>) -> Option<String> {
    project
        .check
        .as_deref()
        .and_then(non_blank)
        .or_else(|| verify.and_then(non_blank))
}

fn non_blank(s: &str) -> Option<String> {
    (!s.trim().is_empty()).then(|| s.trim().to_string())
}

/// Replace each `${NAME}` (NAME = `[A-Za-z_][A-Za-z0-9_]*`) with `lookup(NAME)`, or ""
/// when it is unset. Anything else, including a lone `$` or an unclosed `${`, stays as is.
pub fn expand_env(value: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let name_len = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        let name = &after[..name_len];
        let valid = after[name_len..].starts_with('}')
            && name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
        if valid {
            out.push_str(&lookup(name).unwrap_or_default());
            rest = &after[name_len + 1..];
        } else {
            out.push_str("${");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// The project's `[env]`, expanded against llm-bridge's own environment, sorted by key.
pub fn resolve_env(project: &ProjectConfig) -> Vec<(String, String)> {
    project
        .env
        .iter()
        .map(|(k, v)| (k.clone(), expand_env(v, |n| std::env::var(n).ok())))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyResult {
    pub passed: bool,
    pub exit_code: Option<i32>,
    /// Last [`VERIFY_TAIL_LINES`] lines of stdout followed by stderr.
    pub tail: String,
    pub timed_out: bool,
}

/// `cmd /C` on Windows, `sh -c` elsewhere, with `cwd` as working directory.
pub async fn run_verify(
    cmd: &str,
    cwd: &Path,
    timeout: Duration,
    env: &[(String, String)],
) -> VerifyResult {
    run_verify_cancellable(cmd, cwd, timeout, &CancellationToken::new(), env).await
}

/// Like [`run_verify`], but `cancel` stops the command (whole process tree) early.
pub async fn run_verify_cancellable(
    cmd: &str,
    cwd: &Path,
    timeout: Duration,
    cancel: &CancellationToken,
    env: &[(String, String)],
) -> VerifyResult {
    let mut command = shell_command(cmd);
    command.envs(env.iter().map(|(k, v)| (k, v)));
    command
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            return VerifyResult {
                passed: false,
                exit_code: None,
                tail: format!("failed to start verify command: {e}"),
                timed_out: false,
            };
        }
    };
    let pid = child.id();
    let wait = child.wait_with_output();
    tokio::pin!(wait);
    let outcome = tokio::select! {
        r = tokio::time::timeout(timeout, &mut wait) => Some(r),
        _ = cancel.cancelled() => None,
    };
    if !matches!(outcome, Some(Ok(_))) {
        // Kill the whole tree while the shell is still alive, so its children are found.
        if let Some(pid) = pid {
            kill_tree(pid).await;
        }
    }
    let Some(outcome) = outcome else {
        return VerifyResult {
            passed: false,
            exit_code: None,
            tail: "verify command cancelled".into(),
            timed_out: false,
        };
    };
    match outcome {
        Ok(Ok(out)) => {
            let mut all = String::from_utf8_lossy(&out.stdout).into_owned();
            all.push_str(&String::from_utf8_lossy(&out.stderr));
            VerifyResult {
                passed: out.status.success(),
                exit_code: out.status.code(),
                tail: tail_lines(&all, VERIFY_TAIL_LINES),
                timed_out: false,
            }
        }
        Ok(Err(e)) => VerifyResult {
            passed: false,
            exit_code: None,
            tail: format!("verify command failed: {e}"),
            timed_out: false,
        },
        Err(_) => VerifyResult {
            passed: false,
            exit_code: None,
            tail: format!("verify command timed out after {}s", timeout.as_secs()),
            timed_out: true,
        },
    }
}

#[cfg(windows)]
fn shell_command(cmd: &str) -> tokio::process::Command {
    let mut c = tokio::process::Command::new("cmd");
    // raw_arg: hand the command line to cmd.exe untouched (no extra quoting).
    // /S makes cmd remove exactly the outer pair added here, so the command's own quotes stay.
    c.args(["/S", "/C"]).raw_arg(format!("\"{cmd}\""));
    c
}

#[cfg(not(windows))]
fn shell_command(cmd: &str) -> tokio::process::Command {
    let mut c = tokio::process::Command::new("sh");
    // Own process group, so a timeout can kill everything the shell started.
    c.arg("-c").arg(cmd).process_group(0);
    c
}

#[cfg(windows)]
async fn kill_tree(pid: u32) {
    let _ = tokio::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await;
}

#[cfg(not(windows))]
async fn kill_tree(pid: u32) {
    let _ = tokio::process::Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await;
}

fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(verify: Option<&str>) -> ProjectConfig {
        ProjectConfig {
            verify: verify.map(String::from),
            ..Default::default()
        }
    }

    #[test]
    fn resolve_prefers_param() {
        assert_eq!(
            resolve_verify(Some("a"), &project(Some("b"))).as_deref(),
            Some("a")
        );
    }

    #[test]
    fn resolve_falls_back_to_project() {
        assert_eq!(
            resolve_verify(None, &project(Some("b"))).as_deref(),
            Some("b")
        );
    }

    fn project_with_check(check: Option<&str>) -> ProjectConfig {
        ProjectConfig {
            check: check.map(String::from),
            ..Default::default()
        }
    }

    #[test]
    fn resolve_check_prefers_check_then_verify() {
        assert_eq!(
            resolve_check(&project_with_check(Some("cargo check")), Some("cargo test")).as_deref(),
            Some("cargo check")
        );
        assert_eq!(
            resolve_check(&project_with_check(None), Some("cargo test")).as_deref(),
            Some("cargo test")
        );
    }

    #[test]
    fn resolve_check_none_when_nothing_or_blank() {
        assert_eq!(resolve_check(&project_with_check(None), None), None);
        assert_eq!(resolve_check(&project_with_check(Some("  ")), None), None);
        assert_eq!(
            resolve_check(&project_with_check(Some("  ")), Some("x")).as_deref(),
            Some("x")
        );
        assert_eq!(resolve_check(&project_with_check(None), Some("  ")), None);
    }

    #[test]
    fn resolve_empty_is_none() {
        assert_eq!(resolve_verify(Some("  "), &project(None)), None);
        assert_eq!(resolve_verify(None, &project(Some(""))), None);
        assert_eq!(
            resolve_verify(Some(""), &project(Some("b"))).as_deref(),
            Some("b")
        );
    }

    #[tokio::test]
    async fn passing_command() {
        let d = tempfile::tempdir().unwrap();
        let r = run_verify("exit 0", d.path(), Duration::from_secs(30), &[]).await;
        assert!(r.passed);
        assert_eq!(r.exit_code, Some(0));
        assert!(!r.timed_out);
    }

    #[tokio::test]
    async fn failing_command_tail() {
        let d = tempfile::tempdir().unwrap();
        let cmd = if cfg!(windows) {
            "(for /L %i in (1,1,50) do @echo line %i) & exit 1"
        } else {
            "for i in $(seq 1 50); do echo line $i; done; exit 1"
        };
        let r = run_verify(cmd, d.path(), Duration::from_secs(30), &[]).await;
        assert!(!r.passed);
        assert_eq!(r.exit_code, Some(1));
        let lines: Vec<&str> = r.tail.lines().collect();
        assert_eq!(lines.len(), 30, "{}", r.tail);
        assert_eq!(lines.last().unwrap().trim(), "line 50");
        assert_eq!(lines[0].trim(), "line 21");
    }

    /// `cmd /C` alone drops the first and last quote of a line that starts with one and has
    /// more than two, which breaks a quoted program path.
    #[cfg(windows)]
    #[tokio::test]
    async fn quoted_commands_keep_their_quotes() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("with space");
        std::fs::create_dir(&dir).unwrap();
        let bat = dir.join("env.bat");
        std::fs::write(&bat, "@echo env-loaded").unwrap();
        let bat = bat.display();
        for cmd in [format!("\"{bat}\""), format!("\"{bat}\" && echo \"done\"")] {
            let r = run_verify(&cmd, d.path(), Duration::from_secs(30), &[]).await;
            assert!(r.passed, "{cmd}: {r:?}");
            assert!(r.tail.contains("env-loaded"), "{cmd}: {r:?}");
        }
    }

    #[tokio::test]
    async fn runs_in_cwd() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("marker.txt"), "x").unwrap();
        let cmd = if cfg!(windows) {
            "if exist marker.txt (exit 0) else (exit 3)"
        } else {
            "test -f marker.txt"
        };
        assert!(
            run_verify(cmd, d.path(), Duration::from_secs(30), &[])
                .await
                .passed
        );
    }

    #[tokio::test]
    async fn timeout_kills() {
        let d = tempfile::tempdir().unwrap();
        let cmd = if cfg!(windows) {
            "ping -n 10 127.0.0.1 >nul"
        } else {
            "sleep 10"
        };
        let start = std::time::Instant::now();
        let r = run_verify(cmd, d.path(), Duration::from_millis(300), &[]).await;
        assert!(r.timed_out);
        assert!(!r.passed);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn timeout_kills_grandchildren() {
        let d = tempfile::tempdir().unwrap();
        // A nested shell: killing only the outer shell would leave this one running.
        let cmd = if cfg!(windows) {
            r#"cmd /C "ping -n 3 127.0.0.1 >nul & echo x > after.txt""#
        } else {
            "sh -c 'sleep 2; echo x > after.txt'"
        };
        let r = run_verify(cmd, d.path(), Duration::from_millis(300), &[]).await;
        assert!(r.timed_out);
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(
            !d.path().join("after.txt").exists(),
            "grandchild survived the timeout"
        );
    }

    #[test]
    fn expand_env_cases() {
        let lookup = |k: &str| (k == "A").then(|| "1".to_string());
        assert_eq!(expand_env("x${A}y", lookup), "x1y");
        assert_eq!(expand_env("${MISSING}", lookup), "");
        assert_eq!(expand_env("$A ${ bad} ${A", lookup), "$A ${ bad} ${A");
        assert_eq!(expand_env("${A}${A}", lookup), "11");
    }

    #[tokio::test]
    async fn verify_sees_env() {
        let d = tempfile::tempdir().unwrap();
        let cmd = if cfg!(windows) {
            r#"if "%LB_TEST%"=="ok" (exit 0) else (exit 1)"#
        } else {
            r#"test "$LB_TEST" = ok"#
        };
        let env = vec![("LB_TEST".to_string(), "ok".to_string())];
        let r = run_verify(cmd, d.path(), Duration::from_secs(30), &env).await;
        assert!(r.passed, "{r:?}");
    }

    #[test]
    fn resolve_env_expands_from_process_env() {
        let mut p = project(None);
        p.env.insert("B".into(), "pre;${PATH}".into());
        let env = resolve_env(&p);
        assert_eq!(env.len(), 1);
        assert_eq!(env[0].0, "B");
        assert_eq!(env[0].1, format!("pre;{}", std::env::var("PATH").unwrap()));
    }
}
