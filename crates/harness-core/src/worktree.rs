use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;

use crate::config::AppConfig;
use crate::events::{BranchStatus, ChangedFile, DiffSummary};

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("path is not inside a Git repository: {0}")]
    NotAGitRepo(PathBuf),
    #[error("git command failed ({args}): {stderr}")]
    GitFailed { args: String, stderr: String },
    #[error("nothing to commit in worktree")]
    NothingToCommit,
    #[error("main repository checkout has uncommitted changes; commit or stash before merging")]
    MainCheckoutDirty,
    #[error("merge conflict aborted cleanly: {0}")]
    MergeConflict(String),
    #[error("task branch has no commits ahead of base branch; commit worktree changes first")]
    NoCommitsAhead,
    #[error("GitHub CLI (gh) error: {0}")]
    GhCliError(String),
    #[error("invalid path inside worktree: {0}")]
    InvalidPath(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeReport {
    pub target_branch: String,
    pub merged_branch: String,
    pub commit_sha: String,
    pub fast_forward: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrReport {
    pub url: String,
    pub branch: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeInfo {
    pub branch_name: String,
    pub worktree_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GitWorktreeManager {
    base_dir: PathBuf,
}

impl GitWorktreeManager {
    pub fn new(base_dir: PathBuf) -> Self {
        Self { base_dir }
    }

    pub fn default_xdg() -> Self {
        let base_dir = AppConfig::data_dir()
            .map(|d| d.join("worktrees"))
            .unwrap_or_else(|_| std::env::temp_dir().join("fedora-harness-worktrees"));
        Self { base_dir }
    }

    pub fn ensure_git_repo(path: &Path) -> Result<PathBuf, WorktreeError> {
        let output = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["rev-parse", "--show-toplevel"])
            .output()?;
        if !output.status.success() {
            return Err(WorktreeError::NotAGitRepo(path.to_path_buf()));
        }
        let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok(PathBuf::from(root))
    }

    pub fn add_worktree(
        &self,
        repo_path: &Path,
        repo_id: &str,
        task_slug: &str,
        base_ref: Option<&str>,
    ) -> Result<WorktreeInfo, WorktreeError> {
        let slug = sanitize_slug(task_slug);
        let short_id = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let branch_name = format!("harness/{slug}-{short_id}");
        let worktree_dir = self
            .base_dir
            .join(sanitize_slug(repo_id))
            .join(format!("{slug}-{short_id}"));

        if let Some(parent) = worktree_dir.parent() {
            fs::create_dir_all(parent)?;
        }

        let start_point = base_ref.unwrap_or("HEAD");
        let worktree_str = worktree_dir.to_string_lossy().to_string();
        let args = [
            "worktree",
            "add",
            "-b",
            branch_name.as_str(),
            worktree_str.as_str(),
            start_point,
        ];
        run_git(repo_path, &args)?;

        Ok(WorktreeInfo {
            branch_name,
            worktree_path: worktree_dir,
        })
    }

    pub fn list_worktrees(&self, repo_path: &Path) -> Result<Vec<WorktreeEntry>, WorktreeError> {
        let stdout = run_git(repo_path, &["worktree", "list", "--porcelain"])?;
        Ok(parse_porcelain_worktrees(&stdout))
    }

    pub fn remove_worktree(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
        force: bool,
    ) -> Result<(), WorktreeError> {
        let wt_str = worktree_path.to_string_lossy().to_string();
        if force {
            run_git(repo_path, &["worktree", "remove", "--force", &wt_str])?;
        } else {
            run_git(repo_path, &["worktree", "remove", &wt_str])?;
        }
        let _ = run_git(repo_path, &["worktree", "prune"]);
        Ok(())
    }

    /// Returns unified diff against HEAD plus formatted new-file hunks for untracked files.
    pub fn diff_unified(&self, worktree_path: &Path) -> Result<String, WorktreeError> {
        Ok(self.diff_summary(worktree_path)?.unified_diff)
    }

    /// Computes unified diff plus per-file addition/deletion counts including untracked files.
    pub fn diff_summary(&self, worktree_path: &Path) -> Result<DiffSummary, WorktreeError> {
        let mut combined = run_git(worktree_path, &["diff", "HEAD"])?;
        let numstat = run_git(worktree_path, &["diff", "--numstat", "HEAD"])?;

        let mut files = parse_numstat(&numstat);

        let untracked_out =
            run_git(worktree_path, &["ls-files", "--others", "--exclude-standard"])?;
        for rel in untracked_out.lines().filter(|l| !l.trim().is_empty()) {
            let full = worktree_path.join(rel);
            if full.is_file() {
                if let Ok(content) = fs::read_to_string(&full) {
                    if !combined.is_empty() && !combined.ends_with('\n') {
                        combined.push('\n');
                    }
                    let lines = content.lines().count();
                    combined.push_str(&format_new_file_diff(rel, &content));
                    files.push(ChangedFile {
                        path: rel.to_string(),
                        additions: lines,
                        deletions: 0,
                        is_untracked: true,
                    });
                }
            }
        }

        let total_additions = files.iter().map(|f| f.additions).sum();
        let total_deletions = files.iter().map(|f| f.deletions).sum();

        Ok(DiffSummary {
            unified_diff: combined,
            files,
            total_additions,
            total_deletions,
            branch_status: BranchStatus::default(),
        })
    }

    /// Computes diff summary enriched with branch commit status relative to the main checkout HEAD.
    pub fn diff_summary_for_repo(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
    ) -> Result<DiffSummary, WorktreeError> {
        let mut summary = self.diff_summary(worktree_path)?;
        summary.branch_status = self.branch_status(repo_path, worktree_path);
        Ok(summary)
    }

    /// Counts commits on the isolated task branch ahead of the main checkout HEAD.
    pub fn branch_status(&self, repo_path: &Path, worktree_path: &Path) -> BranchStatus {
        let head_short_sha = run_git(worktree_path, &["rev-parse", "--short", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let ahead_commits = run_git(repo_path, &["rev-parse", "HEAD"])
            .ok()
            .and_then(|base| {
                let range = format!("{}..HEAD", base.trim());
                run_git(worktree_path, &["rev-list", "--count", &range]).ok()
            })
            .and_then(|cnt| cnt.trim().parse::<usize>().ok())
            .unwrap_or(0);

        BranchStatus {
            ahead_commits,
            head_short_sha,
        }
    }

    /// Exports a unified diff covering all commits ahead of the main checkout merge-base
    /// plus any uncommitted tracked and untracked changes in the worktree.
    pub fn export_branch_patch(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
    ) -> Result<String, WorktreeError> {
        let base_ref = run_git(repo_path, &["rev-parse", "HEAD"])
            .ok()
            .and_then(|main_sha| {
                run_git(worktree_path, &["merge-base", main_sha.trim(), "HEAD"]).ok()
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HEAD".to_string());

        let mut combined = run_git(worktree_path, &["diff", &base_ref])?;
        let untracked_out =
            run_git(worktree_path, &["ls-files", "--others", "--exclude-standard"])?;
        for rel in untracked_out.lines().filter(|l| !l.trim().is_empty()) {
            let full = worktree_path.join(rel);
            if full.is_file() {
                if let Ok(content) = fs::read_to_string(&full) {
                    if !combined.is_empty() && !combined.ends_with('\n') {
                        combined.push('\n');
                    }
                    combined.push_str(&format_new_file_diff(rel, &content));
                }
            }
        }
        Ok(combined)
    }

    /// Stages and commits all changes inside the isolated task worktree, returning the short SHA.
    pub fn commit_all(&self, worktree_path: &Path, message: &str) -> Result<String, WorktreeError> {
        let msg = message.trim();
        let msg = if msg.is_empty() {
            "chore: apply Fedora Harness task changes"
        } else {
            msg
        };
        let status = run_git(worktree_path, &["status", "--porcelain"])?;
        if status.trim().is_empty() {
            return Err(WorktreeError::NothingToCommit);
        }
        run_git(worktree_path, &["add", "-A"])?;
        run_git(worktree_path, &["commit", "-m", msg])?;
        let sha = run_git(worktree_path, &["rev-parse", "--short", "HEAD"])?;
        Ok(sha.trim().to_string())
    }

    /// Reverts a single modified or untracked file strictly inside the isolated worktree.
    pub fn revert_file(
        &self,
        worktree_path: &Path,
        rel_path: &str,
    ) -> Result<String, WorktreeError> {
        let safe_target = crate::tools::patch::resolve_safe_path(worktree_path, rel_path)
            .map_err(|e| WorktreeError::InvalidPath(e.to_string()))?;

        let tracked = Command::new("git")
            .arg("-C")
            .arg(worktree_path)
            .args(["ls-files", "--error-unmatch", "--", rel_path])
            .output()?;

        if tracked.status.success() {
            let _ = run_git(worktree_path, &["reset", "HEAD", "--", rel_path]);
            run_git(worktree_path, &["checkout", "HEAD", "--", rel_path])?;
            Ok(format!("Reverted tracked file {rel_path}"))
        } else if safe_target.exists() {
            fs::remove_file(&safe_target)?;
            Ok(format!("Removed untracked file {rel_path}"))
        } else {
            Ok(format!("Nothing to revert for {rel_path}"))
        }
    }

    /// Merges the isolated task branch into the main repository checkout's current branch.
    /// Rejects dirty main checkouts and branches with zero commits ahead; aborts cleanly on conflicts.
    pub fn merge_to_base(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
        branch_name: &str,
    ) -> Result<MergeReport, WorktreeError> {
        if self.branch_status(repo_path, worktree_path).ahead_commits == 0 {
            return Err(WorktreeError::NoCommitsAhead);
        }

        let main_status = run_git(repo_path, &["status", "--porcelain"])?;
        if !main_status.trim().is_empty() {
            return Err(WorktreeError::MainCheckoutDirty);
        }

        let target_branch = run_git(repo_path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HEAD".to_string());

        let fast_forward = Command::new("git")
            .arg("-C")
            .arg(repo_path)
            .args(["merge-base", "--is-ancestor", "HEAD", branch_name])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        let merge_output = Command::new("git")
            .arg("-C")
            .arg(repo_path)
            .args(["merge", "--no-edit", branch_name])
            .output()?;
        if !merge_output.status.success() {
            let stderr = String::from_utf8_lossy(&merge_output.stderr)
                .trim()
                .to_string();
            let stdout = String::from_utf8_lossy(&merge_output.stdout)
                .trim()
                .to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            let _ = run_git(repo_path, &["merge", "--abort"]);
            return Err(WorktreeError::MergeConflict(detail));
        }

        let commit_sha = run_git(repo_path, &["rev-parse", "--short", "HEAD"])?
            .trim()
            .to_string();

        Ok(MergeReport {
            target_branch,
            merged_branch: branch_name.to_string(),
            commit_sha,
            fast_forward,
        })
    }

    /// Pushes the isolated task branch to `origin` and opens a GitHub pull request via `gh`.
    pub fn create_github_pr(
        &self,
        worktree_path: &Path,
        branch_name: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<PrReport, WorktreeError> {
        run_git(worktree_path, &["push", "-u", "origin", branch_name])?;

        let clean_title = if title.trim().is_empty() {
            branch_name.to_string()
        } else {
            title.trim().to_string()
        };

        let mut cmd = Command::new("gh");
        cmd.current_dir(worktree_path).args([
            "pr",
            "create",
            "--head",
            branch_name,
            "--title",
            &clean_title,
            "--body",
            body,
        ]);
        if draft {
            cmd.arg("--draft");
        }

        let output = cmd.output().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                WorktreeError::GhCliError(
                    "gh CLI not found. Install on Fedora with: sudo dnf install gh".into(),
                )
            } else {
                WorktreeError::Io(e)
            }
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(WorktreeError::GhCliError(stderr));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let url = stdout
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .to_string();

        Ok(PrReport {
            url,
            branch: branch_name.to_string(),
            title: clean_title,
        })
    }
}

/// Extracts a single file's section from a combined unified diff string.
pub fn extract_file_diff(unified_diff: &str, target_path: &str) -> String {
    let target = target_path.trim().trim_start_matches("./");
    let mut sections: Vec<&str> = Vec::new();
    let mut start = 0usize;

    for (idx, _) in unified_diff.match_indices("diff --git ") {
        if idx > start {
            sections.push(&unified_diff[start..idx]);
        }
        start = idx;
    }
    if start < unified_diff.len() {
        sections.push(&unified_diff[start..]);
    }

    let expected_a = format!("a/{target}");
    let expected_b = format!("b/{target}");
    for sec in sections {
        let first_line = sec.lines().next().unwrap_or("");
        if let Some(rest) = first_line.strip_prefix("diff --git ") {
            let mut parts = rest.split_whitespace();
            let a = parts.next().unwrap_or("");
            let b = parts.next().unwrap_or("");
            if a == expected_a || b == expected_b {
                return sec.to_string();
            }
        }
    }
    String::new()
}

pub fn format_new_file_diff(rel_path: &str, content: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let count = lines.len();
    let mut out = format!(
        "diff --git a/{rel_path} b/{rel_path}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel_path}\n@@ -0,0 +1,{count} @@\n"
    );
    for line in lines {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Builds a `DiffSummary` from a raw unified diff preview string (e.g. before a patch is applied).
pub fn diff_summary_from_preview(unified_diff: &str) -> DiffSummary {
    let mut files: Vec<ChangedFile> = Vec::new();
    let mut current: Option<ChangedFile> = None;

    for line in unified_diff.lines() {
        if let Some(rest) = line.strip_prefix("+++ ") {
            if let Some(prev) = current.take() {
                files.push(prev);
            }
            let cleaned = rest.trim().strip_prefix("b/").unwrap_or(rest.trim());
            if cleaned != "/dev/null" {
                current = Some(ChangedFile {
                    path: cleaned.to_string(),
                    additions: 0,
                    deletions: 0,
                    is_untracked: false,
                });
            }
        } else if line.starts_with('+') && !line.starts_with("+++") {
            if let Some(f) = current.as_mut() {
                f.additions += 1;
            }
        } else if line.starts_with('-') && !line.starts_with("---") {
            if let Some(f) = current.as_mut() {
                f.deletions += 1;
            }
        }
    }
    if let Some(last) = current {
        files.push(last);
    }

    let total_additions = files.iter().map(|f| f.additions).sum();
    let total_deletions = files.iter().map(|f| f.deletions).sum();

    DiffSummary {
        unified_diff: unified_diff.to_string(),
        files,
        total_additions,
        total_deletions,
        branch_status: BranchStatus::default(),
    }
}

fn parse_numstat(stdout: &str) -> Vec<ChangedFile> {
    let mut out = Vec::new();
    for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts = line.splitn(3, '\t');
        let (Some(add_s), Some(del_s), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let additions = add_s.parse::<usize>().unwrap_or(0);
        let deletions = del_s.parse::<usize>().unwrap_or(0);
        out.push(ChangedFile {
            path: path.to_string(),
            additions,
            deletions,
            is_untracked: false,
        });
    }
    out
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let output = Command::new("git").arg("-C").arg(cwd).args(args).output()?;
    if !output.status.success() {
        return Err(WorktreeError::GitFailed {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn parse_porcelain_worktrees(stdout: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut current_path: Option<PathBuf> = None;
    let mut current_head: Option<String> = None;
    let mut current_branch: Option<String> = None;

    for line in stdout.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            if let Some(path) = current_path.take() {
                entries.push(WorktreeEntry {
                    path,
                    head: current_head.take(),
                    branch: current_branch.take(),
                });
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("worktree ") {
            current_path = Some(PathBuf::from(rest.trim()));
        } else if let Some(rest) = line.strip_prefix("HEAD ") {
            current_head = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("branch ") {
            current_branch = Some(rest.trim().to_string());
        }
    }

    entries
}

pub fn sanitize_slug(input: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "task".to_string()
    } else if trimmed.len() > 36 {
        trimmed[..36].trim_matches('-').to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_sample_repo(dir: &Path) {
        run_git(dir, &["init", "-b", "main"]).unwrap();
        run_git(dir, &["config", "user.email", "test@fedoraproject.org"]).unwrap();
        run_git(dir, &["config", "user.name", "Fedora Tester"]).unwrap();
        fs::write(dir.join("README.md"), "# Sample\nInitial line\n").unwrap();
        run_git(dir, &["add", "."]).unwrap();
        run_git(dir, &["commit", "-m", "initial"]).unwrap();
    }

    #[test]
    fn worktree_lifecycle_isolates_main_checkout() {
        let repo_tmp = tempfile::tempdir().unwrap();
        let wt_tmp = tempfile::tempdir().unwrap();
        init_sample_repo(repo_tmp.path());

        let mgr = GitWorktreeManager::new(wt_tmp.path().to_path_buf());
        let root = GitWorktreeManager::ensure_git_repo(repo_tmp.path()).unwrap();
        assert!(root.ends_with(repo_tmp.path().file_name().unwrap()));

        let wt = mgr
            .add_worktree(&root, "repo-1", "Refactor Parser!", None)
            .expect("add worktree");
        assert!(wt.branch_name.starts_with("harness/refactor-parser-"));
        assert!(wt.worktree_path.exists());

        let list = mgr.list_worktrees(&root).expect("list worktrees");
        assert_eq!(list.len(), 2);

        // Mutate tracked and untracked files ONLY in the worktree.
        fs::write(
            wt.worktree_path.join("README.md"),
            "# Sample\nUpdated in worktree\n",
        )
        .unwrap();
        fs::write(wt.worktree_path.join("NEW_FILE.md"), "hello\nworld\n").unwrap();

        // Main checkout must remain untouched.
        let main_readme = fs::read_to_string(root.join("README.md")).unwrap();
        assert_eq!(main_readme, "# Sample\nInitial line\n");
        assert!(!root.join("NEW_FILE.md").exists());

        let summary = mgr.diff_summary(&wt.worktree_path).expect("diff summary");
        assert!(summary.unified_diff.contains("-Initial line"));
        assert!(summary.unified_diff.contains("+Updated in worktree"));
        assert_eq!(summary.files.len(), 2);
        assert_eq!(summary.total_additions, 3);
        assert_eq!(summary.total_deletions, 1);

        // Commit inside isolated worktree; main branch stays clean and unchanged.
        let sha = mgr
            .commit_all(&wt.worktree_path, "feat: update readme and add notes")
            .expect("commit worktree");
        assert!(!sha.is_empty());
        let after = mgr.diff_summary(&wt.worktree_path).expect("clean diff");
        assert!(after.unified_diff.trim().is_empty());
        assert!(after.files.is_empty());
        assert!(matches!(
            mgr.commit_all(&wt.worktree_path, "empty"),
            Err(WorktreeError::NothingToCommit)
        ));

        mgr.remove_worktree(&root, &wt.worktree_path, true)
            .expect("remove worktree");
        assert!(!wt.worktree_path.exists());
        assert_eq!(mgr.list_worktrees(&root).unwrap().len(), 1);
    }

    #[test]
    fn diff_summary_from_preview_counts_lines() {
        let preview = "diff --git a/foo.rs b/foo.rs\n--- a/foo.rs\n+++ b/foo.rs\n@@ -1,2 +1,3 @@\n-old\n+new1\n+new2\n";
        let s = diff_summary_from_preview(preview);
        assert_eq!(s.files.len(), 1);
        assert_eq!(s.files[0].path, "foo.rs");
        assert_eq!(s.total_additions, 2);
        assert_eq!(s.total_deletions, 1);
    }

    #[test]
    fn revert_file_handles_tracked_untracked_and_rejects_escape() {
        let repo_tmp = tempfile::tempdir().unwrap();
        let wt_tmp = tempfile::tempdir().unwrap();
        init_sample_repo(repo_tmp.path());

        let mgr = GitWorktreeManager::new(wt_tmp.path().to_path_buf());
        let root = GitWorktreeManager::ensure_git_repo(repo_tmp.path()).unwrap();
        let wt = mgr.add_worktree(&root, "repo-rev", "revert-test", None).unwrap();

        fs::write(wt.worktree_path.join("README.md"), "dirty edit\n").unwrap();
        fs::write(wt.worktree_path.join("TEMP.txt"), "untracked\n").unwrap();

        let combined = mgr.diff_unified(&wt.worktree_path).unwrap();
        let only_readme = extract_file_diff(&combined, "README.md");
        assert!(only_readme.contains("dirty edit"));
        assert!(!only_readme.contains("TEMP.txt"));
        let only_temp = extract_file_diff(&combined, "TEMP.txt");
        assert!(only_temp.contains("+untracked"));
        assert!(!only_temp.contains("dirty edit"));

        assert!(matches!(
            mgr.revert_file(&wt.worktree_path, "../escape.txt"),
            Err(WorktreeError::InvalidPath(_))
        ));

        mgr.revert_file(&wt.worktree_path, "README.md").unwrap();
        assert_eq!(
            fs::read_to_string(wt.worktree_path.join("README.md")).unwrap(),
            "# Sample\nInitial line\n"
        );

        mgr.revert_file(&wt.worktree_path, "TEMP.txt").unwrap();
        assert!(!wt.worktree_path.join("TEMP.txt").exists());
    }

    #[test]
    fn branch_status_and_export_branch_patch_include_committed_and_dirty() {
        let repo_tmp = tempfile::tempdir().unwrap();
        let wt_tmp = tempfile::tempdir().unwrap();
        init_sample_repo(repo_tmp.path());

        let mgr = GitWorktreeManager::new(wt_tmp.path().to_path_buf());
        let root = GitWorktreeManager::ensure_git_repo(repo_tmp.path()).unwrap();
        let wt = mgr.add_worktree(&root, "repo-exp", "export-test", None).unwrap();

        assert_eq!(mgr.branch_status(&root, &wt.worktree_path).ahead_commits, 0);

        fs::write(wt.worktree_path.join("COMMITTED.md"), "committed line\n").unwrap();
        mgr.commit_all(&wt.worktree_path, "feat: add committed doc")
            .unwrap();

        let status = mgr.branch_status(&root, &wt.worktree_path);
        assert_eq!(status.ahead_commits, 1);
        assert!(status.head_short_sha.is_some());

        fs::write(wt.worktree_path.join("DIRTY.md"), "dirty line\n").unwrap();
        let patch = mgr.export_branch_patch(&root, &wt.worktree_path).unwrap();
        assert!(patch.contains("COMMITTED.md"));
        assert!(patch.contains("+committed line"));
        assert!(patch.contains("DIRTY.md"));
        assert!(patch.contains("+dirty line"));
    }

    #[test]
    fn merge_to_base_merges_committed_branch_and_guards_dirty_and_conflicts() {
        let repo_tmp = tempfile::tempdir().unwrap();
        let wt_tmp = tempfile::tempdir().unwrap();
        init_sample_repo(repo_tmp.path());

        let mgr = GitWorktreeManager::new(wt_tmp.path().to_path_buf());
        let root = GitWorktreeManager::ensure_git_repo(repo_tmp.path()).unwrap();
        let wt = mgr
            .add_worktree(&root, "repo-merge", "merge-test", None)
            .unwrap();

        // No commits ahead -> rejected.
        assert!(matches!(
            mgr.merge_to_base(&root, &wt.worktree_path, &wt.branch_name),
            Err(WorktreeError::NoCommitsAhead)
        ));

        fs::write(wt.worktree_path.join("FEATURE.md"), "new feature\n").unwrap();
        mgr.commit_all(&wt.worktree_path, "feat: add feature doc")
            .unwrap();

        // Dirty main checkout -> rejected.
        fs::write(root.join("README.md"), "# Dirty\n").unwrap();
        assert!(matches!(
            mgr.merge_to_base(&root, &wt.worktree_path, &wt.branch_name),
            Err(WorktreeError::MainCheckoutDirty)
        ));
        run_git(&root, &["checkout", "--", "README.md"]).unwrap();

        // Clean fast-forward merge succeeds.
        let report = mgr
            .merge_to_base(&root, &wt.worktree_path, &wt.branch_name)
            .expect("fast-forward merge");
        assert_eq!(report.target_branch, "main");
        assert!(report.fast_forward);
        assert!(root.join("FEATURE.md").exists());

        // Create conflicting task branch.
        let wt_conflict = mgr
            .add_worktree(&root, "repo-merge", "conflict-test", None)
            .unwrap();
        fs::write(wt_conflict.worktree_path.join("README.md"), "branch edit\n").unwrap();
        mgr.commit_all(&wt_conflict.worktree_path, "branch readme edit")
            .unwrap();

        fs::write(root.join("README.md"), "main edit\n").unwrap();
        run_git(&root, &["add", "README.md"]).unwrap();
        run_git(&root, &["commit", "-m", "main readme edit"]).unwrap();

        assert!(matches!(
            mgr.merge_to_base(&root, &wt_conflict.worktree_path, &wt_conflict.branch_name),
            Err(WorktreeError::MergeConflict(_))
        ));
        // Main checkout must stay clean and keep its own content after abort.
        assert_eq!(
            fs::read_to_string(root.join("README.md")).unwrap(),
            "main edit\n"
        );
        assert!(run_git(&root, &["status", "--porcelain"])
            .unwrap()
            .trim()
            .is_empty());
    }
}
