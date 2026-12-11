//! The tools the local model can call: their definitions and their dispatch.

use serde_json::json;

use crate::codegraph::{self};
use crate::llm::ToolDef;
use crate::tools::glob::glob;
use crate::tools::grep::grep;
use crate::tools::read::{list_dir, read_file};
use crate::tools::truncate_output;
use crate::tools::write::{create_file, delete_file, edit_file_many, move_file};

use super::run::Run;
use super::todo::{parse_todos, render_todos};

/// Definitions of the built-in file tools plus `finish`.
pub fn local_tool_defs(has_deps: bool) -> Vec<ToolDef> {
    // Offered only when this project has dependency sources on this machine.
    let dep = |hint: &'static str| if has_deps { hint } else { "" };
    let def = |name: &str, description: &str, parameters: serde_json::Value| ToolDef {
        name: name.into(),
        description: description.into(),
        parameters,
    };
    vec![
        def(
            "read_file",
            "Read a text file with line numbers (max 400 lines per call). Files over 256 KiB need start_line/end_line; find the part with grep first.",
            json!({"type": "object", "properties": {
                "path": {"type": "string", "description": format!("Path relative to the repository root{}", dep(", or dep:<package>/<path> for a dependency's source"))},
                "start_line": {"type": "integer", "description": "First line to show (1-based)"},
                "end_line": {"type": "integer", "description": "Last line to show (inclusive)"}
            }, "required": ["path"]}),
        ),
        def(
            "list_dir",
            "List one directory level (respects .gitignore). Directories end with /.",
            json!({"type": "object", "properties": {
                "path": {"type": "string", "description": format!("Directory relative to the root; default .{}", dep(", or \"dep:\" to list the dependencies"))}
            }}),
        ),
        def(
            "grep",
            "Search file contents with a regex (respects .gitignore). Returns path:line: text.",
            json!({"type": "object", "properties": {
                "pattern": {"type": "string", "description": "Regular expression"},
                "path": {"type": "string", "description": format!("Limit to this file or directory{}", dep(", or dep:<package> to search a dependency"))},
                "glob": {"type": "string", "description": "Only files matching this glob, e.g. *.rs"}
            }, "required": ["pattern"]}),
        ),
        def(
            "glob",
            "Find files by name with a glob (respects .gitignore), e.g. \"**/*.test.ts\". A pattern without / matches at any depth; limit the directory with path.",
            json!({"type": "object", "properties": {
                "pattern": {"type": "string", "description": "Glob pattern, e.g. \"*.rs\" or \"src/**/Button*\""},
                "path": {"type": "string", "description": format!("Limit to this directory{}", dep(", or dep:<package> to search a dependency"))}
            }, "required": ["pattern"]}),
        ),
        def(
            "edit_file",
            "Replace text in a file: old_text + new_text for one change, or edits [{old_text, new_text}, ...] for several changes in the same file (max 20, applied in order, all or nothing; each old_text must match exactly once at that point, after the earlier edits).",
            json!({"type": "object", "properties": {
                "path": {"type": "string"},
                "old_text": {"type": "string", "description": "Exact current text, copied without line numbers"},
                "new_text": {"type": "string", "description": "Replacement text"},
                "edits": {"type": "array", "items": {"type": "object", "properties": {
                    "old_text": {"type": "string"},
                    "new_text": {"type": "string"}
                }, "required": ["old_text", "new_text"]}}
            }, "required": ["path"]}),
        ),
        def(
            "create_file",
            "Create a new file (fails if it already exists).",
            json!({"type": "object", "properties": {
                "path": {"type": "string"},
                "content": {"type": "string"}
            }, "required": ["path", "content"]}),
        ),
        def(
            "delete_file",
            "Delete one file. It can be restored by revert_task. Directories are not supported.",
            json!({"type": "object", "properties": {
                "path": {"type": "string"}
            }, "required": ["path"]}),
        ),
        def(
            "move_file",
            "Move or rename one file. 'to' must not exist. Imports and references are not updated: grep for the old path afterwards.",
            json!({"type": "object", "properties": {
                "from": {"type": "string"},
                "to": {"type": "string"}
            }, "required": ["from", "to"]}),
        ),
        def(
            "todo_write",
            "Keep a checklist for a task with 3 or more steps. Send the whole list every time; mark items pending, in_progress or completed and update it after each finished step. Do not use it for one- or two-step tasks.",
            json!({"type": "object", "properties": {
                "todos": {"type": "array", "items": {"type": "object", "properties": {
                    "content": {"type": "string"},
                    "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
                }, "required": ["content", "status"]}}
            }, "required": ["todos"]}),
        ),
        def(
            "finish",
            "Call when the task is complete. The project's verify command may run afterwards.",
            json!({"type": "object", "properties": {
                "summary": {"type": "string", "description": "2-4 sentences: what changed and what to double-check"}
            }, "required": ["summary"]}),
        ),
    ]
}

/// Definition of the `ask_cloud` tool: one question, paused until the answer arrives.
pub fn ask_cloud_tool_def() -> ToolDef {
    ToolDef {
        name: "ask_cloud".into(),
        description: "Pause the task and ask the cloud agent that gave it to you one question. \
Look in the repository first. Ask only when the answer is not there and a wrong guess would \
waste the work, such as a decision about behaviour that the task leaves open. The task stops \
until the answer arrives, and you have very few questions."
            .into(),
        parameters: json!({"type": "object", "properties": {
            "question": {"type": "string", "description": "The one question to ask"}
        }, "required": ["question"]}),
    }
}

