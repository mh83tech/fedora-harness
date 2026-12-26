use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;
use thiserror::Error;

use crate::worktree::format_new_file_diff;

#[derive(Debug, Error)]
pub enum PatchError {
    #[error("path escapes worktree root: {0}")]
    PathEscape(String),
    #[error("invalid patch arguments: {0}")]
    InvalidArgs(String),
    #[error("search text not found in {0}")]
    OldTextNotFound(String),
    #[error("git apply failed: {0}")]
    GitApplyFailed(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Resolves a relative path inside `worktree_root`, rejecting absolute paths
/// and parent-directory escapes (`..`) even when the target file doesn't exist yet.
pub fn resolve_safe_path(worktree_root: &Path, rel_path: &str) -> Result<PathBuf, PatchError> {
    let candidate = Path::new(rel_path);
    if candidate.is_absolute() {
        return Err(PatchError::PathEscape(rel_path.to_string()));
    }

    let mut normalized = PathBuf::new();
    for comp in candidate.components() {
        match comp {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(PatchError::PathEscape(rel_path.to_string()));
            }
        }
    }

    if normalized.as_os_str().is_empty() {
        return Err(PatchError::InvalidArgs("empty relative path".to_string()));
    }

    let canonical_root = worktree_root
        .canonicalize()
        .unwrap_or_else(|_| worktree_root.to_path_buf());
    let joined = canonical_root.join(&normalized);

    // If the file or an existing ancestor exists, verify canonical containment too
    // (guards against symlinks pointing outside the worktree).
    let mut probe = joined.as_path();
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => break,
        }
    }
    if probe.exists() {
        let canonical_probe = probe.canonicalize()?;
        if !canonical_probe.starts_with(&canonical_root) {
            return Err(PatchError::PathEscape(rel_path.to_string()));
        }
    }

    Ok(joined)
}

/// Builds a unified diff preview for an `apply_patch` request without mutating disk.
pub fn preview_patch(worktree_root: &Path, args: &Value) -> Result<String, PatchError> {
    if let Some(patch_text) = args.get("patch").and_then(Value::as_str) {
        return Ok(patch_text.to_string());
    }

    let rel_path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| PatchError::InvalidArgs("expected 'patch' or 'path'".to_string()))?;
    let target = resolve_safe_path(worktree_root, rel_path)?;

    let existing = if target.exists() {
        Some(fs::read_to_string(&target)?)
    } else {
        None
    };

    if let (Some(old_text), Some(new_text)) = (
        args.get("old_text").and_then(Value::as_str),
        args.get("new_text").and_then(Value::as_str),
    ) {
        let current = existing.ok_or_else(|| PatchError::OldTextNotFound(rel_path.to_string()))?;
        if !current.contains(old_text) {
            return Err(PatchError::OldTextNotFound(rel_path.to_string()));
        }
        let updated = current.replacen(old_text, new_text, 1);
        return Ok(simple_unified_diff(rel_path, &current, &updated));
    }

    if let Some(content) = args.get("content").and_then(Value::as_str) {
        return match existing {
            Some(old) => Ok(simple_unified_diff(rel_path, &old, content)),
            None => Ok(format_new_file_diff(rel_path, content)),
        };
    }

    Err(PatchError::InvalidArgs(
        "expected 'content', ('old_text' + 'new_text'), or 'patch'".to_string(),
    ))
}

/// Applies either a unified git diff (`patch`) or structured file edit (`path` + `content` / `old_text`+`new_text`).
pub fn apply_patch(worktree_root: &Path, args: &Value) -> Result<String, PatchError> {
    if let Some(patch_text) = args.get("patch").and_then(Value::as_str) {
        run_git_apply(worktree_root, patch_text, true)?;
        run_git_apply(worktree_root, patch_text, false)?;
        return Ok("Applied unified diff patch via git apply.".to_string());
    }

    let rel_path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| PatchError::InvalidArgs("expected 'patch' or 'path'".to_string()))?;
    let target = resolve_safe_path(worktree_root, rel_path)?;

    if let (Some(old_text), Some(new_text)) = (
        args.get("old_text").and_then(Value::as_str),
        args.get("new_text").and_then(Value::as_str),
    ) {
        let current = fs::read_to_string(&target)
            .map_err(|_| PatchError::OldTextNotFound(rel_path.to_string()))?;
        if !current.contains(old_text) {
            return Err(PatchError::OldTextNotFound(rel_path.to_string()));
        }
        let updated = current.replacen(old_text, new_text, 1);
        fs::write(&target, updated)?;
        return Ok(format!("Updated {rel_path} (search/replace)."));
    }

    if let Some(content) = args.get("content").and_then(Value::as_str) {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let existed = target.exists();
        fs::write(&target, content)?;
        return Ok(if existed {
            format!("Overwrote {rel_path} ({} bytes).", content.len())
        } else {
            format!("Created {rel_path} ({} bytes).", content.len())
        });
    }

    Err(PatchError::InvalidArgs(
        "expected 'content', ('old_text' + 'new_text'), or 'patch'".to_string(),
    ))
}

fn run_git_apply(worktree_root: &Path, patch_text: &str, check_only: bool) -> Result<(), PatchError> {
    use std::io::Write;
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(worktree_root).arg("apply");
    if check_only {
        cmd.arg("--check");
    }
    cmd.arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(patch_text.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(PatchError::GitApplyFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

fn simple_unified_diff(rel_path: &str, old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid_end = old_lines.len().saturating_sub(suffix);
    let new_mid_end = new_lines.len().saturating_sub(suffix);
    let ctx_start = prefix.saturating_sub(3);
    let old_ctx_end = (old_mid_end + 3).min(old_lines.len());
    let new_ctx_end = (new_mid_end + 3).min(new_lines.len());

    let old_start = ctx_start + 1;
    let old_len = old_ctx_end.saturating_sub(ctx_start);
    let new_start = ctx_start + 1;
    let new_len = new_ctx_end.saturating_sub(ctx_start);

    let mut out = format!(
        "diff --git a/{rel_path} b/{rel_path}\n--- a/{rel_path}\n+++ b/{rel_path}\n@@ -{old_start},{old_len} +{new_start},{new_len} @@\n"
    );

    for line in &old_lines[ctx_start..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    for line in &old_lines[prefix..old_mid_end] {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in &new_lines[prefix..new_mid_end] {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    for line in &old_lines[old_mid_end..old_ctx_end] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_path_traversal_and_absolute_paths() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(
            resolve_safe_path(tmp.path(), "../secret.txt"),
            Err(PatchError::PathEscape(_))
        ));
        assert!(matches!(
            resolve_safe_path(tmp.path(), "/etc/passwd"),
            Err(PatchError::PathEscape(_))
        ));
        assert!(resolve_safe_path(tmp.path(), "src/main.rs").is_ok());
    }

    #[test]
    fn preview_and_apply_search_replace_patch() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("notes.md"), "line 1\nold line\nline 3\n").unwrap();

        let args = json!({
            "path": "notes.md",
            "old_text": "old line",
            "new_text": "new line"
        });

        let preview = preview_patch(tmp.path(), &args).expect("preview");
        assert!(preview.contains("-old line"));
        assert!(preview.contains("+new line"));
        // Preview must not mutate disk.
        assert!(fs::read_to_string(tmp.path().join("notes.md"))
            .unwrap()
            .contains("old line"));

        apply_patch(tmp.path(), &args).expect("apply");
        assert!(fs::read_to_string(tmp.path().join("notes.md"))
            .unwrap()
            .contains("new line"));
    }
}
