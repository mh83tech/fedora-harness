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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub index: usize,
    pub file_path: String,
    pub header: String,
    pub body: String,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone)]
struct ParsedFileSection {
    file_path: String,
    header_lines: Vec<String>,
    hunks: Vec<(String, Vec<String>)>,
}

fn parse_file_sections(unified_diff: &str) -> Vec<ParsedFileSection> {
    let mut sections: Vec<ParsedFileSection> = Vec::new();
    let mut current: Option<ParsedFileSection> = None;
    let mut current_hunk: Option<(String, Vec<String>)> = None;

    let flush_hunk = |sec: &mut Option<ParsedFileSection>, hk: &mut Option<(String, Vec<String>)>| {
        if let Some(h) = hk.take() {
            if let Some(s) = sec.as_mut() {
                s.hunks.push(h);
            }
        }
    };

    let flush_section = |out: &mut Vec<ParsedFileSection>,
                         sec: &mut Option<ParsedFileSection>,
                         hk: &mut Option<(String, Vec<String>)>| {
        flush_hunk(sec, hk);
        if let Some(s) = sec.take() {
            out.push(s);
        }
    };

    for line in unified_diff.lines() {
        if line.starts_with("diff --git ") {
            flush_section(&mut sections, &mut current, &mut current_hunk);
            let mut file_path = String::new();
            if let Some(rest) = line.strip_prefix("diff --git ") {
                let mut parts = rest.split_whitespace();
                let a = parts.next().unwrap_or("");
                let b = parts.next().unwrap_or("");
                let cleaned_b = b.strip_prefix("b/").unwrap_or(b);
                let cleaned_a = a.strip_prefix("a/").unwrap_or(a);
                file_path = if !cleaned_b.is_empty() {
                    cleaned_b.to_string()
                } else {
                    cleaned_a.to_string()
                };
            }
            current = Some(ParsedFileSection {
                file_path,
                header_lines: vec![line.to_string()],
                hunks: Vec::new(),
            });
            continue;
        }

        if line.starts_with("--- ") && current_hunk.is_none() {
            let need_new_section = current
                .as_ref()
                .map(|s| !s.hunks.is_empty() || s.header_lines.iter().any(|l| l.starts_with("--- ")))
                .unwrap_or(true);
            if need_new_section {
                flush_section(&mut sections, &mut current, &mut current_hunk);
                let raw = line.strip_prefix("--- ").unwrap_or("").trim();
                let cleaned = raw.strip_prefix("a/").unwrap_or(raw);
                let file_path = if cleaned == "/dev/null" {
                    String::new()
                } else {
                    cleaned.to_string()
                };
                current = Some(ParsedFileSection {
                    file_path,
                    header_lines: vec![line.to_string()],
                    hunks: Vec::new(),
                });
                continue;
            }
        }

        if line.starts_with("@@ ") {
            flush_hunk(&mut current, &mut current_hunk);
            if current.is_none() {
                current = Some(ParsedFileSection {
                    file_path: String::new(),
                    header_lines: Vec::new(),
                    hunks: Vec::new(),
                });
            }
            current_hunk = Some((line.to_string(), Vec::new()));
            continue;
        }

        if let Some((_, ref mut body_lines)) = current_hunk {
            body_lines.push(line.to_string());
        } else if let Some(ref mut sec) = current {
            if let Some(rest) = line.strip_prefix("+++ ") {
                let cleaned = rest.trim().strip_prefix("b/").unwrap_or(rest.trim());
                if cleaned != "/dev/null" && !cleaned.is_empty() {
                    sec.file_path = cleaned.to_string();
                }
            } else if sec.file_path.is_empty() {
                if let Some(rest) = line.strip_prefix("--- ") {
                    let cleaned = rest.trim().strip_prefix("a/").unwrap_or(rest.trim());
                    if cleaned != "/dev/null" && !cleaned.is_empty() {
                        sec.file_path = cleaned.to_string();
                    }
                }
            }
            sec.header_lines.push(line.to_string());
        }
    }

    flush_section(&mut sections, &mut current, &mut current_hunk);
    sections
}

/// Parses a unified diff string into sequential hunk descriptors across all files.
pub fn parse_unified_diff_hunks(unified_diff: &str) -> Vec<DiffHunk> {
    let sections = parse_file_sections(unified_diff);
    let mut out = Vec::new();
    let mut idx = 0usize;

    for sec in sections {
        for (header, body_lines) in sec.hunks {
            let mut additions = 0usize;
            let mut deletions = 0usize;
            for line in &body_lines {
                if line.starts_with('+') && !line.starts_with("+++") {
                    additions += 1;
                } else if line.starts_with('-') && !line.starts_with("---") {
                    deletions += 1;
                }
            }
            let body = if body_lines.is_empty() {
                String::new()
            } else {
                let mut s = body_lines.join("\n");
                s.push('\n');
                s
            };
            out.push(DiffHunk {
                index: idx,
                file_path: sec.file_path.clone(),
                header,
                body,
                additions,
                deletions,
            });
            idx += 1;
        }
    }
    out
}

