pub mod approval;
pub mod patch;
pub mod runner;

use std::fs;
use std::path::Path;

use regex::Regex;
use serde_json::{json, Value};
use walkdir::WalkDir;

use crate::config::ExecutionBackend;
use crate::tools::patch::{apply_patch, preview_patch, resolve_safe_path};
use crate::tools::runner::runner_for_backend;

const MAX_READ_BYTES: usize = 128 * 1024;
const MAX_SEARCH_MATCHES: usize = 100;

pub fn tool_definitions() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a UTF-8 text file inside the active task worktree.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative path inside the worktree" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_files",
                "description": "Search text files in the active worktree using a regex or literal query.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Regex pattern to search for" },
                        "subpath": { "type": "string", "description": "Optional relative subdirectory" }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "apply_patch",
                "description": "Create or edit a file inside the active worktree via unified diff ('patch'), full 'content', or 'old_text'/'new_text'.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative file path inside the worktree" },
                        "content": { "type": "string", "description": "Full file content to write" },
                        "old_text": { "type": "string", "description": "Exact existing snippet to replace" },
                        "new_text": { "type": "string", "description": "Replacement snippet" },
                        "patch": { "type": "string", "description": "Unified diff for git apply" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Execute a shell command in the active worktree (host direct or rootless Podman per workspace setting).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Shell command line to run" }
                    },
                    "required": ["command"]
                }
            }
        }
    ])
}

pub fn summarize_tool_call(tool_name: &str, args: &Value) -> String {
    match tool_name {
        "read_file" => format!(
            "Read {}",
            args.get("path").and_then(Value::as_str).unwrap_or("file")
        ),
        "search_files" => format!(
            "Search for '{}'",
            args.get("query").and_then(Value::as_str).unwrap_or("")
        ),
        "apply_patch" => {
            if let Some(p) = args.get("path").and_then(Value::as_str) {
                format!("Apply patch to {p}")
            } else {
                "Apply unified diff patch".to_string()
            }
        }
        "run_command" => {
            let cmd = args
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("(empty)");
            let short = if cmd.len() > 64 {
                format!("{}…", &cmd[..64])
            } else {
                cmd.to_string()
            };
            format!("Run `{short}`")
        }
        other => format!("Invoke {other}"),
    }
}

pub struct ToolExecutor;

impl ToolExecutor {
    pub fn preview_diff(worktree: &Path, tool_name: &str, args: &Value) -> Option<String> {
        if tool_name == "apply_patch" {
            preview_patch(worktree, args).ok()
        } else {
            None
        }
    }

    pub async fn execute(
        worktree: &Path,
        backend: &ExecutionBackend,
        tool_name: &str,
        args: &Value,
    ) -> Result<String, String> {
        match tool_name {
            "read_file" => {
                let rel = args
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing 'path'".to_string())?;
                let full = resolve_safe_path(worktree, rel).map_err(|e| e.to_string())?;
                let data = fs::read(&full).map_err(|e| format!("failed to read {rel}: {e}"))?;
                let truncated = data.len() > MAX_READ_BYTES;
                let slice = if truncated {
                    &data[..MAX_READ_BYTES]
                } else {
                    &data[..]
                };
                let mut text = String::from_utf8_lossy(slice).to_string();
                if truncated {
                    text.push_str("\n...[truncated at 128 KiB]");
                }
                Ok(text)
            }
            "search_files" => {
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing 'query'".to_string())?;
                let regex = Regex::new(query).map_err(|e| format!("invalid regex: {e}"))?;
                let start = match args.get("subpath").and_then(Value::as_str) {
                    Some(sub) if !sub.is_empty() => {
                        resolve_safe_path(worktree, sub).map_err(|e| e.to_string())?
                    }
                    _ => worktree.to_path_buf(),
                };
                let root = worktree.to_path_buf();
                tokio::task::spawn_blocking(move || search_dir(&root, &start, &regex))
                    .await
                    .map_err(|e| e.to_string())
            }
            "apply_patch" => apply_patch(worktree, args).map_err(|e| e.to_string()),
            "run_command" => {
                let command = args
                    .get("command")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing 'command'".to_string())?;
                let runner = runner_for_backend(backend);
                let out = runner
                    .run(worktree, command)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(out.format_for_tool())
            }
            other => Err(format!("unknown tool: {other}")),
        }
    }
}

fn search_dir(root: &Path, start: &Path, regex: &Regex) -> String {
    let mut matches = Vec::new();
    for entry in WalkDir::new(start)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            name != ".git" && name != "target" && name != "node_modules"
        })
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(content) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let rel = entry
            .path()
            .strip_prefix(root)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .to_string();
        for (idx, line) in content.lines().enumerate() {
            if regex.is_match(line) {
                matches.push(format!("{rel}:{}: {line}", idx + 1));
                if matches.len() >= MAX_SEARCH_MATCHES {
                    matches.push("...[limit reached]".to_string());
                    return matches.join("\n");
                }
            }
        }
    }
    if matches.is_empty() {
        "No matches found.".to_string()
    } else {
        matches.join("\n")
    }
}
