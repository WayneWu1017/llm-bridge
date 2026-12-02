//! Per-project setup: `llm-bridge init` / `uninit`. Never writes outside the project.

pub mod detect;
pub mod edit_json;
pub mod edit_toml;
pub mod exclude;
pub mod markdown;

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Claude,
    Codex,
    Antigravity,
}

pub const ALL_TARGETS: [Target; 3] = [Target::Claude, Target::Codex, Target::Antigravity];

/// Comma-separated, case-insensitive: `claude,codex,antigravity`.
pub fn parse_targets(s: &str) -> Result<Vec<Target>, String> {
    let mut out = Vec::new();
    for part in s.split(',').map(|p| p.trim()).filter(|p| !p.is_empty()) {
        let t = match part.to_ascii_lowercase().as_str() {
            "claude" => Target::Claude,
            "codex" => Target::Codex,
            "antigravity" => Target::Antigravity,
            other => {
                return Err(format!(
                    "unknown target '{other}'; use claude, codex, antigravity"
                ));
            }
        };
        if !out.contains(&t) {
            out.push(t);
        }
    }
    if out.is_empty() {
        return Err("no targets given".into());
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct InitOptions {
    pub path: PathBuf,
    pub targets: Vec<Target>,
    pub verify: Option<String>,
    pub force: bool,
    /// Keep the repo clean: guidance goes to client-local places, nothing is added to tracked files.
    pub local: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Created,
    Updated,
    Unchanged,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileResult {
    pub rel: String,
    pub action: Action,
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub root: PathBuf,
    pub files: Vec<FileResult>,
    pub notes: Vec<String>,
}

/// The nearest ancestor of `start` (inclusive) that contains `.git`.
pub fn find_repo_root(start: &Path) -> Result<PathBuf, String> {
    let start = dunce::canonicalize(start).map_err(|e| format!("{}: {e}", start.display()))?;
    start
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            format!(
                "{} is not inside a git repository; run init in a git project",
                start.display()
            )
        })
}

/// A file `init` manages, in the order they are reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    McpJson,
    ClaudeSettings,
    ClaudeMd,
    CodexToml,
    AgentsMd,
    AgPlugin,
    AgMcp,
    AgRule,
    BridgeToml,
}

impl Kind {
    fn rel(self) -> &'static str {
        match self {
            Kind::McpJson => ".mcp.json",
            Kind::ClaudeSettings => ".claude/settings.local.json",
            Kind::ClaudeMd => "CLAUDE.md",
            Kind::CodexToml => ".codex/config.toml",
            Kind::AgentsMd => "AGENTS.md",
            Kind::AgPlugin => ".agents/plugins/llm-bridge/plugin.json",
            Kind::AgMcp => ".agents/plugins/llm-bridge/mcp_config.json",
            Kind::AgRule => ".agents/rules/llm-bridge.md",
            Kind::BridgeToml => ".llm-bridge.toml",
        }
    }
}

/// Which form of the delegation guidance a run deals with. `Shared` writes it into
/// CLAUDE.md / AGENTS.md; `Local` keeps every tracked file untouched (a SessionStart hook,
/// `developer_instructions`, an Antigravity rule file). `Both` is "everything we might have
/// written", used to clean up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Shared,
    Local,
    Both,
}

impl Mode {
    fn of(local: bool) -> Mode {
        if local { Mode::Local } else { Mode::Shared }
    }
}

fn kinds_for(targets: &[Target], mode: Mode) -> Vec<Kind> {
    let shared = mode != Mode::Local;
    let local = mode != Mode::Shared;
    let mut kinds = Vec::new();
    for t in targets {
        let mut add: Vec<Kind> = match t {
            Target::Claude => vec![Kind::McpJson, Kind::ClaudeSettings],
            Target::Codex => vec![Kind::CodexToml],
            Target::Antigravity => vec![Kind::AgPlugin, Kind::AgMcp],
        };
        if shared {
            match t {
                Target::Claude => add.push(Kind::ClaudeMd),
                Target::Codex | Target::Antigravity => add.push(Kind::AgentsMd),
            }
        }
        if local && *t == Target::Antigravity {
            add.push(Kind::AgRule);
        }
        for k in add {
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
    }
    kinds.push(Kind::BridgeToml);
    kinds
}

/// Directories `uninit` may remove, deepest first, and only when empty.
const OWNED_DIRS: [&str; 6] = [
    ".agents/rules",
    ".agents/plugins/llm-bridge",
    ".agents/plugins",
    ".agents",
    ".codex",
    ".claude",
];

enum Change {
    Write(String),
    Delete,
    Keep,
}

struct Planned {
    kind: Kind,
    /// Real location (symlinks followed, checked to be inside the project).
    path: PathBuf,
    old: Option<String>,
    change: Change,
}

/// Resolve each kind's file through the project sandbox. A symlink is followed (so a
/// `CLAUDE.md -> AGENTS.md` link is written through, not replaced) and must stay inside
/// the project. Two kinds that resolve to the same file are handled once.
fn resolve_kinds(root: &Path, kinds: Vec<Kind>) -> Result<Vec<(Kind, PathBuf)>, String> {
    let sb = crate::sandbox::Sandbox::new(root).map_err(|e| e.to_string())?;
    let mut out: Vec<(Kind, PathBuf)> = Vec::new();
    for kind in kinds {
        let rel = kind.rel();
        let path = sb.resolve_new(rel).map_err(|e| format!("{rel}: {e}"))?;
        if !out.iter().any(|(_, p)| *p == path) {
            out.push((kind, path));
        }
    }
    Ok(out)
}

fn read_existing(path: &Path, rel: &str) -> Result<Option<String>, String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| format!("{rel}: not valid UTF-8")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{rel}: {e}")),
    }
}

