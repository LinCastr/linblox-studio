//! Turns what the game printed during a playtest into a short list of problems.

use crate::bridge::StudioLogEntry;
use crate::editor::find_script;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub is_error: bool,
    pub message: String,
    pub times: usize,
    /// File and line in the synced project, when the message comes from one of its scripts.
    pub file: Option<String>,
    pub line: Option<u32>,
}

/// Errors first, each one once.
pub fn summarize(entries: &[StudioLogEntry], sourcemap: Option<&Value>) -> Vec<Problem> {
    let mut problems: Vec<Problem> = Vec::new();
    for entry in entries {
        let is_error = entry.level.eq_ignore_ascii_case("error");
        let is_warning = entry.level.to_lowercase().starts_with("warn");
        let message = entry.message.trim();
        if !(is_error || is_warning) || message.is_empty() || message.contains("LinbloxAI") {
            continue;
        }
        let known = problems
            .iter_mut()
            .find(|p| p.message == message && p.is_error == is_error);
        if let Some(known) = known {
            known.times += 1;
            continue;
        }
        let script = sourcemap.and_then(|map| find_script(map, message));
        let (file, line) = script.unzip();
        problems.push(Problem {
            is_error,
            message: message.to_string(),
            times: 1,
            file,
            line,
        });
    }
    problems.sort_by_key(|problem| !problem.is_error);
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repeated_messages_become_one_problem_with_its_file() {
        let entry = |level: &str, message: &str| StudioLogEntry {
            level: level.into(),
            message: message.into(),
            timestamp_ms: 0,
        };
        let map = json!({ "children": [{ "name": "ServerScriptService", "children": [
            { "name": "Main", "filePaths": ["src/Main.server.luau"] },
        ]}]});
        let problems = summarize(
            &[
                entry("info", "hello"),
                entry("warning", "slow"),
                entry("error", "ServerScriptService.Main:3: oops"),
                entry("error", "ServerScriptService.Main:3: oops"),
            ],
            Some(&map),
        );
        assert_eq!(problems.len(), 2);
        assert_eq!((problems[0].times, problems[0].line), (2, Some(3)));
        assert_eq!(problems[0].file.as_deref(), Some("src/Main.server.luau"));
        assert!(!problems[1].is_error);
    }
}
