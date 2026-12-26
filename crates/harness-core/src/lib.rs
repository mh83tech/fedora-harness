pub mod config;
pub mod events;
pub mod llm;
pub mod runtime;
pub mod storage;
pub mod tools;
pub mod worktree;

pub use config::{AppConfig, ExecutionBackend, ProviderPreset};
pub use events::{
    ApprovalMode, BranchStatus, ChangedFile, ChatMessage, DiffSummary, HarnessEvent, MessageRole,
    RepoSummary, SearchHit, TaskSummary, TokenUsage, ToolCallOutcome, ToolCallRecord,
    ToolCallRequest, UiCommand,
};
pub use runtime::{HarnessEventReceiver, HarnessRuntime, UiCommandSender};
pub use storage::{format_thread_markdown, Storage};
pub use tools::patch::{filter_unified_diff_hunks, parse_unified_diff_hunks, DiffHunk};
pub use worktree::{
    extract_file_diff, GitWorktreeManager, MergeReport, PrReport, WorktreeEntry, WorktreeInfo,
};