/// Reported name of the exclude file (the real location can differ, see `exclude_path`).
const EXCLUDE_REL: &str = ".git/info/exclude";

struct ExcludePlan {
    path: PathBuf,
    old: Option<String>,
    new: Option<String>,
}

/// Work out the new `.git/info/exclude`. `strict` (local mode) makes a problem an error;
/// otherwise the exclude file is simply left alone.
fn plan_exclude(
    root: &Path,
    add: &[&str],
    remove: &[&str],
    strict: bool,
) -> Result<Option<ExcludePlan>, String> {
    let path = match exclude::exclude_path(root) {
        Ok(p) => p,
        Err(e) if strict => return Err(e),
        Err(_) => return Ok(None),
    };
    let old = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) if strict => return Err(format!("{}: {e}", path.display())),
        Err(_) => return Ok(None),
    };
    let new = exclude::update(old.as_deref(), add, remove);
    Ok(Some(ExcludePlan { path, old, new }))
}

fn apply_exclude(plan: ExcludePlan) -> Result<Action, String> {
    let err = |e: std::io::Error| format!("{EXCLUDE_REL}: {e}");
    if plan.new == plan.old {
        return Ok(Action::Unchanged);
    }
    match plan.new {
        Some(text) => {
            write_atomic(&plan.path, &text).map_err(err)?;
            Ok(if plan.old.is_some() {
                Action::Updated
            } else {
                Action::Created
            })
        }
        // Nothing of ours is left. Keep the file, empty: it may have been the user's, and
        // git reads an empty exclude file like a missing one.
        None => {
            write_atomic(&plan.path, "").map_err(err)?;
            Ok(Action::Updated)
        }
    }
}

fn rels(kinds: &[Kind]) -> Vec<&'static str> {
    kinds.iter().map(|k| k.rel()).collect()
}

pub fn run_init(opts: &InitOptions) -> Result<Outcome, String> {
    let root = find_repo_root(&opts.path)?;
    let verify = opts.verify.clone().or_else(|| detect::detect_verify(&root));
    let mut plan = Vec::new();
    let wanted = kinds_for(&opts.targets, Mode::of(opts.local));
    let mut tracked_with_section: Vec<&str> = Vec::new();
    // Everything either form could have written: what is not wanted this time is the
    // other form's guidance, and it goes, so only one copy of the guidance is ever loaded.
    for (kind, path) in resolve_kinds(&root, kinds_for(&opts.targets, Mode::Both))? {
        let rel = kind.rel();
        let old = read_existing(&path, rel)?;
        let o = old.as_deref();
        if !wanted.contains(&kind) {
            let Some(old_text) = o else { continue };
            if section_needed_elsewhere(kind, &path, &root, &opts.targets) {
                continue;
            }
            // Local mode never edits a tracked file, even to take our own section out of it.
            if opts.local && old_text.contains(markdown::START) && exclude::is_tracked(&root, rel) {
                tracked_with_section.push(rel);
                continue;
            }
            let change = match remove_text(kind, old_text).map_err(|e| format!("{rel}: {e}"))? {
                // Nothing of ours in there: not worth a line in the report.
                Some(text) if text == old_text => continue,
                Some(text) => Change::Write(text),
                None => Change::Delete,
            };
            plan.push(Planned {
                kind,
                path,
                old,
                change,
            });
            continue;
        }
        let new = match kind {
            Kind::McpJson => Some(edit_json::mcp_json_add(o)),
            Kind::ClaudeSettings => Some(edit_json::claude_settings_add(o, opts.local)),
            Kind::ClaudeMd | Kind::AgentsMd => Some(markdown::upsert_section(o)),
            Kind::CodexToml => Some(edit_toml::codex_add(o, opts.local)),
            Kind::AgPlugin => Some(Ok(edit_json::antigravity_plugin_json())),
            Kind::AgMcp => Some(Ok(edit_json::antigravity_mcp_config())),
            Kind::AgRule => Some(Ok(markdown::antigravity_rule())),
            Kind::BridgeToml => edit_toml::bridge_toml(o, verify.as_deref(), opts.force)
                .map_err(|e| format!("{rel}: {e}"))?
                .map(Ok),
        };
        let change = match new {
            Some(r) => Change::Write(r.map_err(|e| format!("{rel}: {e}"))?),
            None => Change::Keep,
        };
        plan.push(Planned {
            kind,
            path,
            old,
            change,
        });
    }

    let exclude_plan = if opts.local {
        plan_exclude(&root, &rels(&wanted), &[], true)?
    } else {
        let all = rels(&kinds_for(&opts.targets, Mode::Both));
        plan_exclude(&root, &[], &all, false)?
    };

    let mut notes = Vec::new();
    for rel in tracked_with_section {
        notes.push(format!(
            "{rel} is tracked and still has the llm-bridge section: left as it is, because --local never edits a tracked file. Remove the section yourself, or the guidance is loaded twice"
        ));
    }
    if opts.local {
        // `.git/info/exclude` cannot hide a file git already tracks.
        for p in &plan {
            let changed =
                matches!(&p.change, Change::Write(t) if p.old.as_deref() != Some(t.as_str()));
            if wanted.contains(&p.kind) && changed && exclude::is_tracked(&root, p.kind.rel()) {
                notes.push(format!(
                    "{} is already tracked by git: git status will show its changes (exclude cannot hide a tracked file)",
                    p.kind.rel()
                ));
            }
        }
    }
    if !on_path("llm-bridge") {
        notes.push(
            "llm-bridge is not on PATH: run `cargo install --path <llm-bridge repo>` so clients can start it"
                .to_string(),
        );
    }
    if opts.targets.contains(&Target::Codex) {
        notes.push(
            "Codex: mark this project as trusted in Codex, or .codex/config.toml is ignored"
                .to_string(),
        );
    }
    if opts.targets.contains(&Target::Claude) {
        notes.push(
            "Claude Code: restart the session in this project to pick up .mcp.json".to_string(),
        );
    }
    if !final_has_verify(&plan) {
        notes.push(
            "No verify command detected: set `verify = \"...\"` in .llm-bridge.toml".to_string(),
        );
    }
    if opts.targets.contains(&Target::Antigravity) {
        notes.push(
            "Antigravity IDE support for .agents/plugins is unverified (Antigravity CLI loads it)"
                .to_string(),
        );
    }

    // The exclude list goes first: a file must never exist, even for a moment, without it.
    let exclude_row = match exclude_plan {
        Some(ep) => {
            let action = apply_exclude(ep)?;
            (opts.local || action != Action::Unchanged).then(|| FileResult {
                rel: EXCLUDE_REL.to_string(),
                action,
            })
        }
        None => None,
    };
    let mut files = apply(plan)?;
    files.extend(exclude_row);
    if files
        .iter()
        .any(|f| f.rel == Kind::AgRule.rel() && f.action == Action::Removed)
    {
        // Switched away from the local form: do not leave the empty folder behind.
        let _ = std::fs::remove_dir(root.join(".agents/rules"));
    }
    Ok(Outcome { root, files, notes })
}

