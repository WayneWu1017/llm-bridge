//! Stops the model from repeating a call that keeps giving the same result.

use serde_json::Value;

/// What the loop should do about one executed tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Repeat {
    Fine,
    Warn,
    Stop,
}

/// Counts identical calls (name, arguments and result) until they repeat too often.
/// A successful edit clears the counts; `finish` and `run_check` are never counted.
#[derive(Debug, Default)]
pub(super) struct RepeatGuard {
    /// (tool name, arguments, result) -> how often it happened since the last file change.
    counts: Vec<((String, String, String), usize)>,
}

impl RepeatGuard {
    /// One executed tool call. A result starting with `Error:` is a failed call.
    pub(super) fn observe(&mut self, name: &str, args: &str, result: &str) -> Repeat {
        if matches!(name, "finish" | "run_check") {
            return Repeat::Fine;
        }
        let edits = matches!(
            name,
            "edit_file" | "create_file" | "delete_file" | "move_file"
        );
        if edits && !result.starts_with("Error:") {
            self.counts.clear();
            return Repeat::Fine;
        }
        let key = (name.to_string(), canonical(args), result.to_string());
        let entry = self.counts.iter_mut().find(|(k, _)| *k == key);
        let count = match entry {
            Some((_, count)) => {
                *count += 1;
                *count
            }
            None => {
                self.counts.push((key, 1));
                1
            }
        };
        if count == 3 {
            Repeat::Warn
        } else if count >= 5 {
            Repeat::Stop
        } else {
            Repeat::Fine
        }
    }
}

/// `args` with sorted keys and no extra spaces, so the same call written differently
/// compares equal. Text that is not JSON is compared as it is.
fn canonical(args: &str) -> String {
    fn sorted(v: Value) -> Value {
        match v {
            Value::Object(map) => {
                let mut entries: Vec<_> = map.into_iter().collect();
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                Value::Object(entries.into_iter().map(|(k, v)| (k, sorted(v))).collect())
            }
            Value::Array(items) => Value::Array(items.into_iter().map(sorted).collect()),
            other => other,
        }
    }
    serde_json::from_str(args).map_or_else(|_| args.to_string(), |v| sorted(v).to_string())
}
