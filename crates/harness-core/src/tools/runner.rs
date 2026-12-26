use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::config::ExecutionBackend;

pub const MAX_TOOL_OUTPUT_BYTES: usize = 256 * 1024;
const STREAM_CHUNK_BYTES: usize = 4096;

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
        output_tx: Option<mpsc::UnboundedSender<String>>,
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
        output_tx: Option<mpsc::UnboundedSender<String>>,
    ) -> Result<CommandOutput, RunnerError> {
        let mut cmd = Command::new("sh");
        cmd.arg("-lc").arg(command).current_dir(worktree);
        spawn_and_stream(cmd, timeout_secs, output_tx, false).await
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
        output_tx: Option<mpsc::UnboundedSender<String>>,
    ) -> Result<CommandOutput, RunnerError> {
        let args = build_podman_args(worktree, &self.image, command);
        let mut cmd = Command::new("podman");
        cmd.args(&args);
        spawn_and_stream(cmd, timeout_secs, output_tx, true).await
    }
}

async fn spawn_and_stream(
    mut cmd: Command,
    timeout_secs: u64,
    output_tx: Option<mpsc::UnboundedSender<String>>,
    is_podman: bool,
) -> Result<CommandOutput, RunnerError> {
    let effective = timeout_secs.clamp(1, 3600);
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|e| {
        if is_podman {
            RunnerError::PodmanUnavailable(e.to_string())
        } else {
            RunnerError::Io(e)
        }
    })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_tx = output_tx.clone();
    let err_tx = output_tx;

    let work = async {
        let stdout_task = async move {
            match stdout_pipe {
                Some(pipe) => drain_pipe(pipe, out_tx).await,
                None => String::new(),
            }
        };
        let stderr_task = async move {
            match stderr_pipe {
                Some(pipe) => drain_pipe(pipe, err_tx).await,
                None => String::new(),
            }
        };
        let (stdout, stderr, status) = tokio::join!(stdout_task, stderr_task, child.wait());
        let exit_code = status?.code().unwrap_or(-1);
        Ok::<CommandOutput, std::io::Error>(CommandOutput {
            exit_code,
            stdout,
            stderr,
        })
    };

    tokio::time::timeout(Duration::from_secs(effective), work)
        .await
        .map_err(|_| RunnerError::TimedOut(effective))?
        .map_err(RunnerError::Io)
}

async fn drain_pipe<R: AsyncRead + Unpin>(
    mut reader: R,
    tx: Option<mpsc::UnboundedSender<String>>,
) -> String {
    let mut buf = [0u8; STREAM_CHUNK_BYTES];
    let mut collected = String::new();
    let mut truncated = false;

    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let chunk = String::from_utf8_lossy(&buf[..n]).to_string();
                if let Some(ref sender) = tx {
                    let _ = sender.send(chunk.clone());
                }
                if !truncated {
                    if collected.len() + chunk.len() > MAX_TOOL_OUTPUT_BYTES {
                        let remaining = MAX_TOOL_OUTPUT_BYTES.saturating_sub(collected.len());
                        let mut end = remaining.min(chunk.len());
                        while end > 0 && !chunk.is_char_boundary(end) {
                            end -= 1;
                        }
                        collected.push_str(&chunk[..end]);
                        collected.push_str("\n...[output truncated at 256 KiB]");
                        truncated = true;
                    } else {
                        collected.push_str(&chunk);
                    }
                }
            }
        }
    }

    collected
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
        let out = runner
            .run(tmp.path(), "printf 'fedora-ok'", 15, None)
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0);
        assert_eq!(out.stdout, "fedora-ok");
    }

    #[tokio::test]
    async fn host_runner_enforces_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let runner = HostRunner;
        let err = runner
            .run(tmp.path(), "sleep 5", 1, None)
            .await
            .unwrap_err();
        assert!(matches!(err, RunnerError::TimedOut(1)));
    }

    #[tokio::test]
    async fn host_runner_streams_incremental_output() {
        let tmp = tempfile::tempdir().unwrap();
        let runner = HostRunner;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let out = runner
            .run(
                tmp.path(),
                "printf 'line1\\n'; sleep 0.05; printf 'line2\\n'",
                15,
                Some(tx),
            )
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0);
        let mut streamed = String::new();
        while let Ok(chunk) = rx.try_recv() {
            streamed.push_str(&chunk);
        }
        assert!(streamed.contains("line1"));
        assert!(streamed.contains("line2"));
    }
}
