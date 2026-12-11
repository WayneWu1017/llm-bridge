//! Stops the model from repeating a call that keeps giving the same result.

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
    /// (tool name, arguments, result) -> how often it happened in a row.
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
        let key = (name.to_string(), args.to_string(), result.to_string());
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
