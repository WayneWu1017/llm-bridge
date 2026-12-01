//! Runs the project's verify command (build/test) after the model says it is done.

use std::path::Path;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::config::ProjectConfig;

pub const VERIFY_TAIL_LINES: usize = 30;

/// Tool parameter first, then `.llm-bridge.toml`; blank means none.
pub fn resolve_verify(param: Option<&str>, project: &ProjectConfig) -> Option<String> {
    let non_blank = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
    param
        .and_then(non_blank)
        .or_else(|| project.verify.as_deref().and_then(non_blank))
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
pub async fn run_verify(cmd: &str, cwd: &Path, timeout: Duration) -> VerifyResult {
    run_verify_cancellable(cmd, cwd, timeout, &CancellationToken::new()).await
}

/// Like [`run_verify`], but `cancel` stops the command (whole process tree) early.
pub async fn run_verify_cancellable(
    cmd: &str,
    cwd: &Path,
    timeout: Duration,
    cancel: &CancellationToken,
) -> VerifyResult {
    let mut command = shell_command(cmd);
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
    c.arg("/C").raw_arg(cmd);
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
        let r = run_verify("exit 0", d.path(), Duration::from_secs(30)).await;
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
        let r = run_verify(cmd, d.path(), Duration::from_secs(30)).await;
        assert!(!r.passed);
        assert_eq!(r.exit_code, Some(1));
        let lines: Vec<&str> = r.tail.lines().collect();
        assert_eq!(lines.len(), 30, "{}", r.tail);
        assert_eq!(lines.last().unwrap().trim(), "line 50");
        assert_eq!(lines[0].trim(), "line 21");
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
            run_verify(cmd, d.path(), Duration::from_secs(30))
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
        let r = run_verify(cmd, d.path(), Duration::from_millis(300)).await;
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
        let r = run_verify(cmd, d.path(), Duration::from_millis(300)).await;
        assert!(r.timed_out);
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(
            !d.path().join("after.txt").exists(),
            "grandchild survived the timeout"
        );
    }
}