pub fn run_uninit(opts: &InitOptions) -> Result<Outcome, String> {
    let root = find_repo_root(&opts.path)?;
    let mut plan = Vec::new();
    let kinds: Vec<Kind> = kinds_for(&opts.targets, Mode::Both)
        .into_iter()
        .filter(|k| !still_needed(*k, &root, &opts.targets))
        .collect();
    let removing = rels(&kinds);
    for (kind, path) in resolve_kinds(&root, kinds)? {
        let rel = kind.rel();
        let Some(old) = read_existing(&path, rel)? else {
            continue;
        };
        if section_needed_elsewhere(kind, &path, &root, &opts.targets) {
            continue;
        }
        let after = remove_text(kind, &old).map_err(|e| format!("{rel}: {e}"))?;
        let change = match after {
            Some(text) => Change::Write(text),
            None => Change::Delete,
        };
        plan.push(Planned {
            kind,
            path,
            old: Some(old),
            change,
        });
    }
    let mut files = apply(plan)?;
    if let Some(ep) = plan_exclude(&root, &[], &removing, false)? {
        let action = apply_exclude(ep)?;
        if action != Action::Unchanged {
            files.push(FileResult {
                rel: EXCLUDE_REL.to_string(),
                action,
            });
        }
    }
    for dir in OWNED_DIRS {
        // remove_dir only succeeds on an empty directory.
        let _ = std::fs::remove_dir(root.join(dir));
    }
    let mut notes = Vec::new();
    if root.join(".llm-bridge").exists() {
        notes.push(
            ".llm-bridge/ holds task history (including the snapshots revert_task needs); \
delete it yourself when you no longer need it"
                .to_string(),
        );
    }
    Ok(Outcome { root, files, notes })
}

/// What `kind`'s file holds once init's part is taken out; `None` = nothing is left, delete it.
fn remove_text(kind: Kind, old: &str) -> Result<Option<String>, String> {
    match kind {
        Kind::McpJson => edit_json::mcp_json_remove(old),
        Kind::ClaudeSettings => edit_json::claude_settings_remove(old),
        Kind::ClaudeMd | Kind::AgentsMd => markdown::remove_section(old),
        Kind::CodexToml => edit_toml::codex_remove(old),
        Kind::AgPlugin | Kind::AgMcp | Kind::AgRule => Ok(None),
        // Delete only a file init generated; a hand-written one is the user's.
        Kind::BridgeToml if edit_toml::bridge_toml_is_generated(old) => Ok(None),
        Kind::BridgeToml => Ok(Some(old.to_string())),
    }
}

/// `still_needed`, also when CLAUDE.md is a symlink to AGENTS.md: the section in it is then
/// the one Codex and Antigravity read.
fn section_needed_elsewhere(kind: Kind, path: &Path, root: &Path, removing: &[Target]) -> bool {
    if still_needed(kind, root, removing) {
        return true;
    }
    kind == Kind::ClaudeMd
        && crate::sandbox::Sandbox::new(root)
            .and_then(|sb| sb.resolve_new(Kind::AgentsMd.rel()))
            .is_ok_and(|agents| agents == path)
        && still_needed(Kind::AgentsMd, root, removing)
}

