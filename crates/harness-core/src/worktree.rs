use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;

use crate::config::AppConfig;

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("path is not inside a Git repository: {0}")]
    NotAGitRepo(PathBuf),
    #[error("git command failed ({args}): {stderr}")]
    GitFailed { args: String, stderr: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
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
        let mut combined = run_git(worktree_path, &["diff", "HEAD"])?;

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
        fs::write(wt.worktree_path.join("NEW_FILE.md"), "hello\n").unwrap();

        // Main checkout must remain untouched.
        let main_readme = fs::read_to_string(root.join("README.md")).unwrap();
        assert_eq!(main_readme, "# Sample\nInitial line\n");
        assert!(!root.join("NEW_FILE.md").exists());

        let diff = mgr.diff_unified(&wt.worktree_path).expect("diff unified");
        assert!(diff.contains("-Initial line"));
        assert!(diff.contains("+Updated in worktree"));
        assert!(diff.contains("NEW_FILE.md"));
        assert!(diff.contains("+hello"));

        mgr.remove_worktree(&root, &wt.worktree_path, true)
            .expect("remove worktree");
        assert!(!wt.worktree_path.exists());
        assert_eq!(mgr.list_worktrees(&root).unwrap().len(), 1);
    }
}