/// Reconstructs a valid unified diff containing only the hunks whose 0-based indices
/// appear in `selected_indices`, keeping file headers only for files with selected hunks.
pub fn filter_unified_diff_hunks(
    unified_diff: &str,
    selected_indices: &[usize],
) -> Result<String, PatchError> {
    if selected_indices.is_empty() {
        return Err(PatchError::InvalidArgs("no hunks selected".into()));
    }

    let selected: std::collections::HashSet<usize> = selected_indices.iter().copied().collect();
    let sections = parse_file_sections(unified_diff);
    let mut out = String::new();
    let mut idx = 0usize;
    let mut kept_count = 0usize;

    for sec in sections {
        let mut chosen = Vec::new();
        for (header, body_lines) in sec.hunks {
            if selected.contains(&idx) {
                chosen.push((header, body_lines));
                kept_count += 1;
            }
            idx += 1;
        }
        if !chosen.is_empty() {
            for hl in &sec.header_lines {
                out.push_str(hl);
                out.push('\n');
            }
            for (header, body_lines) in chosen {
                out.push_str(&header);
                out.push('\n');
                for bl in body_lines {
                    out.push_str(&bl);
                    out.push('\n');
                }
            }
        }
    }

    if kept_count == 0 {
        return Err(PatchError::InvalidArgs(
            "selected hunk indices matched no hunks".into(),
        ));
    }

    if !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

#[derive(Clone, Copy)]
enum DiffOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

fn simple_unified_diff(rel_path: &str, old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();

    if old_lines == new_lines {
        return String::new();
    }

    let max_dp = 2000usize;
    if old_lines.len() > max_dp || new_lines.len() > max_dp {
        return single_hunk_unified_diff(rel_path, &old_lines, &new_lines);
    }

    // Trim shared prefix/suffix before running LCS DP to keep memory and runtime minimal.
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

    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let new_mid = &new_lines[prefix..new_lines.len() - suffix];
    let m = old_mid.len();
    let n = new_mid.len();

    if m.saturating_mul(n) > 1_000_000 {
        return single_hunk_unified_diff(rel_path, &old_lines, &new_lines);
    }

    let mut dp = vec![0u32; (m + 1) * (n + 1)];
    let cols = n + 1;
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i * cols + j] = if old_mid[i] == new_mid[j] {
                dp[(i + 1) * cols + (j + 1)] + 1
            } else {
                dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
            };
        }
    }

    let mut ops = Vec::with_capacity(old_lines.len() + new_lines.len());
    for i in 0..prefix {
        ops.push(DiffOp::Equal(i, i));
    }
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if old_mid[i] == new_mid[j] {
            ops.push(DiffOp::Equal(prefix + i, prefix + j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            ops.push(DiffOp::Delete(prefix + i));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(prefix + j));
            j += 1;
        }
    }
    while i < m {
        ops.push(DiffOp::Delete(prefix + i));
        i += 1;
    }
    while j < n {
        ops.push(DiffOp::Insert(prefix + j));
        j += 1;
    }
    let old_tail_start = old_lines.len() - suffix;
    let new_tail_start = new_lines.len() - suffix;
    for k in 0..suffix {
        ops.push(DiffOp::Equal(old_tail_start + k, new_tail_start + k));
    }

    let context = 3usize;
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| match op {
            DiffOp::Equal(_, _) => None,
            _ => Some(idx),
        })
        .collect();

    if change_indices.is_empty() {
        return String::new();
    }

    // Group changes whose context windows overlap or touch into unified diff hunks.
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut start = change_indices[0].saturating_sub(context);
    let mut end = (change_indices[0] + context + 1).min(ops.len());
    for &cidx in &change_indices[1..] {
        let c_start = cidx.saturating_sub(context);
        let c_end = (cidx + context + 1).min(ops.len());
        if c_start <= end {
            end = c_end.max(end);
        } else {
            groups.push((start, end));
            start = c_start;
            end = c_end;
        }
    }
    groups.push((start, end));

    let mut out = format!("diff --git a/{rel_path} b/{rel_path}\n--- a/{rel_path}\n+++ b/{rel_path}\n");
    for (g_start, g_end) in groups {
        let mut old_len = 0usize;
        let mut new_len = 0usize;
        let mut old_first: Option<usize> = None;
        let mut new_first: Option<usize> = None;

        for op in &ops[g_start..g_end] {
            match *op {
                DiffOp::Equal(oi, ni) => {
                    if old_first.is_none() {
                        old_first = Some(oi);
                    }
                    if new_first.is_none() {
                        new_first = Some(ni);
                    }
                    old_len += 1;
                    new_len += 1;
                }
                DiffOp::Delete(oi) => {
                    if old_first.is_none() {
                        old_first = Some(oi);
                    }
                    old_len += 1;
                }
                DiffOp::Insert(ni) => {
                    if new_first.is_none() {
                        new_first = Some(ni);
                    }
                    new_len += 1;
                }
            }
        }

        let old_start = if old_len == 0 {
            old_first.unwrap_or(0)
        } else {
            old_first.unwrap_or(0) + 1
        };
        let new_start = if new_len == 0 {
            new_first.unwrap_or(0)
        } else {
            new_first.unwrap_or(0) + 1
        };

        out.push_str(&format!("@@ -{old_start},{old_len} +{new_start},{new_len} @@\n"));
        for op in &ops[g_start..g_end] {
            match *op {
                DiffOp::Equal(oi, _) => {
                    out.push(' ');
                    out.push_str(old_lines[oi]);
                    out.push('\n');
                }
                DiffOp::Delete(oi) => {
                    out.push('-');
                    out.push_str(old_lines[oi]);
                    out.push('\n');
                }
                DiffOp::Insert(ni) => {
                    out.push('+');
                    out.push_str(new_lines[ni]);
                    out.push('\n');
                }
            }
        }
    }

    out
}