/// Shared files stay while a target that is not being removed still uses them.
fn still_needed(kind: Kind, root: &Path, removing: &[Target]) -> bool {
    let users: &[Target] = match kind {
        Kind::AgentsMd => &[Target::Codex, Target::Antigravity],
        Kind::BridgeToml => &ALL_TARGETS,
        _ => return false,
    };
    users
        .iter()
        .any(|t| !removing.contains(t) && is_installed(*t, root))
}

/// Whether a target's own registration is present in the project.
fn is_installed(target: Target, root: &Path) -> bool {
    let read = |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
    match target {
        Target::Claude => read(".mcp.json")
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .is_some_and(|v| v["mcpServers"].get(edit_json::SERVER).is_some()),
        Target::Codex => read(".codex/config.toml")
            .and_then(|t| t.parse::<toml_edit::DocumentMut>().ok())
            .is_some_and(|d| {
                d.get("mcp_servers")
                    .and_then(|m| m.get(edit_json::SERVER))
                    .is_some()
            }),
        Target::Antigravity => root.join(Kind::AgPlugin.rel()).is_file(),
    }
}

fn final_has_verify(plan: &[Planned]) -> bool {
    plan.iter()
        .filter(|p| p.kind == Kind::BridgeToml)
        .filter_map(|p| match &p.change {
            Change::Write(t) => Some(t.as_str()),
            _ => p.old.as_deref(),
        })
        .any(|text| {
            text.parse::<toml_edit::DocumentMut>()
                .ok()
                .and_then(|d| d.get("verify").and_then(|v| v.as_str()).map(String::from))
                .is_some_and(|v| !v.trim().is_empty())
        })
}

/// Everything was computed already; only now touch the disk.
fn apply(plan: Vec<Planned>) -> Result<Vec<FileResult>, String> {
    let mut results = Vec::new();
    for p in plan {
        let rel = p.kind.rel();
        let path = p.path;
        let action = match p.change {
            Change::Keep => Action::Unchanged,
            Change::Write(text) if p.old.as_deref() == Some(text.as_str()) => Action::Unchanged,
            Change::Write(text) => {
                write_atomic(&path, &text).map_err(|e| format!("{rel}: {e}"))?;
                if p.old.is_some() {
                    Action::Updated
                } else {
                    Action::Created
                }
            }
            Change::Delete => {
                std::fs::remove_file(&path).map_err(|e| format!("{rel}: {e}"))?;
                Action::Removed
            }
        };
        results.push(FileResult {
            rel: rel.to_string(),
            action,
        });
    }
    Ok(results)
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".llm-bridge-tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

fn on_path(name: &str) -> bool {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|dir| dir.join(&exe).is_file()))
        .unwrap_or(false)
}

