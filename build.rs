//! Puts the short commit hash the binary is built from into `LLM_BRIDGE_COMMIT` ("" when the
//! source is not a git checkout, e.g. a source tarball), so `llm-bridge --version` can tell two
//! builds of the same version apart.

use std::path::Path;
use std::process::Command;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let git_dir = Path::new(&manifest_dir).join(".git");
    let mut commit = String::new();
    // Only this crate's own checkout counts: a tarball unpacked inside someone else's repository
    // must not get that repository's hash.
    if git_dir.exists() {
        if let Ok(out) = Command::new("git")
            .args(["rev-parse", "--short=7", "HEAD"])
            .current_dir(&manifest_dir)
            .output()
            && out.status.success()
        {
            commit = String::from_utf8_lossy(&out.stdout).trim().to_string();
        }
        // A new commit moves the branch file, a checkout moves HEAD; either one rebuilds.
        println!("cargo:rerun-if-changed=.git/HEAD");
        println!("cargo:rerun-if-changed=.git/packed-refs");
        if let Ok(head) = std::fs::read_to_string(git_dir.join("HEAD"))
            && let Some(reference) = head.trim().strip_prefix("ref: ")
        {
            println!("cargo:rerun-if-changed=.git/{reference}");
        }
    }
    println!("cargo:rustc-env=LLM_BRIDGE_COMMIT={commit}");
    println!("cargo:rerun-if-changed=build.rs");
}
