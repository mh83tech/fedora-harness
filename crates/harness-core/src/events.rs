use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{AppConfig, ExecutionBackend};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    ReadOnly,
    #[default]
    RequireApproval,
    AutoApprove,
}

impl ApprovalMode {
    pub const ALL: [ApprovalMode; 3] = [
        ApprovalMode::ReadOnly,
        ApprovalMode::RequireApproval,
        ApprovalMode::AutoApprove,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            ApprovalMode::ReadOnly => "Read-Only",
            ApprovalMode::RequireApproval => "Require Approval",
            ApprovalMode::AutoApprove => "Auto-Approve",
        }
    }

    pub fn index(self) -> u32 {
        match self {
            ApprovalMode::ReadOnly => 0,
            ApprovalMode::RequireApproval => 1,
            ApprovalMode::AutoApprove => 2,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            0 => ApprovalMode::ReadOnly,
            2 => ApprovalMode::AutoApprove,
            _ => ApprovalMode::RequireApproval,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSummary {
    pub id: String,
    pub name: String,
    pub root_path: PathBuf,
    pub backend: ExecutionBackend,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub id: String,
    pub repo_id: String,
    pub title: String,
    pub branch_name: String,
    pub worktree_path: PathBuf,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub task_id: String,
    pub role: MessageRole,
    pub content: String,
    #[serde(default)]
    pub reasoning_content: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ChangedFile {
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
    pub is_untracked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiffSummary {
    pub unified_diff: String,
    pub files: Vec<ChangedFile>,
    pub total_additions: usize,
    pub total_deletions: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub call_id: String,
    pub task_id: String,
    pub tool_name: String,
    pub arguments: Value,
    pub summary: String,
    pub preview_diff: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallOutcome {
    pub call_id: String,
    pub task_id: String,
    pub tool_name: String,
    pub approved: bool,
    pub success: bool,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub call_id: String,
    pub task_id: String,
    pub tool_name: String,
    pub arguments_json: String,
    pub summary: String,
    pub status: String,
    pub output: Option<String>,
    pub preview_diff: Option<String>,
    pub created_at: String,
}

/// Typed event stream pushed from `harness-core` to `harness-ui`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HarnessEvent {
    StateSnapshot {
        config: AppConfig,
        approval_mode: ApprovalMode,
        repos: Vec<RepoSummary>,
        tasks: Vec<TaskSummary>,
    },
    WorktreeReady {
        task: TaskSummary,
    },
    WorktreeCommitted {
        task_id: String,
        commit_hash: String,
        message: String,
    },
    FileReverted {
        task_id: String,
        path: String,
    },
    ThreadLoaded {
        task: TaskSummary,
        backend: ExecutionBackend,
        messages: Vec<ChatMessage>,
        tool_calls: Vec<ToolCallRecord>,
        diff: DiffSummary,
    },
    ReasoningDelta {
        task_id: String,
        message_id: String,
        delta: String,
    },
    TextDelta {
        task_id: String,
        message_id: String,
        delta: String,
    },
    ToolCallRequested {
        request: ToolCallRequest,
    },
    ToolCallResult {
        outcome: ToolCallOutcome,
    },
    DiffUpdated {
        task_id: String,
        diff: DiffSummary,
    },
    ConnectionTestResult {
        ok: bool,
        message: String,
        latency_ms: u64,
        model_count: Option<usize>,
    },
    TaskCompleted {
        task_id: String,
    },
    Error {
        context: String,
        message: String,
    },
}

/// Commands dispatched from `harness-ui` to `harness-core`.
#[derive(Debug, Clone)]
pub enum UiCommand {
    LoadInitialState,
    OpenRepo {
        path: PathBuf,
    },
    CreateTask {
        repo_id: String,
        title: String,
        base_ref: Option<String>,
    },
    SelectTask {
        task_id: String,
    },
    RemoveTaskWorktree {
        task_id: String,
    },
    CommitWorktree {
        task_id: String,
        message: String,
    },
    RevertFile {
        task_id: String,
        path: String,
    },
    SendPrompt {
        task_id: String,
        content: String,
        api_key: Option<String>,
    },
    CancelTask {
        task_id: String,
    },
    ResolveToolCall {
        call_id: String,
        approved: bool,
    },
    SetApprovalMode {
        mode: ApprovalMode,
    },
    UpdateConfig {
        config: AppConfig,
    },
    SetRepoBackend {
        repo_id: String,
        backend: ExecutionBackend,
    },
    RefreshDiff {
        task_id: String,
    },
    TestConnection {
        config: AppConfig,
        api_key: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn harness_event_json_round_trip() {
        let events = vec![
            HarnessEvent::ReasoningDelta {
                task_id: "t1".into(),
                message_id: "m1".into(),
                delta: "Inspecting worktree...".into(),
            },
            HarnessEvent::TextDelta {
                task_id: "t1".into(),
                message_id: "m1".into(),
                delta: "Hello from Fedora Harness".into(),
            },
            HarnessEvent::ToolCallRequested {
                request: ToolCallRequest {
                    call_id: "c1".into(),
                    task_id: "t1".into(),
                    tool_name: "apply_patch".into(),
                    arguments: json!({"path": "README.md", "content": "hi"}),
                    summary: "Update README.md".into(),
                    preview_diff: Some("--- a/README.md\n+++ b/README.md\n+hi\n".into()),
                },
            },
            HarnessEvent::ToolCallResult {
                outcome: ToolCallOutcome {
                    call_id: "c1".into(),
                    task_id: "t1".into(),
                    tool_name: "apply_patch".into(),
                    approved: true,
                    success: true,
                    output: "Applied patch".into(),
                },
            },
            HarnessEvent::DiffUpdated {
                task_id: "t1".into(),
                diff: DiffSummary {
                    unified_diff: "diff --git a/a b/a\n".into(),
                    files: vec![ChangedFile {
                        path: "a".into(),
                        additions: 1,
                        deletions: 0,
                        is_untracked: false,
                    }],
                    total_additions: 1,
                    total_deletions: 0,
                },
            },
            HarnessEvent::WorktreeCommitted {
                task_id: "t1".into(),
                commit_hash: "abc1234".into(),
                message: "feat: update".into(),
            },
            HarnessEvent::FileReverted {
                task_id: "t1".into(),
                path: "src/main.rs".into(),
            },
            HarnessEvent::ConnectionTestResult {
                ok: true,
                message: "Connected".into(),
                latency_ms: 42,
                model_count: Some(12),
            },
            HarnessEvent::TaskCompleted {
                task_id: "t1".into(),
            },
            HarnessEvent::Error {
                context: "llm".into(),
                message: "timeout".into(),
            },
        ];

        for ev in events {
            let encoded = serde_json::to_string(&ev).expect("serialize");
            let decoded: HarnessEvent = serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded, ev);
        }
    }
}