pub fn render_outcome(o: &Outcome, verb: &str) -> String {
    let mut lines = vec![format!("llm-bridge {verb} in {}", o.root.display())];
    if o.files.is_empty() {
        lines.push("  (nothing to do)".into());
    }
    for f in &o.files {
        let action = match f.action {
            Action::Created => "created",
            Action::Updated => "updated",
            Action::Unchanged => "unchanged",
            Action::Removed => "removed",
        };
        lines.push(format!("  {action:<9} {}", f.rel));
    }
    if !o.notes.is_empty() {
        lines.push("next steps:".into());
        for n in &o.notes {
            lines.push(format!("  - {n}"));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(".git")).unwrap();
        d
    }

    fn opts(path: &Path) -> InitOptions {
        InitOptions {
            path: path.into(),
            targets: ALL_TARGETS.to_vec(),
            verify: None,
            force: false,
            local: false,
        }
    }

    fn local_opts(path: &Path) -> InitOptions {
        InitOptions {
            local: true,
            ..opts(path)
        }
    }

    /// Every file under `root` except `.git/`, with its bytes.
    fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for e in std::fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                let rel = p
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel == ".git" {
                    continue;
                }
                if p.is_dir() {
                    out.insert(format!("{rel}/"), Vec::new());
                    walk(&p, root, out);
                } else {
                    out.insert(rel, std::fs::read(&p).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    fn action_of(o: &Outcome, rel: &str) -> Option<Action> {
        o.files.iter().find(|f| f.rel == rel).map(|f| f.action)
    }

    const ALL_FILES: [&str; 8] = [
        ".mcp.json",
        ".claude/settings.local.json",
        "CLAUDE.md",
        ".codex/config.toml",
        "AGENTS.md",
        ".agents/plugins/llm-bridge/plugin.json",
        ".agents/plugins/llm-bridge/mcp_config.json",
        ".llm-bridge.toml",
    ];

    #[test]
    fn init_empty_repo_creates_everything() {
        let d = repo();
        std::fs::write(d.path().join("Cargo.toml"), "[package]\n").unwrap();
        let o = run_init(&opts(d.path())).unwrap();
        for f in ALL_FILES {
            assert_eq!(action_of(&o, f), Some(Action::Created), "{f}");
            assert!(d.path().join(f).is_file(), "{f}");
        }
        let toml = std::fs::read_to_string(d.path().join(".llm-bridge.toml")).unwrap();
        assert!(toml.contains("cargo check"));
    }

    #[test]
    fn init_twice_all_unchanged() {
        let d = repo();
        run_init(&opts(d.path())).unwrap();
        let o = run_init(&opts(d.path())).unwrap();
        for f in &o.files {
            assert_eq!(f.action, Action::Unchanged, "{}", f.rel);
        }
        assert_eq!(o.files.len(), ALL_FILES.len());
    }

    #[test]
    fn uninit_notes_leftover_bridge_dir() {
        let d = repo();
        let p = d.path();
        run_init(&opts(p)).unwrap();
        std::fs::create_dir_all(p.join(".llm-bridge/tasks/t1")).unwrap();
        let o = run_uninit(&opts(p)).unwrap();
        let notes = o.notes.join("\n");
        assert!(notes.contains(".llm-bridge/"), "{notes}");
        assert!(notes.contains("revert_task"), "{notes}");
        assert!(p.join(".llm-bridge/tasks/t1").is_dir());
    }

    #[test]
    fn uninit_has_no_note_without_bridge_dir() {
        let d = repo();
        let p = d.path();
        run_init(&opts(p)).unwrap();
        let o = run_uninit(&opts(p)).unwrap();
        assert!(o.notes.is_empty(), "{:?}", o.notes);
    }

    #[test]
    fn init_then_uninit_restores_tree() {
        let d = repo();
        let p = d.path();
        std::fs::write(
            p.join(".mcp.json"),
            "{\n  \"mcpServers\": {\n    \"other\": {\n      \"command\": \"x\"\n    }\n  }\n}\n",
        )
        .unwrap();
        std::fs::create_dir(p.join(".codex")).unwrap();
        std::fs::write(
            p.join(".codex/config.toml"),
            "# mine\n[mcp_servers.other]\ncommand = \"x\"\n",
        )
        .unwrap();
        std::fs::write(p.join("CLAUDE.md"), "# Project rules\r\nbe nice\r\n").unwrap();
        std::fs::create_dir(p.join("src")).unwrap();
        std::fs::write(p.join("src/lib.rs"), "fn a() {}\n").unwrap();
        let before = snapshot(p);
        run_init(&opts(p)).unwrap();
        assert_ne!(snapshot(p), before);
        let o = run_uninit(&opts(p)).unwrap();
        assert_eq!(snapshot(p), before);
        assert_eq!(action_of(&o, ".mcp.json"), Some(Action::Updated));
        assert_eq!(action_of(&o, "AGENTS.md"), Some(Action::Removed));
    }

    #[test]
    fn uninit_on_fresh_repo_removes_dirs() {
        let d = repo();
        run_init(&opts(d.path())).unwrap();
        run_uninit(&opts(d.path())).unwrap();
        assert!(
            snapshot(d.path()).is_empty(),
            "{:?}",
            snapshot(d.path()).keys()
        );
    }

    #[test]
    fn bad_existing_json_writes_nothing() {
        let d = repo();
        std::fs::write(d.path().join(".mcp.json"), "{oops").unwrap();
        let err = run_init(&opts(d.path())).unwrap_err();
        assert!(err.contains(".mcp.json"), "{err}");
        assert!(!d.path().join("CLAUDE.md").exists());
        assert!(!d.path().join(".llm-bridge.toml").exists());
    }

    #[test]
    fn runs_from_subdirectory() {
        let d = repo();
        std::fs::create_dir_all(d.path().join("src/deep")).unwrap();
        let o = run_init(&opts(&d.path().join("src/deep"))).unwrap();
        assert!(d.path().join(".mcp.json").is_file());
        assert!(!d.path().join("src/deep/.mcp.json").exists());
        assert_eq!(o.root, dunce::canonicalize(d.path()).unwrap());
    }

    #[test]
    fn not_a_repo_is_error() {
        let d = tempfile::tempdir().unwrap();
        let err = run_init(&opts(d.path())).unwrap_err();
        assert!(err.contains("git"), "{err}");
    }

    #[test]
    fn target_codex_only() {
        let d = repo();
        let mut o = opts(d.path());
        o.targets = vec![Target::Codex];
        run_init(&o).unwrap();
        let files: Vec<String> = snapshot(d.path())
            .into_keys()
            .filter(|k| !k.ends_with('/'))
            .collect();
        assert_eq!(
            files,
            [".codex/config.toml", ".llm-bridge.toml", "AGENTS.md"]
        );
    }

    #[test]
    fn force_updates_verify() {
        let d = repo();
        std::fs::write(d.path().join(".llm-bridge.toml"), "verify = \"old\"\n").unwrap();
        let mut o = opts(d.path());
        o.verify = Some("new".into());
        run_init(&o).unwrap();
        assert!(
            std::fs::read_to_string(d.path().join(".llm-bridge.toml"))
                .unwrap()
                .contains("old")
        );
        o.force = true;
        let out = run_init(&o).unwrap();
        assert_eq!(action_of(&out, ".llm-bridge.toml"), Some(Action::Updated));
        assert!(
            std::fs::read_to_string(d.path().join(".llm-bridge.toml"))
                .unwrap()
                .contains("new")
        );
    }

    #[test]
    fn notes_mention_codex_trust_and_missing_verify() {
        let d = repo();
        let o = run_init(&opts(d.path())).unwrap();
        let notes = o.notes.join("\n");
        assert!(notes.contains("trusted"), "{notes}");
        assert!(notes.contains("verify"), "{notes}");
        let text = render_outcome(&o, "init");
        assert!(text.contains("created   .mcp.json"), "{text}");
        assert!(text.contains("next steps:"), "{text}");
    }

    #[test]
    fn uninit_keeps_preexisting_bridge_toml() {
        let d = repo();
        std::fs::write(d.path().join(".llm-bridge.toml"), "verify = \"make\"\n").unwrap();
        run_init(&opts(d.path())).unwrap();
        run_uninit(&opts(d.path())).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join(".llm-bridge.toml")).unwrap(),
            "verify = \"make\"\n"
        );
    }

    #[test]
    fn uninit_subset_keeps_shared_files() {
        let d = repo();
        run_init(&opts(d.path())).unwrap();
        let mut o = opts(d.path());
        o.targets = vec![Target::Codex];
        run_uninit(&o).unwrap();
        assert!(!d.path().join(".codex/config.toml").exists());
        // Antigravity still reads AGENTS.md; every client still uses .llm-bridge.toml.
        assert!(d.path().join("AGENTS.md").is_file());
        assert!(d.path().join(".llm-bridge.toml").is_file());
        // Removing the last users of the shared files removes them too.
        o.targets = vec![Target::Claude, Target::Antigravity];
        run_uninit(&o).unwrap();
        assert!(
            snapshot(d.path()).is_empty(),
            "{:?}",
            snapshot(d.path()).keys()
        );
    }

    fn try_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        let r = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let r = if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        };
        if r.is_err() {
            eprintln!("skipping: cannot create symlinks here");
        }
        r.is_ok()
    }

    #[test]
    fn symlinked_claude_md_is_written_through() {
        let d = repo();
        std::fs::write(d.path().join("AGENTS.md"), "# Rules\n").unwrap();
        if !try_symlink(&d.path().join("AGENTS.md"), &d.path().join("CLAUDE.md")) {
            return;
        }
        let before = snapshot(d.path());
        run_init(&opts(d.path())).unwrap();
        let meta = std::fs::symlink_metadata(d.path().join("CLAUDE.md")).unwrap();
        assert!(
            meta.file_type().is_symlink(),
            "CLAUDE.md must stay a symlink"
        );
        let agents = std::fs::read_to_string(d.path().join("AGENTS.md")).unwrap();
        assert_eq!(agents.matches(markdown::START).count(), 1, "{agents}");
        run_uninit(&opts(d.path())).unwrap();
        assert_eq!(snapshot(d.path()), before);
    }

    #[test]
    fn config_dir_symlink_outside_root_is_refused() {
        let d = repo();
        let outside = tempfile::tempdir().unwrap();
        if !try_symlink(outside.path(), &d.path().join(".claude")) {
            return;
        }
        let err = run_init(&opts(d.path())).unwrap_err();
        assert!(err.contains(".claude"), "{err}");
        assert!(std::fs::read_dir(outside.path()).unwrap().next().is_none());
    }

    #[test]
    fn parse_targets_cases() {
        assert_eq!(
            parse_targets("claude,CODEX").unwrap(),
            vec![Target::Claude, Target::Codex]
        );
        assert_eq!(
            parse_targets(" antigravity ").unwrap(),
            vec![Target::Antigravity]
        );
        assert!(parse_targets("x").is_err());
    }

    fn read(root: &Path, rel: &str) -> String {
        std::fs::read_to_string(root.join(rel)).unwrap()
    }

    const LOCAL_FILES: [&str; 7] = [
        ".mcp.json",
        ".claude/settings.local.json",
        ".codex/config.toml",
        ".agents/plugins/llm-bridge/plugin.json",
        ".agents/plugins/llm-bridge/mcp_config.json",
        ".agents/rules/llm-bridge.md",
        ".llm-bridge.toml",
    ];

    #[test]
    fn local_init_leaves_tracked_candidates_alone() {
        let d = repo();
        let p = d.path();
        std::fs::write(p.join("CLAUDE.md"), "# Mine\n").unwrap();
        std::fs::write(p.join("AGENTS.md"), "# Agents\n").unwrap();
        let o = run_init(&local_opts(p)).unwrap();
        assert_eq!(read(p, "CLAUDE.md"), "# Mine\n");
        assert_eq!(read(p, "AGENTS.md"), "# Agents\n");
        assert!(!p.join("CLAUDE.local.md").exists());
        assert!(read(p, ".claude/settings.local.json").contains("llm-bridge guidance"));
        assert!(read(p, ".codex/config.toml").contains("developer_instructions"));
        assert!(read(p, ".agents/rules/llm-bridge.md").starts_with("---\ntrigger: always_on\n"));
        for f in LOCAL_FILES {
            assert_eq!(action_of(&o, f), Some(Action::Created), "{f}");
        }
        assert_eq!(action_of(&o, "CLAUDE.md"), None);
        assert_eq!(action_of(&o, "AGENTS.md"), None);
    }

    #[test]
    fn local_init_twice_all_unchanged() {
        let d = repo();
        run_init(&local_opts(d.path())).unwrap();
        let o = run_init(&local_opts(d.path())).unwrap();
        for f in &o.files {
            assert_eq!(f.action, Action::Unchanged, "{}", f.rel);
        }
        // The files plus the exclude row, which local mode always reports.
        assert_eq!(o.files.len(), LOCAL_FILES.len() + 1);
    }

    #[test]
    fn local_then_uninit_restores_tree() {
        let d = repo();
        let p = d.path();
        let settings = serde_json::json!({"hooks": {"PreToolUse": [
            {"matcher": "Bash", "hooks": [{"type": "command", "command": "check"}]}
        ]}});
        std::fs::create_dir(p.join(".claude")).unwrap();
        std::fs::write(
            p.join(".claude/settings.local.json"),
            format!("{}\n", serde_json::to_string_pretty(&settings).unwrap()),
        )
        .unwrap();
        std::fs::create_dir(p.join(".codex")).unwrap();
        std::fs::write(
            p.join(".codex/config.toml"),
            "developer_instructions = \"mine\"\n\n[mcp_servers.other]\ncommand = \"x\"\n",
        )
        .unwrap();
        std::fs::write(p.join("CLAUDE.md"), "# Rules\r\nbe nice\r\n").unwrap();
        let before = snapshot(p);
        run_init(&local_opts(p)).unwrap();
        assert_ne!(snapshot(p), before);
        run_uninit(&opts(p)).unwrap();
        assert_eq!(snapshot(p), before);
    }

    #[test]
    fn local_init_then_uninit_on_fresh_repo_leaves_nothing() {
        let d = repo();
        run_init(&local_opts(d.path())).unwrap();
        run_uninit(&opts(d.path())).unwrap();
        assert!(
            snapshot(d.path()).is_empty(),
            "{:?}",
            snapshot(d.path()).keys()
        );
    }

    #[test]
    fn switch_shared_local_shared_has_no_leftovers() {
        let d = repo();
        let p = d.path();
        run_init(&opts(p)).unwrap();
        assert!(p.join("CLAUDE.md").is_file() && p.join("AGENTS.md").is_file());

        let o = run_init(&local_opts(p)).unwrap();
        assert!(!p.join("CLAUDE.md").exists(), "only our section was in it");
        assert!(!p.join("AGENTS.md").exists());
        assert_eq!(action_of(&o, "CLAUDE.md"), Some(Action::Removed));
        assert!(p.join(".agents/rules/llm-bridge.md").is_file());
        assert!(read(p, ".claude/settings.local.json").contains("llm-bridge guidance"));
        assert!(read(p, ".codex/config.toml").contains("developer_instructions"));

        run_init(&opts(p)).unwrap();
        assert!(!p.join(".agents/rules/llm-bridge.md").exists());
        assert!(!p.join(".agents/rules").exists());
        assert!(!read(p, ".claude/settings.local.json").contains("llm-bridge guidance"));
        assert!(!read(p, ".codex/config.toml").contains("developer_instructions"));
        for f in ["CLAUDE.md", "AGENTS.md"] {
            assert_eq!(read(p, f).matches(markdown::START).count(), 1, "{f}");
        }
    }

    #[test]
    fn switching_to_local_keeps_the_users_text_in_agents_md() {
        let d = repo();
        let p = d.path();
        std::fs::write(p.join("AGENTS.md"), "# Mine\n").unwrap();
        run_init(&opts(p)).unwrap();
        assert!(read(p, "AGENTS.md").contains(markdown::START));
        run_init(&local_opts(p)).unwrap();
        assert_eq!(read(p, "AGENTS.md"), "# Mine\n");
    }

    #[test]
    fn local_init_for_one_target_keeps_agents_md_another_target_uses() {
        let d = repo();
        let p = d.path();
        run_init(&opts(p)).unwrap();
        let mut o = local_opts(p);
        o.targets = vec![Target::Codex];
        run_init(&o).unwrap();
        // Antigravity is still set up the shared way and reads AGENTS.md.
        assert!(read(p, "AGENTS.md").contains(markdown::START));
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    /// A real repository, or `None` (test skipped) when git is not installed.
    fn real_repo() -> Option<tempfile::TempDir> {
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .ok()?;
        let d = tempfile::tempdir().unwrap();
        git(d.path(), &["init", "-q"]);
        Some(d)
    }

    fn exclude_text(root: &Path) -> String {
        std::fs::read_to_string(root.join(".git/info/exclude")).unwrap_or_default()
    }

    #[test]
    fn local_init_git_status_is_clean() {
        let Some(d) = real_repo() else { return };
        let p = d.path();
        std::fs::write(p.join("CLAUDE.md"), "# Mine\n").unwrap();
        std::fs::write(p.join("AGENTS.md"), "# Agents\n").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-q", "-m", "base"]);
        run_init(&local_opts(p)).unwrap();
        assert_eq!(git(p, &["status", "--porcelain"]), "");
        run_uninit(&opts(p)).unwrap();
        assert_eq!(git(p, &["status", "--porcelain"]), "");
        assert!(!exclude_text(p).contains("llm-bridge"));
    }

    #[test]
    fn local_init_records_exclude_row() {
        let d = repo();
        let o = run_init(&local_opts(d.path())).unwrap();
        assert_eq!(action_of(&o, ".git/info/exclude"), Some(Action::Created));
        let text = exclude_text(d.path());
        for f in LOCAL_FILES {
            assert!(text.contains(&format!("/{f}\n")), "{f}: {text}");
        }
        assert!(
            !text.contains("CLAUDE.md") && !text.contains("AGENTS.md"),
            "{text}"
        );
    }

    #[test]
    fn shared_init_has_no_exclude_row() {
        let d = repo();
        let o = run_init(&opts(d.path())).unwrap();
        assert_eq!(action_of(&o, ".git/info/exclude"), None);
        assert!(!d.path().join(".git/info/exclude").exists());
    }

    #[test]
    fn uninit_removes_exclude_block_and_restores_user_lines() {
        let d = repo();
        let p = d.path();
        std::fs::create_dir_all(p.join(".git/info")).unwrap();
        std::fs::write(p.join(".git/info/exclude"), "*.log\nmine").unwrap();
        run_init(&local_opts(p)).unwrap();
        assert!(exclude_text(p).starts_with("*.log\nmine"));
        let o = run_uninit(&opts(p)).unwrap();
        assert_eq!(exclude_text(p), "*.log\nmine");
        assert_eq!(action_of(&o, ".git/info/exclude"), Some(Action::Updated));
    }

    #[test]
    fn partial_uninit_keeps_other_targets_entries() {
        let d = repo();
        let p = d.path();
        run_init(&local_opts(p)).unwrap();
        let mut o = opts(p);
        o.targets = vec![Target::Codex];
        run_uninit(&o).unwrap();
        let text = exclude_text(p);
        assert!(text.contains("/.mcp.json\n"), "{text}");
        assert!(text.contains("/.llm-bridge.toml\n"), "{text}");
        assert!(!text.contains("/.codex/config.toml"), "{text}");
    }

    #[test]
    fn shared_init_after_local_drops_exclude_entries() {
        let d = repo();
        let p = d.path();
        run_init(&local_opts(p)).unwrap();
        run_init(&opts(p)).unwrap();
        assert!(
            !exclude_text(p).contains("llm-bridge"),
            "{}",
            exclude_text(p)
        );
    }

    #[test]
    fn tracked_mcp_json_warns_but_is_still_written() {
        let Some(d) = real_repo() else { return };
        let p = d.path();
        std::fs::write(p.join(".mcp.json"), "{\"mcpServers\":{}}\n").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-q", "-m", "base"]);
        let o = run_init(&local_opts(p)).unwrap();
        let notes = o.notes.join("\n");
        assert!(notes.contains(".mcp.json is already tracked"), "{notes}");
        assert!(
            !notes.contains(".llm-bridge.toml is already tracked"),
            "{notes}"
        );
        assert!(read(p, ".mcp.json").contains("llm-bridge"));
    }

    #[test]
    fn exclude_goes_to_the_real_git_dir_when_dot_git_is_a_file() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(outer.path().join("real.git")).unwrap();
        std::fs::write(root.join(".git"), "gitdir: ../real.git\n").unwrap();
        run_init(&local_opts(&root)).unwrap();
        let text = std::fs::read_to_string(outer.path().join("real.git/info/exclude")).unwrap();
        assert!(text.contains("/.mcp.json\n"), "{text}");
        assert!(root.join(".git").is_file());
    }

    #[test]
    fn local_init_never_edits_a_tracked_shared_section() {
        let Some(d) = real_repo() else { return };
        let p = d.path();
        std::fs::write(p.join("CLAUDE.md"), "# Mine\n").unwrap();
        run_init(&opts(p)).unwrap(); // the shared form, then committed by the team
        git(p, &["add", "."]);
        git(p, &["commit", "-q", "-m", "shared init"]);
        let (claude, agents) = (read(p, "CLAUDE.md"), read(p, "AGENTS.md"));
        let o = run_init(&local_opts(p)).unwrap();
        assert_eq!(read(p, "CLAUDE.md"), claude);
        assert_eq!(read(p, "AGENTS.md"), agents);
        assert_eq!(action_of(&o, "CLAUDE.md"), None);
        assert_eq!(action_of(&o, "AGENTS.md"), None);
        let status = git(p, &["status", "--porcelain"]);
        assert!(
            !status.contains("CLAUDE.md") && !status.contains("AGENTS.md"),
            "{status}"
        );
        let notes = o.notes.join("\n");
        assert!(notes.contains("CLAUDE.md is tracked"), "{notes}");
        assert!(notes.contains("AGENTS.md is tracked"), "{notes}");
    }

    #[test]
    fn uninit_keeps_a_preexisting_empty_exclude_file() {
        let d = repo();
        let p = d.path();
        std::fs::create_dir_all(p.join(".git/info")).unwrap();
        std::fs::write(p.join(".git/info/exclude"), "").unwrap();
        run_init(&local_opts(p)).unwrap();
        run_uninit(&opts(p)).unwrap();
        assert!(p.join(".git/info/exclude").is_file());
        assert_eq!(exclude_text(p), "");
    }

    #[test]
    fn exclude_is_written_before_the_project_files() {
        let d = repo();
        let p = d.path();
        // A folder where the temp file of the exclude write goes: that write fails.
        std::fs::create_dir_all(p.join(".git/info/exclude.llm-bridge-tmp")).unwrap();
        let err = run_init(&local_opts(p)).unwrap_err();
        assert!(err.contains("exclude"), "{err}");
        assert!(
            !p.join(".mcp.json").exists(),
            "files appeared without being excluded"
        );
    }

    #[test]
    fn symlinked_claude_md_does_not_lose_the_section_codex_reads() {
        let d = repo();
        let p = d.path();
        std::fs::write(p.join("AGENTS.md"), "# Rules\n").unwrap();
        if !try_symlink(&p.join("AGENTS.md"), &p.join("CLAUDE.md")) {
            return;
        }
        run_init(&opts(p)).unwrap();
        assert!(read(p, "AGENTS.md").contains(markdown::START));
        // Claude goes local, Codex and Antigravity stay shared: AGENTS.md is still theirs.
        let mut o = local_opts(p);
        o.targets = vec![Target::Claude];
        run_init(&o).unwrap();
        assert!(read(p, "AGENTS.md").contains(markdown::START));
        let mut u = opts(p);
        u.targets = vec![Target::Claude];
        run_uninit(&u).unwrap();
        assert!(read(p, "AGENTS.md").contains(markdown::START));
    }
}