/// Definition of the `run_check` tool: no parameters, the command comes from the project.
pub fn check_tool_def() -> ToolDef {
    ToolDef {
        name: "run_check".into(),
        description: "Run the project's quick check (build / type-check) and show the errors. \
Use it after a batch of edits, before finish. It does not replace finish."
            .into(),
        parameters: json!({"type": "object", "properties": {}}),
    }
}

impl Run {
    /// Run one non-finish tool; every failure becomes an `Error: …` string for the model.
    pub(super) async fn dispatch(&mut self, name: &str, raw_args: &str) -> String {
        let args: serde_json::Value = match serde_json::from_str(raw_args) {
            Ok(v @ serde_json::Value::Object(_)) => v,
            Ok(_) => return "Error: arguments must be a JSON object".into(),
            Err(e) => return format!("Error: arguments are not valid JSON ({e})"),
        };
        let result = match name {
            "read_file" => arg(&args, "path").and_then(|p| {
                read_file(
                    &self.sb,
                    p,
                    opt_usize(&args, "start_line"),
                    opt_usize(&args, "end_line"),
                )
                .map_err(|e| e.to_string())
            }),
            "list_dir" => {
                list_dir(&self.sb, opt_str(&args, "path").unwrap_or(".")).map_err(|e| e.to_string())
            }
            "grep" => arg(&args, "pattern").and_then(|pat| {
                grep(
                    &self.sb,
                    pat,
                    opt_str(&args, "path"),
                    opt_str(&args, "glob"),
                )
                .map_err(|e| e.to_string())
            }),
            "glob" => arg(&args, "pattern").and_then(|pat| {
                glob(&self.sb, pat, opt_str(&args, "path")).map_err(|e| e.to_string())
            }),
            "edit_file" => (|| {
                let p = arg(&args, "path")?;
                let edits = edit_args(&args)?;
                edit_file_many(&self.sb, &self.rec, p, &edits).map_err(|e| e.to_string())
            })(),
            "create_file" => (|| {
                let (p, content) = (arg(&args, "path")?, arg(&args, "content")?);
                create_file(&self.sb, &self.rec, p, content).map_err(|e| e.to_string())
            })(),
            "delete_file" => arg(&args, "path")
                .and_then(|p| delete_file(&self.sb, &self.rec, p).map_err(|e| e.to_string())),
            "move_file" => (|| {
                let (from, to) = (arg(&args, "from")?, arg(&args, "to")?);
                move_file(&self.sb, &self.rec, from, to).map_err(|e| e.to_string())
            })(),
            "todo_write" => match parse_todos(&args) {
                Ok(parsed) => {
                    self.todos = parsed;
                    Ok(render_todos(&self.todos))
                }
                Err(e) => Err(e),
            },
            other if codegraph::is_codegraph_tool(other) => match &self.codegraph {
                Some(cg) => cg.call(other, args.clone()).await,
                None => Err(format!("unknown tool '{other}'")),
            },
            other => Err(format!(
                "unknown tool '{other}'; available: read_file, list_dir, grep, glob, edit_file, create_file, delete_file, move_file, todo_write, finish"
            )),
        };
        match result {
            Ok(text) => truncate_output(text),
            Err(e) => truncate_output(format!("Error: {e}")),
        }
    }
}

/// `name path` when the call has a string `path` argument, else just `name`.
pub(super) fn tool_label(name: &str, raw_args: &str) -> String {
    let path = serde_json::from_str::<serde_json::Value>(raw_args)
        .ok()
        .and_then(|v| {
            ["path", "from"]
                .iter()
                .find_map(|k| v.get(*k).and_then(|p| p.as_str()).map(String::from))
        });
    match path {
        Some(p) => format!("{name} {p}"),
        None => name.to_string(),
    }
}

fn arg<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("missing required string argument '{key}'"))
}

/// The edit pairs of an `edit_file` call: either `old_text` + `new_text`, or `edits`.
fn edit_args(args: &serde_json::Value) -> Result<Vec<(String, String)>, String> {
    let either = "edit_file needs either old_text and new_text, or edits";
    match args.get("edits") {
        Some(edits) => {
            if args.get("old_text").is_some() || args.get("new_text").is_some() {
                return Err(format!(
                    "{either}: do not combine edits with old_text / new_text"
                ));
            }
            let Some(items) = edits.as_array() else {
                return Err("'edits' must be a list of {old_text, new_text} objects".into());
            };
            if items.is_empty() {
                return Err(
                    "'edits' must not be empty; give at least one {old_text, new_text}".into(),
                );
            }
            let mut pairs = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let item = item.as_object().ok_or_else(|| {
                    format!("edits[{i}] must be an object with old_text and new_text")
                })?;
                let old = item
                    .get("old_text")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| format!("edits[{i}] needs a string old_text"))?;
                let new = item
                    .get("new_text")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| format!("edits[{i}] needs a string new_text"))?;
                pairs.push((old.to_string(), new.to_string()));
            }
            Ok(pairs)
        }
        None => {
            if args.get("old_text").is_none() || args.get("new_text").is_none() {
                return Err(format!("{either}: old_text and new_text are missing"));
            }
            let old = arg(args, "old_text")?;
            let new = arg(args, "new_text")?;
            Ok(vec![(old.to_string(), new.to_string())])
        }
    }
}

fn opt_str<'a>(args: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(|v| v.as_str())
}

fn opt_usize(args: &serde_json::Value, key: &str) -> Option<usize> {
    args.get(key).and_then(|v| v.as_u64()).map(|n| n as usize)
}
