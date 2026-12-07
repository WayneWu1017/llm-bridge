//! Read-only access to the source of the project's dependencies (`dep:<package>/...` paths).
//!
//! Only Rust registry packages listed in the project's `Cargo.lock` whose source is already
//! on this machine (`$CARGO_HOME/registry/src`) are available. Nothing is downloaded.

use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use crate::sandbox::starts_with_root;

/// More packages than this: `list` shows only the direct dependencies.
const MAX_LISTED: usize = 200;
const MAX_NAME_CHARS: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepPackage {
    pub name: String,
    pub version: String,
    /// Canonical source directory.
    pub dir: PathBuf,
    /// Listed in the dependencies of a path (workspace) package.
    pub direct: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DepRoots {
    /// Sorted by (name, version).
    packages: Vec<DepPackage>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DepLookupError {
    /// The message is shown to the model as is.
    Invalid(String),
    /// The path inside the package does not exist.
    NotFound(String),
}

#[derive(Deserialize)]
struct LockFile {
    #[serde(default)]
    package: Vec<LockPackage>,
}

#[derive(Deserialize)]
struct LockPackage {
    name: String,
    version: String,
    source: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

impl DepRoots {
    /// `CARGO_HOME` if set, else `<home>/.cargo`.
    pub fn discover(project_root: &Path) -> DepRoots {
        let home = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join(".cargo")));
        DepRoots::discover_in(project_root, home.as_deref())
    }

    pub fn discover_in(project_root: &Path, cargo_home: Option<&Path>) -> DepRoots {
        let Some(cargo_home) = cargo_home else {
            return DepRoots::default();
        };
        let Some(lock) = read_lock(project_root) else {
            return DepRoots::default();
        };
        let direct: Vec<&str> = lock
            .package
            .iter()
            .filter(|p| p.source.is_none())
            .flat_map(|p| p.dependencies.iter())
            .filter_map(|d| d.split_whitespace().next())
            .collect();
        let index_dirs = index_dirs(&cargo_home.join("registry").join("src"));
        let mut packages = Vec::new();
        for p in &lock.package {
            let from_registry = p
                .source
                .as_deref()
                .is_some_and(|s| s.starts_with("registry+") || s.starts_with("sparse+"));
            if !from_registry {
                continue;
            }
            let dir_name = format!("{}-{}", p.name, p.version);
            let found = index_dirs
                .iter()
                .map(|i| i.join(&dir_name))
                .find(|d| d.is_dir())
                .and_then(|d| dunce::canonicalize(d).ok());
            if let Some(dir) = found {
                packages.push(DepPackage {
                    name: p.name.clone(),
                    version: p.version.clone(),
                    dir,
                    direct: direct.contains(&p.name.as_str()),
                });
            }
        }
        DepRoots::from_packages(packages)
    }

    pub(crate) fn from_packages(mut packages: Vec<DepPackage>) -> DepRoots {
        packages.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
        DepRoots { packages }
    }

    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    /// The `dep:` listing: one `name@version` per line.
    pub fn list(&self) -> String {
        if self.packages.is_empty() {
            return "(no dependency sources available)".into();
        }
        let all = self.packages.len() <= MAX_LISTED;
        let shown: Vec<&DepPackage> = self.packages.iter().filter(|p| all || p.direct).collect();
        let mut lines: Vec<String> = shown
            .iter()
            .map(|p| format!("{}@{}", p.name, p.version))
            .collect();
        if !all {
            lines.push(format!(
                "[{} more packages not listed; name them directly, e.g. dep:<package>]",
                self.packages.len() - shown.len()
            ));
        }
        lines.join("\n")
    }

    /// `spec` is the text after `dep:` and is not empty. Returns the canonical path.
    pub fn resolve(&self, spec: &str) -> Result<PathBuf, DepLookupError> {
        let (pkg, inner) = match spec.find(['/', '\\']) {
            Some(i) => (&spec[..i], &spec[i + 1..]),
            None => (spec, ""),
        };
        let valid = !pkg.is_empty()
            && pkg.chars().count() <= MAX_NAME_CHARS
            && pkg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '-'));
        if !valid {
            return Err(DepLookupError::Invalid(format!(
                "'{pkg}' is not a valid package name; use dep:<package>/<path>, and list_dir {{\"path\": \"dep:\"}} shows the choices"
            )));
        }
        let (name, version) = match pkg.rsplit_once('@') {
            Some((n, v)) => (n, Some(v)),
            None => (pkg, None),
        };
        let same_name: Vec<&DepPackage> = self.packages.iter().filter(|p| p.name == name).collect();
        let choices = || {
            same_name
                .iter()
                .map(|p| format!("{}@{}", p.name, p.version))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let package = match (same_name.as_slice(), version) {
            ([], _) => {
                return Err(DepLookupError::Invalid(format!(
                    "no dependency named '{name}' with source available locally; list_dir {{\"path\": \"dep:\"}} shows the choices"
                )));
            }
            (_, Some(v)) => same_name.iter().find(|p| p.version == v).ok_or_else(|| {
                DepLookupError::Invalid(format!(
                    "version '{v}' of '{name}' is not available; available: {}",
                    choices()
                ))
            })?,
            ([only], None) => only,
            (_, None) => {
                return Err(DepLookupError::Invalid(format!(
                    "'{name}' has several versions; use one of: {}",
                    choices()
                )));
            }
        };
        let escape =
            || DepLookupError::Invalid("path escapes the dependency's source directory".into());
        let mut rel: Vec<&std::ffi::OsStr> = Vec::new();
        for c in Path::new(inner).components() {
            match c {
                Component::Normal(n) => rel.push(n),
                Component::CurDir => {}
                Component::ParentDir => {
                    if rel.pop().is_none() {
                        return Err(escape());
                    }
                }
                Component::RootDir | Component::Prefix(_) => return Err(escape()),
            }
        }
        let mut full = package.dir.clone();
        full.extend(rel);
        let canon = match dunce::canonicalize(&full) {
            Ok(p) => p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(DepLookupError::NotFound(inner.to_string()));
            }
            Err(e) => return Err(DepLookupError::Invalid(e.to_string())),
        };
        if !starts_with_root(&canon, &package.dir) {
            return Err(escape());
        }
        Ok(canon)
    }

    /// `dep:name@version/rel/path` for a path inside a package directory.
    pub fn display(&self, abs: &Path) -> Option<String> {
        let p = self
            .packages
            .iter()
            .find(|p| starts_with_root(abs, &p.dir))?;
        let skip = p.dir.components().count();
        let rel = abs
            .components()
            .skip(skip)
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let base = format!("dep:{}@{}", p.name, p.version);
        Some(if rel.is_empty() {
            base
        } else {
            format!("{base}/{rel}")
        })
    }
}

