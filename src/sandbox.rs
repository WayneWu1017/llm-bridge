//! Keeps every file operation inside one project root.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::deps::{DepLookupError, DepRoots};

/// llm-bridge's own folder in the project (task state, snapshots); off limits to the model.
pub const BRIDGE_DIR: &str = ".llm-bridge";

// The model may read the three groups below, never change them.

/// Files and folders in the project root whose content a tool on this computer runs as
/// commands.
const PROTECTED: [&str; 3] = [".llm-bridge.toml", ".mcp.json", ".vscode"];
/// Folders a coding agent takes its settings and instructions from, at any depth.
const AGENT_DIRS: [&str; 3] = [".claude", ".codex", ".agents"];
/// Files a coding agent takes its instructions from, at any depth.
const AGENT_FILES: [&str; 5] = [
    "CLAUDE.md",
    "CLAUDE.local.md",
    "AGENTS.md",
    "AGENTS.override.md",
    "GEMINI.md",
];

/// Every protected name, for the text that tells the cloud agent about them.
#[cfg(test)]
pub(crate) fn protected_names() -> impl Iterator<Item = &'static str> {
    PROTECTED.into_iter().chain(AGENT_DIRS).chain(AGENT_FILES)
}

#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("project root is not a git repository (no .git found)")]
    NotGitRepo,
    #[error("path '{0}' is outside the project root; use a path relative to the project")]
    Escape(String),
    #[error("paths inside .git/ are not allowed")]
    GitDir,
    #[error("paths inside .llm-bridge/ are internal to llm-bridge and not available")]
    BridgeDir,
    #[error("file or directory '{0}' does not exist")]
    NotFound(String),
    #[error(
        "'{0}' can run commands or instruct the agents on this computer, so the local model may not change it; leave it and say what it needs in your finish summary"
    )]
    Protected(String),
    #[error("dependency sources are read-only")]
    DepReadOnly,
    #[error("{0}")]
    Dep(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// What a read-only tool may open.
#[derive(Debug, PartialEq, Eq)]
pub enum Readable {
    /// A real path; `dep` is true inside a dependency's source directory.
    Path { abs: PathBuf, dep: bool },
    /// The bare `dep:` path: the dependency listing.
    DepList,
}

const DEP_PREFIX: &str = "dep:";

#[derive(Debug, Clone)]
pub struct Sandbox {
    root: PathBuf,
    deps: Arc<DepRoots>,
}

impl Sandbox {
    pub fn new(project_root: &Path) -> Result<Sandbox, SandboxError> {
        let root = dunce::canonicalize(project_root)?;
        if !root.join(".git").exists() {
            return Err(SandboxError::NotGitRepo);
        }
        Ok(Sandbox {
            root,
            deps: Arc::default(),
        })
    }

    pub fn with_deps(mut self, deps: Arc<DepRoots>) -> Sandbox {
        self.deps = deps;
        self
    }

    pub fn deps(&self) -> &DepRoots {
        &self.deps
    }

    /// `dep:` paths go through the dependency table; everything else through `resolve`.
    pub fn resolve_readable(&self, rel: &str) -> Result<Readable, SandboxError> {
        let Some(spec) = rel.strip_prefix(DEP_PREFIX) else {
            return Ok(Readable::Path {
                abs: self.resolve(rel)?,
                dep: false,
            });
        };
        if spec.trim_matches(['/', '\\']).is_empty() {
            return Ok(Readable::DepList);
        }
        match self.deps.resolve(spec) {
            Ok(abs) => Ok(Readable::Path { abs, dep: true }),
            Err(DepLookupError::Invalid(m)) => Err(SandboxError::Dep(m)),
            Err(DepLookupError::NotFound(_)) => Err(SandboxError::NotFound(rel.to_string())),
        }
    }

    /// Path as shown to the model: `dep:name@ver/...` inside a dependency, else `relative`.
    pub fn display_path(&self, abs: &Path) -> String {
        self.deps.display(abs).unwrap_or_else(|| self.relative(abs))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve an existing path inside the root.
    pub fn resolve(&self, rel: &str) -> Result<PathBuf, SandboxError> {
        let lexical = self.lexical(rel)?;
        let canon = match dunce::canonicalize(&lexical) {
            Ok(p) => p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(SandboxError::NotFound(rel.to_string()));
            }
            Err(e) => return Err(e.into()),
        };
        self.check(&canon, rel)?;
        Ok(canon)
    }

    /// Resolve a path that may not exist yet (for file creation).
    pub fn resolve_new(&self, rel: &str) -> Result<PathBuf, SandboxError> {
        let lexical = self.lexical(rel)?;
        // The path itself exists (possibly as a symlink): resolve it fully. A dangling
        // symlink cannot be canonicalized and is refused, so writes never follow it.
        if std::fs::symlink_metadata(&lexical).is_ok() {
            let canon =
                dunce::canonicalize(&lexical).map_err(|_| SandboxError::Escape(rel.to_string()))?;
            self.check(&canon, rel)?;
            return Ok(canon);
        }
        // Canonicalize the deepest existing ancestor so symlinks are followed.
        // symlink_metadata (not exists()) so a dangling link counts as existing.
        let mut existing = lexical.as_path();
        let mut rest: Vec<&std::ffi::OsStr> = Vec::new();
        while std::fs::symlink_metadata(existing).is_err() {
            match (existing.parent(), existing.file_name()) {
                (Some(parent), Some(name)) => {
                    rest.push(name);
                    existing = parent;
                }
                _ => return Err(SandboxError::Escape(rel.to_string())),
            }
        }
        let mut full = dunce::canonicalize(existing)?;
        for name in rest.into_iter().rev() {
            full.push(name);
        }
        self.check(&full, rel)?;
        Ok(full)
    }

    /// Refuse to change a file that runs commands or instructs an agent. `rel` is the path as given and `abs`
    /// what it resolved to; both are checked, so a symbolic link cannot hide either side.
    pub fn check_writable(&self, rel: &str, abs: &Path) -> Result<(), SandboxError> {
        let skip = self.root.components().count();
        let protected = |p: &Path| {
            let names: Vec<String> = p
                .components()
                .skip(skip)
                .map(|c| {
                    // Windows also opens `name::$DATA`, `name.` and `name ` as `name`.
                    let name = c.as_os_str().to_string_lossy();
                    let name = name.split(':').next().unwrap_or_default();
                    name.trim_end_matches(['.', ' ']).to_string()
                })
                .collect();
            let listed =
                |list: &[&str], name: &String| list.iter().any(|p| name.eq_ignore_ascii_case(p));
            names.first().is_some_and(|n| listed(&PROTECTED, n))
                || names.iter().any(|n| listed(&AGENT_DIRS, n))
                || names.last().is_some_and(|n| listed(&AGENT_FILES, n))
        };
        if protected(&self.lexical(rel)?) || protected(abs) {
            return Err(SandboxError::Protected(rel.to_string()));
        }
        Ok(())
    }

    /// `/`-separated path relative to the root, for display.
    pub fn relative(&self, abs: &Path) -> String {
        let skip = self.root.components().count();
        abs.components()
            .skip(skip)
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// True for `<root>/.llm-bridge` itself (the folder, not a same-named one deeper down).
    pub fn is_bridge_dir(&self, abs: &Path) -> bool {
        self.relative(abs).eq_ignore_ascii_case(BRIDGE_DIR)
    }

    /// The path joined onto the root and normalized, without touching the filesystem
    /// (symlinks are not followed). Fails like `resolve` when it leaves the root.
    pub fn lexical_path(&self, rel: &str) -> Result<PathBuf, SandboxError> {
        self.lexical(rel)
    }

    /// Join onto the root and resolve `.`/`..` without touching the filesystem.
    fn lexical(&self, rel: &str) -> Result<PathBuf, SandboxError> {
        if rel.starts_with(DEP_PREFIX) {
            return Err(SandboxError::DepReadOnly);
        }
        let p = Path::new(rel);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root.join(p)
        };
        let mut out = PathBuf::new();
        for c in joined.components() {
            match c {
                Component::CurDir => {}
                Component::ParentDir => {
                    if !out.pop() {
                        return Err(SandboxError::Escape(rel.to_string()));
                    }
                }
                other => out.push(other.as_os_str()),
            }
        }
        if !self.contains(&out) {
            return Err(SandboxError::Escape(rel.to_string()));
        }
        Ok(out)
    }

    fn check(&self, abs: &Path, rel: &str) -> Result<(), SandboxError> {
        if !self.contains(abs) {
            return Err(SandboxError::Escape(rel.to_string()));
        }
        let skip = self.root.components().count();
        if abs
            .components()
            .skip(skip)
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
        {
            return Err(SandboxError::GitDir);
        }
        let first = abs.components().nth(skip);
        if first.is_some_and(|c| c.as_os_str().eq_ignore_ascii_case(BRIDGE_DIR)) {
            return Err(SandboxError::BridgeDir);
        }
        Ok(())
    }

    fn contains(&self, p: &Path) -> bool {
        starts_with_root(p, &self.root)
    }
}

/// `p` is `base` or inside it (Windows ignores case).
pub(crate) fn starts_with_root(p: &Path, base: &Path) -> bool {
    if cfg!(windows) {
        let norm = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        norm(p).starts_with(norm(base))
    } else {
        p.starts_with(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> (tempfile::TempDir, Sandbox) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "x").unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.rs"), "fn a() {}").unwrap();
        let sb = Sandbox::new(dir.path()).unwrap();
        (dir, sb)
    }

    #[test]
    fn rejects_non_git_root() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Sandbox::new(dir.path()),
            Err(SandboxError::NotGitRepo)
        ));
    }

    #[test]
    fn lexical_path_does_not_follow_symlinks_and_rejects_escape() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(".git")).unwrap();
        std::fs::create_dir(d.path().join("src")).unwrap();
        let sb = Sandbox::new(d.path()).unwrap();
        // Missing paths are fine: nothing is looked up on disk.
        let p = sb.lexical_path("src/../src/none.rs").unwrap();
        assert_eq!(sb.relative(&p), "src/none.rs");
        assert!(matches!(
            sb.lexical_path("../x"),
            Err(SandboxError::Escape(_))
        ));
        #[cfg(unix)]
        {
            std::fs::write(d.path().join("src/real.rs"), "x").unwrap();
            std::os::unix::fs::symlink(d.path().join("src/real.rs"), d.path().join("src/l.rs"))
                .unwrap();
            let p = sb.lexical_path("src/l.rs").unwrap();
            assert!(p.symlink_metadata().unwrap().file_type().is_symlink());
        }
    }

    fn project_with_dep() -> (tempfile::TempDir, Sandbox, std::path::PathBuf) {
        use crate::deps::test_support::{fake_home, lock_for};
        let (d, sb) = project();
        let home = fake_home(d.path(), &[("foo", "1.0.0")]);
        std::fs::write(d.path().join("Cargo.lock"), lock_for(&[("foo", "1.0.0")])).unwrap();
        let roots = DepRoots::discover_in(d.path(), Some(&home));
        let dir = home.join("registry/src/index.crates.io-abc/foo-1.0.0");
        (
            d,
            sb.with_deps(Arc::new(roots)),
            dunce::canonicalize(dir).unwrap(),
        )
    }

    #[test]
    fn dep_paths_are_read_only_for_every_resolver() {
        let (_d, sb, _dir) = project_with_dep();
        for f in [
            Sandbox::resolve,
            Sandbox::resolve_new,
            Sandbox::lexical_path,
        ] {
            let err = f(&sb, "dep:foo/src/lib.rs").unwrap_err();
            assert!(matches!(err, SandboxError::DepReadOnly), "{err}");
            assert_eq!(err.to_string(), "dependency sources are read-only");
        }
    }

    #[test]
    fn resolve_readable_sends_dep_paths_to_the_table() {
        let (_d, sb, dir) = project_with_dep();
        match sb.resolve_readable("dep:foo/src/lib.rs").unwrap() {
            Readable::Path { abs, dep } => {
                assert!(dep);
                assert!(abs.starts_with(&dir), "{abs:?}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(sb.resolve_readable("dep:").unwrap(), Readable::DepList);
        assert_eq!(sb.resolve_readable("dep:/").unwrap(), Readable::DepList);
        assert!(matches!(
            sb.resolve_readable("dep:foo/nothing.rs"),
            Err(SandboxError::NotFound(_))
        ));
    }

    #[test]
    fn resolve_readable_leaves_project_paths_alone() {
        let (_d, sb) = project();
        assert!(matches!(
            sb.resolve_readable("src/a.rs").unwrap(),
            Readable::Path { dep: false, .. }
        ));
        assert!(matches!(
            sb.resolve_readable("../x"),
            Err(SandboxError::Escape(_))
        ));
        assert!(matches!(
            sb.resolve_readable(".git/config"),
            Err(SandboxError::GitDir)
        ));
    }

    #[test]
    fn resolve_readable_with_no_deps_explains() {
        let (_d, sb) = project();
        let err = sb.resolve_readable("dep:foo").unwrap_err();
        assert!(matches!(err, SandboxError::Dep(_)));
        assert!(err.to_string().contains("list_dir"), "{err}");
    }

    #[test]
    fn display_path_uses_dep_prefix_only_inside_packages() {
        let (d, sb, dir) = project_with_dep();
        assert_eq!(
            sb.display_path(&dir.join("src/lib.rs")),
            "dep:foo@1.0.0/src/lib.rs"
        );
        let a = sb.resolve("src/a.rs").unwrap();
        assert_eq!(sb.display_path(&a), "src/a.rs");
        let _ = d;
    }

    #[test]
    fn resolves_relative_inside() {
        let (_d, sb) = project();
        let p = sb.resolve("src/a.rs").unwrap();
        assert!(p.starts_with(sb.root()));
        assert_eq!(sb.relative(&p), "src/a.rs");
    }

    #[test]
    fn rejects_parent_escape() {
        let (_d, sb) = project();
        assert!(matches!(sb.resolve("../x"), Err(SandboxError::Escape(_))));
        assert!(matches!(
            sb.resolve_new("src/../../x"),
            Err(SandboxError::Escape(_))
        ));
    }

    #[test]
    fn rejects_absolute_outside() {
        let (_d, sb) = project();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("f"), "x").unwrap();
        let abs = other.path().join("f");
        assert!(matches!(
            sb.resolve(abs.to_str().unwrap()),
            Err(SandboxError::Escape(_))
        ));
        assert!(matches!(
            sb.resolve_new(other.path().join("g").to_str().unwrap()),
            Err(SandboxError::Escape(_))
        ));
    }

    #[test]
    fn rejects_git_dir() {
        let (_d, sb) = project();
        assert!(matches!(
            sb.resolve(".git/config"),
            Err(SandboxError::GitDir)
        ));
        assert!(matches!(
            sb.resolve_new(".git/hooks/x"),
            Err(SandboxError::GitDir)
        ));
    }

    #[test]
    fn rejects_bridge_dir() {
        let (d, sb) = project();
        std::fs::create_dir_all(d.path().join(".llm-bridge/tasks/x")).unwrap();
        std::fs::write(d.path().join(".llm-bridge/tasks/x/state.json"), "{}").unwrap();
        assert!(matches!(
            sb.resolve(".llm-bridge/tasks/x/state.json"),
            Err(SandboxError::BridgeDir)
        ));
        // Any casing is refused (Windows folders are case-insensitive). `resolve_new` is
        // used for the upper-case spelling: on Linux `resolve` would say "not found" first.
        for p in [".llm-bridge/new.txt", ".LLM-BRIDGE/new.txt"] {
            assert!(
                matches!(sb.resolve_new(p), Err(SandboxError::BridgeDir)),
                "{p}"
            );
        }
    }

    #[test]
    fn allows_nested_bridge_named_dir() {
        let (d, sb) = project();
        std::fs::create_dir_all(d.path().join("sub/.llm-bridge")).unwrap();
        std::fs::write(d.path().join("sub/.llm-bridge/a.txt"), "x").unwrap();
        assert!(sb.resolve("sub/.llm-bridge/a.txt").is_ok());
    }

    #[test]
    fn resolve_new_allows_missing_file() {
        let (_d, sb) = project();
        let p = sb.resolve_new("src/new/b.rs").unwrap();
        assert!(p.starts_with(sb.root()));
        assert_eq!(sb.relative(&p), "src/new/b.rs");
    }

    #[test]
    fn resolve_missing_is_not_found() {
        let (_d, sb) = project();
        assert!(matches!(
            sb.resolve("src/missing.rs"),
            Err(SandboxError::NotFound(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape() {
        let (d, sb) = project();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("f"), "x").unwrap();
        std::os::unix::fs::symlink(other.path(), d.path().join("src/link")).unwrap();
        assert!(matches!(
            sb.resolve("src/link/f"),
            Err(SandboxError::Escape(_))
        ));
        assert!(matches!(
            sb.resolve_new("src/link/new"),
            Err(SandboxError::Escape(_))
        ));
    }

    /// A dangling symlink must not let a "new" path write through to its target.
    #[test]
    fn rejects_dangling_symlink_target() {
        let (d, sb) = project();
        let other = tempfile::tempdir().unwrap();
        let target = other.path().join("outside.txt");
        let link = d.path().join("src/link.txt");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&target, &link);
        if made.is_err() {
            eprintln!("skipping: cannot create symlinks here");
            return;
        }
        assert!(sb.resolve_new("src/link.txt").is_err());
        assert!(!target.exists());
    }

    #[cfg(windows)]
    #[test]
    fn case_insensitive_root() {
        let (d, _sb) = project();
        let upper = d.path().to_str().unwrap().to_uppercase();
        let sb = Sandbox::new(Path::new(&upper)).unwrap();
        assert!(sb.resolve("src/a.rs").is_ok());
        assert!(sb.resolve("SRC/A.RS").is_ok());
    }
}
