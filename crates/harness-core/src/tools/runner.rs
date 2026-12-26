use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use thiserror::Error;
use tokio::process::Command;

use crate::config::ExecutionBackend;

#[derive(Debug, Error)]
pub enum RunnerError {
    #[error("command execution failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("command timed out after {0}s")]
    TimedOut(u64),
    #[error("podman runner failed to launch (is podman installed and rootless subuid configured?): {0}")]
    PodmanUnavailable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    pub fn format_for_tool(&self) -> String {
        let mut out = format!("exit_code: {}\n", self.exit_code);
        if !self.stdout.is_empty() {
            out.push_str("--- stdout ---\n");
            out.push_str(&self.stdout);
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        if !self.stderr.is_empty() {
            out.push_str("--- stderr ---\n");
            out.push_str(&self.stderr);
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    }
}

#[async_trait]
pub trait CommandRunner: Send + Sync {
    async fn run(
        &self,
        worktree: &Path,
        command: &str,
        timeout_secs: u64,
    ) -> Result<CommandOutput, RunnerError>;
}

pub struct HostRunner;

#[async_trait]
impl CommandRunner for HostRunner {
    async fn run(
        &self,
        worktree: &Path,
        command: &str,
        timeout_secs: u64,
    ) -> Result<CommandOutput, RunnerError> {
        let effective = timeout_secs.clamp(1, 3600);
        let mut cmd = Command::new("sh");
        cmd.arg("-lc")
            .arg(command)
            .current_dir(worktree)
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(effective), cmd.output())
            .await
            .map_err(|_| RunnerError::TimedOut(effective))??;
        Ok(CommandOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        })
    }
}

pub struct PodmanRunner {
    pub image: String,
}

/// Pure helper so unit tests can validate rootless Podman SELinux mount flags
/// without requiring nested container privileges.
pub fn build_podman_args(worktree: &Path, image: &str, command: &str) -> Vec<String> {
    let mount = format!("{}:/workspace:Z", worktree.to_string_lossy());
    vec![
        "run".to_string(),
        "--rm".to_string(),
        "-v".to_string(),
        mount,
        "-w".to_string(),
        "/workspace".to_string(),
        image.to_string(),
        "sh".to_string(),
        "-lc".to_string(),
        command.to_string(),
    ]
}

#[async_trait]
impl CommandRunner for PodmanRunner {
    async fn run(
        &self,
        worktree: &Path,
        command: &str,
        timeout_secs: u64,
    ) -> Result<CommandOutput, RunnerError> {
        let effective = timeout_secs.clamp(1, 3600);
        let args = build_podman_args(worktree, &self.image, command);
        let mut cmd = Command::new("podman");
        cmd.args(&args).kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(effective), cmd.output())
            .await
            .map_err(|_| RunnerError::TimedOut(effective))?
            .map_err(|e| RunnerError::PodmanUnavailable(e.to_string()))?;
        Ok(CommandOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        })
    }
}

pub fn runner_for_backend(backend: &ExecutionBackend) -> Box<dyn CommandRunner> {
    match backend {
        ExecutionBackend::Host => Box::new(HostRunner),
        ExecutionBackend::Podman { image } => Box::new(PodmanRunner {
            image: image.clone(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn podman_args_include_rm_and_selinux_label() {
        let args = build_podman_args(
            Path::new("/home/dev/.local/share/fedora-harness/worktrees/demo"),
            "registry.fedoraproject.org/fedora:41",
            "cargo test",
        );
        assert!(args.contains(&"--rm".to_string()));
        assert!(args.contains(
            &"/home/dev/.local/share/fedora-harness/worktrees/demo:/workspace:Z".to_string()
        ));
        assert!(args.contains(&"/workspace".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("cargo test"));
    }

    #[tokio::test]
    async fn host_runner_executes_in_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let runner = HostRunner;
        let out = runner.run(tmp.path(), "printf 'fedora-ok'", 15).await.unwrap();
        assert_eq!(out.exit_code, 0);
        assert_eq!(out.stdout, "fedora-ok");
    }

    #[tokio::test]
    async fn host_runner_enforces_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let runner = HostRunner;
        let err = runner.run(tmp.path(), "sleep 5", 1).await.unwrap_err();
        assert!(matches!(err, RunnerError::TimedOut(1)));
    }
}