fn single_hunk_unified_diff(rel_path: &str, old_lines: &[&str], new_lines: &[&str]) -> String {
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

    fn init_git_dir(dir: &Path) {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["init", "-b", "main"])
            .output()
            .unwrap();
    }

    #[test]
    fn multi_hunk_diff_splits_distant_edits() {
        let tmp = tempfile::tempdir().unwrap();
        init_git_dir(tmp.path());

        let mut old_lines: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
        let old = format!("{}\n", old_lines.join("\n"));
        old_lines[1] = "line 2 UPDATED".into();
        old_lines[18] = "line 19 UPDATED".into();
        let new = format!("{}\n", old_lines.join("\n"));

        fs::write(tmp.path().join("doc.txt"), &old).unwrap();
        let diff = simple_unified_diff("doc.txt", &old, &new);
        let hunks = parse_unified_diff_hunks(&diff);
        assert_eq!(hunks.len(), 2, "expected 2 hunks, got:\n{diff}");
        assert_eq!(hunks[0].file_path, "doc.txt");
        assert_eq!(hunks[0].additions, 1);
        assert_eq!(hunks[0].deletions, 1);
        assert_eq!(hunks[1].additions, 1);
        assert_eq!(hunks[1].deletions, 1);

        apply_patch(tmp.path(), &json!({ "patch": diff })).expect("multi-hunk patch must apply");
        let after = fs::read_to_string(tmp.path().join("doc.txt")).unwrap();
        assert_eq!(after, new);
    }

    #[test]
    fn parse_and_filter_unified_diff_hunks_applies_selected_subset() {
        let tmp = tempfile::tempdir().unwrap();
        init_git_dir(tmp.path());

        let old_lines: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
        let old = format!("{}\n", old_lines.join("\n"));
        let mut new_lines = old_lines.clone();
        new_lines[1] = "line 2 CHANGED".into();
        new_lines[18] = "line 19 CHANGED".into();
        let new = format!("{}\n", new_lines.join("\n"));

        fs::write(tmp.path().join("doc.txt"), &old).unwrap();
        let diff = simple_unified_diff("doc.txt", &old, &new);

        assert!(matches!(
            filter_unified_diff_hunks(&diff, &[]),
            Err(PatchError::InvalidArgs(_))
        ));

        let only_second = filter_unified_diff_hunks(&diff, &[1]).expect("filter hunk 1");
        assert_eq!(parse_unified_diff_hunks(&only_second).len(), 1);
        apply_patch(tmp.path(), &json!({ "patch": only_second })).expect("apply selected hunk");

        let after = fs::read_to_string(tmp.path().join("doc.txt")).unwrap();
        assert!(after.contains("line 2\n"));
        assert!(!after.contains("line 2 CHANGED"));
        assert!(after.contains("line 19 CHANGED\n"));
    }
}