/// The first `Cargo.lock` in the project root or above it (a workspace member's lives higher up).
fn read_lock(project_root: &Path) -> Option<LockFile> {
    let path = project_root
        .ancestors()
        .map(|d| d.join("Cargo.lock"))
        .find(|p| p.is_file())?;
    toml::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// `registry/src/<index>-<hash>` directories, sorted by name.
fn index_dirs(registry_src: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(registry_src) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::{Path, PathBuf};

    /// `<root>/home` with `registry/src/index.crates.io-abc/<name>-<version>/src/lib.rs`
    /// for each package; returns the fake `CARGO_HOME`.
    pub fn fake_home(root: &Path, pkgs: &[(&str, &str)]) -> PathBuf {
        let home = root.join("home");
        for (name, version) in pkgs {
            let src = home
                .join("registry/src/index.crates.io-abc")
                .join(format!("{name}-{version}"))
                .join("src");
            std::fs::create_dir_all(&src).unwrap();
            std::fs::write(src.join("lib.rs"), "pub fn marker() {}\n").unwrap();
        }
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    /// A `Cargo.lock` with a path package `app` depending on every listed package,
    /// each coming from crates.io.
    pub fn lock_for(pkgs: &[(&str, &str)]) -> String {
        let deps: Vec<String> = pkgs.iter().map(|(n, _)| format!(" \"{n}\",")).collect();
        let mut s = format!(
            "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n{}\n]\n",
            deps.join("\n")
        );
        for (n, v) in pkgs {
            s.push_str(&format!(
                "\n[[package]]\nname = \"{n}\"\nversion = \"{v}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"x\"\n"
            ));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    fn roots(pkgs: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf, DepRoots) {
        let t = tempfile::tempdir().unwrap();
        let proj = t.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        std::fs::write(proj.join("Cargo.lock"), lock_for(pkgs)).unwrap();
        let home = fake_home(t.path(), pkgs);
        let r = DepRoots::discover_in(&proj, Some(&home));
        (t, proj, r)
    }

    #[test]
    fn discover_keeps_registry_packages_present_locally() {
        let t = tempfile::tempdir().unwrap();
        let proj = t.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let home = fake_home(t.path(), &[("foo", "1.0.0")]);
        let lock = r#"
version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = ["foo", "bar 2.0.0"]

[[package]]
name = "foo"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "bar"
version = "2.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "gitdep"
version = "0.1.0"
source = "git+https://example.com/x"
"#;
        std::fs::write(proj.join("Cargo.lock"), lock).unwrap();
        let r = DepRoots::discover_in(&proj, Some(&home));
        assert_eq!(r.list(), "foo@1.0.0");
        assert!(r.packages[0].direct);
    }

    #[test]
    fn direct_follows_path_packages_dependencies_only() {
        let t = tempfile::tempdir().unwrap();
        let proj = t.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let home = fake_home(t.path(), &[("foo", "1.0.0"), ("inner", "1.0.0")]);
        let lock = r#"
version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = ["foo"]

[[package]]
name = "foo"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = ["inner 1.0.0 (registry+https://github.com/rust-lang/crates.io-index)"]

[[package]]
name = "inner"
version = "1.0.0"
source = "sparse+https://index.crates.io/"
"#;
        std::fs::write(proj.join("Cargo.lock"), lock).unwrap();
        let r = DepRoots::discover_in(&proj, Some(&home));
        let by = |n: &str| r.packages.iter().find(|p| p.name == n).unwrap().direct;
        assert!(by("foo"));
        assert!(!by("inner"));
    }

    #[test]
    fn lock_in_an_ancestor_is_found() {
        let t = tempfile::tempdir().unwrap();
        let member = t.path().join("ws/crates/member");
        std::fs::create_dir_all(&member).unwrap();
        std::fs::write(
            t.path().join("ws/Cargo.lock"),
            lock_for(&[("foo", "1.0.0")]),
        )
        .unwrap();
        let home = fake_home(t.path(), &[("foo", "1.0.0")]);
        let r = DepRoots::discover_in(&member, Some(&home));
        assert_eq!(r.list(), "foo@1.0.0");
    }

    #[test]
    fn missing_or_broken_lock_gives_empty_roots() {
        let t = tempfile::tempdir().unwrap();
        let proj = t.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let home = fake_home(t.path(), &[("foo", "1.0.0")]);
        let r = DepRoots::discover_in(&proj, Some(&home));
        assert!(r.is_empty());
        assert_eq!(r.list(), "(no dependency sources available)");
        std::fs::write(proj.join("Cargo.lock"), "not toml {{").unwrap();
        assert!(DepRoots::discover_in(&proj, Some(&home)).is_empty());
    }

    #[test]
    fn no_cargo_home_gives_empty_roots() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("Cargo.lock"), lock_for(&[("foo", "1.0.0")])).unwrap();
        assert!(DepRoots::discover_in(t.path(), None).is_empty());
    }

    #[test]
    fn list_over_200_shows_only_direct_packages() {
        let pkg = |i: usize, direct: bool| DepPackage {
            name: format!("p{i:03}"),
            version: "1.0.0".into(),
            dir: PathBuf::from("/x"),
            direct,
        };
        let r = DepRoots::from_packages((0..201).map(|i| pkg(i, i < 3)).collect());
        let list = r.list();
        assert_eq!(list.lines().count(), 4, "{list}");
        assert!(list.starts_with("p000@1.0.0\np001@1.0.0\np002@1.0.0\n"));
        assert!(
            list.ends_with(
                "[198 more packages not listed; name them directly, e.g. dep:<package>]"
            ),
            "{list}"
        );
    }

    #[test]
    fn resolve_package_root_and_inner_file() {
        let (_t, _p, r) = roots(&[("foo", "1.0.0")]);
        let dir = r.packages[0].dir.clone();
        assert_eq!(r.resolve("foo").unwrap(), dir);
        assert_eq!(r.resolve("foo@1.0.0").unwrap(), dir);
        assert!(r.resolve("foo/src/lib.rs").unwrap().starts_with(&dir));
        assert!(r.resolve("foo@1.0.0/src").unwrap().is_dir());
        assert!(r.resolve("foo/src/../src/lib.rs").unwrap().is_file());
    }

    #[test]
    fn resolve_several_versions_needs_a_choice() {
        let (_t, _p, r) = roots(&[("windows-sys", "0.52.0"), ("windows-sys", "0.61.2")]);
        let DepLookupError::Invalid(m) = r.resolve("windows-sys").unwrap_err() else {
            panic!("expected Invalid");
        };
        assert!(
            m.contains("windows-sys@0.52.0") && m.contains("windows-sys@0.61.2"),
            "{m}"
        );
        let DepLookupError::Invalid(m) = r.resolve("windows-sys@0.9.9").unwrap_err() else {
            panic!("expected Invalid");
        };
        assert!(m.contains("0.61.2"), "{m}");
        assert!(r.resolve("windows-sys@0.61.2/src/lib.rs").is_ok());
    }

    #[test]
    fn resolve_unknown_package_points_to_the_list() {
        let (_t, _p, r) = roots(&[("foo", "1.0.0")]);
        let DepLookupError::Invalid(m) = r.resolve("nope").unwrap_err() else {
            panic!("expected Invalid");
        };
        assert!(m.contains("list_dir"), "{m}");
    }

    #[test]
    fn resolve_rejects_bad_package_names() {
        let (_t, _p, r) = roots(&[("foo", "1.0.0")]);
        let long = "a".repeat(101);
        for bad in [
            "..",
            "a:b",
            "C:\\Windows",
            "foo..bar/x",
            "/src",
            "",
            long.as_str(),
        ] {
            assert!(
                matches!(r.resolve(bad), Err(DepLookupError::Invalid(_))),
                "{bad:?}: {:?}",
                r.resolve(bad)
            );
        }
    }

    #[test]
    fn resolve_cannot_leave_the_package_directory() {
        let (_t, _p, r) = roots(&[("foo", "1.0.0"), ("bar", "1.0.0")]);
        for bad in [
            "foo/../bar-1.0.0/src/lib.rs",
            "foo/../../../x",
            "foo/..",
            "foo//..\\..",
        ] {
            assert!(
                matches!(r.resolve(bad), Err(DepLookupError::Invalid(_))),
                "{bad:?}: {:?}",
                r.resolve(bad)
            );
        }
        assert_eq!(
            r.resolve("foo/nothing.rs"),
            Err(DepLookupError::NotFound("nothing.rs".into()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_refuses_a_symlink_that_points_outside() {
        let (t, _p, r) = roots(&[("foo", "1.0.0")]);
        let secret = t.path().join("secret.txt");
        std::fs::write(&secret, "s").unwrap();
        std::os::unix::fs::symlink(&secret, r.packages[0].dir.join("escape")).unwrap();
        assert!(matches!(
            r.resolve("foo/escape"),
            Err(DepLookupError::Invalid(_))
        ));
    }

    #[test]
    fn display_prefixes_dep_and_package() {
        let (t, _p, r) = roots(&[("foo", "1.0.0")]);
        let dir = r.packages[0].dir.clone();
        assert_eq!(
            r.display(&dir.join("src/lib.rs")).as_deref(),
            Some("dep:foo@1.0.0/src/lib.rs")
        );
        assert_eq!(r.display(&dir).as_deref(), Some("dep:foo@1.0.0"));
        assert_eq!(r.display(&t.path().join("proj/src/a.rs")), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_comparison_ignores_case() {
        let (_t, _p, r) = roots(&[("foo", "1.0.0")]);
        let upper = PathBuf::from(r.packages[0].dir.to_string_lossy().to_uppercase());
        assert!(r.display(&upper.join("src")).is_some());
    }
}
