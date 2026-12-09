//! The version text `llm-bridge --version` and `bridge_status` show.
//!
//! The version number alone cannot tell two builds apart (a development build and the release it
//! is based on both say `0.4.0`), so the commit the binary was built from comes with it, and
//! `--version` also lists the server types this build knows: a build without `basalt` in that
//! list cannot be set to the Basalt server type.

use crate::server_kind::ServerKind;

const PACKAGE: &str = env!("CARGO_PKG_VERSION");
/// Short commit hash from `build.rs`; empty when the source was not a git checkout.
const COMMIT: &str = env!("LLM_BRIDGE_COMMIT");

/// `0.4.0 (a1b2c3d)`, or just `0.4.0` when the commit is unknown.
pub fn build_id() -> String {
    compose(PACKAGE, COMMIT)
}

/// What `--version` prints after the program name: the build id and the known server types.
pub fn long_version() -> String {
    let kinds: Vec<&str> = ServerKind::ALL.iter().map(|k| k.as_str()).collect();
    format!("{}\nserver types: {}", build_id(), kinds.join(", "))
}

fn compose(package: &str, commit: &str) -> String {
    if commit.is_empty() {
        package.to_string()
    } else {
        format!("{package} ({commit})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_id_has_the_commit_in_brackets_when_known() {
        assert_eq!(compose("0.4.0", "a1b2c3d"), "0.4.0 (a1b2c3d)");
        assert_eq!(compose("0.4.0", ""), "0.4.0");
    }

    #[test]
    fn this_build_knows_its_package_version() {
        assert!(build_id().starts_with(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn long_version_lists_every_server_type_in_menu_order() {
        let text = long_version();
        let (first, second) = text.split_once('\n').unwrap();
        assert_eq!(first, build_id());
        assert_eq!(
            second,
            "server types: strata, basalt, ollama, llamacpp, lmstudio, vllm, other"
        );
    }
}
