use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_channel::{Receiver, Sender};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use crate::config::{AppConfig, ExecutionBackend};
use crate::events::{
    ChatMessage, DiffSummary, HarnessEvent, MessageRole, RepoSummary, TaskSummary, TokenUsage,
    ToolCallOutcome, ToolCallRecord, ToolCallRequest, UiCommand,
};
use crate::llm::{
    fetch_models, load_repo_instructions, provider_from_config, system_prompt_with_instructions,
    test_connection, LlmMessage, LlmRequest, LlmStreamEvent,
};
use crate::storage::{format_thread_markdown, Storage};
use crate::tools::approval::{ApprovalGate, GateDecision};
use crate::tools::patch::{filter_unified_diff_hunks, parse_unified_diff_hunks};
use crate::tools::{summarize_tool_call, tool_definitions, ToolExecutor};
use crate::worktree::{diff_summary_from_preview, GitWorktreeManager};

pub type UiCommandSender = Sender<UiCommand>;
pub type HarnessEventReceiver = Receiver<HarnessEvent>;

struct ApprovalResolution {
    approved: bool,
    selected_hunks: Option<Vec<usize>>,
}

struct PendingWaiter {
    task_id: String,
    tx: oneshot::Sender<ApprovalResolution>,
}

struct SharedState {
    config: AppConfig,
    storage: Storage,
    worktrees: GitWorktreeManager,
    gate: ApprovalGate,
    pending_waiters: HashMap<String, PendingWaiter>,
    active_tasks: HashMap<String, AbortHandle>,
    session_usage: HashMap<String, TokenUsage>,
    persist_config: bool,
}

/// Headless Tokio runtime controller for Fedora Harness.
///
/// The GTK4 UI communicates exclusively via `UiCommandSender` and
/// `HarnessEventReceiver` — zero blocking I/O runs on the GTK main thread.
pub struct HarnessRuntime;

impl HarnessRuntime {
    pub fn spawn() -> (UiCommandSender, HarnessEventReceiver) {
        let config = AppConfig::load_default();
        let storage = Storage::open_default().unwrap_or_else(|e| {
            tracing::warn!("falling back to in-memory SQLite storage: {e}");
            Storage::open_in_memory().expect("in-memory SQLite must succeed")
        });
        let worktrees = GitWorktreeManager::default_xdg();
        Self::spawn_with(config, storage, worktrees, true)
    }

    pub fn spawn_with(
        config: AppConfig,
        storage: Storage,
        worktrees: GitWorktreeManager,
        persist_config: bool,
    ) -> (UiCommandSender, HarnessEventReceiver) {
        let (cmd_tx, cmd_rx) = async_channel::unbounded::<UiCommand>();
        let (ev_tx, ev_rx) = async_channel::unbounded::<HarnessEvent>();

        let initial_mode = config.default_approval_mode;
        let state = Arc::new(Mutex::new(SharedState {
            config,
            storage,
            worktrees,
            gate: ApprovalGate::new(initial_mode),
            pending_waiters: HashMap::new(),
            active_tasks: HashMap::new(),
            session_usage: HashMap::new(),
            persist_config,
        }));

        std::thread::Builder::new()
            .name("harness-tokio".to_string())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .expect("failed to build Tokio runtime");
                rt.block_on(run_loop(state, cmd_rx, ev_tx));
            })
            .expect("failed to spawn harness-tokio thread");

        (cmd_tx, ev_rx)
    }
}

async fn run_loop(
    state: Arc<Mutex<SharedState>>,
    cmd_rx: Receiver<UiCommand>,
    ev_tx: Sender<HarnessEvent>,
) {
    while let Ok(cmd) = cmd_rx.recv().await {
        match cmd {
            UiCommand::LoadInitialState => {
                emit_snapshot(&state, &ev_tx).await;
            }
            UiCommand::OpenRepo { path } => {
                handle_open_repo(&state, path, &ev_tx).await;
            }
            UiCommand::RemoveRepo { repo_id } => {
                handle_remove_repo(&state, &repo_id, &ev_tx).await;
            }
            UiCommand::CreateTask {
                repo_id,
                title,
                base_ref,
            } => {
                handle_create_task(&state, repo_id, title, base_ref, &ev_tx).await;
            }
            UiCommand::RenameTask { task_id, title } => {
                handle_rename_task(&state, &task_id, &title, &ev_tx).await;
            }
            UiCommand::SelectTask { task_id } => {
                handle_select_task(&state, &task_id, &ev_tx).await;
            }
            UiCommand::ClearThread { task_id } => {
                handle_clear_thread(&state, &task_id, &ev_tx).await;
            }
            UiCommand::RemoveTaskWorktree { task_id } => {
                handle_cancel_task(&state, &task_id, &ev_tx, false).await;
                handle_remove_task(&state, &task_id, &ev_tx).await;
            }
            UiCommand::CommitWorktree { task_id, message } => {
                handle_commit_worktree(&state, &task_id, &message, &ev_tx).await;
            }
            UiCommand::MergeWorktree { task_id } => {
                handle_merge_worktree(&state, &task_id, &ev_tx).await;
            }
            UiCommand::CreatePullRequest {
                task_id,
                title,
                body,
                draft,
            } => {
                handle_create_pr(&state, &task_id, &title, &body, draft, &ev_tx).await;
            }
            UiCommand::ExportPatch { task_id } => {
                handle_export_patch(&state, &task_id, &ev_tx).await;
            }
            UiCommand::ExportThreadMarkdown { task_id } => {
                handle_export_markdown(&state, &task_id, &ev_tx).await;
            }
            UiCommand::SearchMessages { query } => {
                handle_search_messages(&state, &query, &ev_tx).await;
            }
            UiCommand::RevertFile { task_id, path } => {
                handle_revert_file(&state, &task_id, &path, &ev_tx).await;
            }
            UiCommand::SetApprovalMode { mode } => {
                if let Ok(mut s) = state.lock() {
                    s.gate.set_mode(mode);
                    s.config.default_approval_mode = mode;
                    if s.persist_config {
                        let _ = s.config.save_default();
                    }
                }
            }
            UiCommand::UpdateConfig { config } => {
                let save_err = if let Ok(mut s) = state.lock() {
                    s.gate.set_mode(config.default_approval_mode);
                    s.config = config.clone();
                    if s.persist_config {
                        s.config.save_default().err().map(|e| e.to_string())
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(msg) = save_err {
                    send_error(&ev_tx, "config", msg).await;
                }
                emit_snapshot(&state, &ev_tx).await;
            }
            UiCommand::SaveUiLayout {
                width,
                height,
                show_diff_pane,
                last_task_id,
            } => {
                if let Ok(mut s) = state.lock() {
                    if width > 400 {
                        s.config.window_width = width;
                    }
                    if height > 300 {
                        s.config.window_height = height;
                    }
                    s.config.show_diff_pane = show_diff_pane;
                    s.config.last_task_id = last_task_id;
                    if s.persist_config {
                        let _ = s.config.save_default();
                    }
                }
            }
            UiCommand::SetRepoBackend { repo_id, backend } => {
                let err = state
                    .lock()
                    .ok()
                    .and_then(|s| s.storage.update_repo_backend(&repo_id, &backend).err())
                    .map(|e| e.to_string());
                if let Some(msg) = err {
                    send_error(&ev_tx, "repo_backend", msg).await;
                }
                emit_snapshot(&state, &ev_tx).await;
            }
            UiCommand::RefreshDiff { task_id } => {
                emit_diff(&state, &task_id, &ev_tx).await;
            }
            UiCommand::ResolveToolCall {
                call_id,
                approved,
                selected_hunks,
            } => {
                handle_resolve_tool_call(&state, &call_id, approved, selected_hunks, &ev_tx).await;
            }
            UiCommand::CancelTask { task_id } => {
                handle_cancel_task(&state, &task_id, &ev_tx, true).await;
            }
            UiCommand::TestConnection { config, api_key } => {
                let tx = ev_tx.clone();
                tokio::spawn(async move {
                    let report = test_connection(&config, api_key).await;
                    let _ = tx
                        .send(HarnessEvent::ConnectionTestResult {
                            ok: report.ok,
                            message: report.message,
                            latency_ms: report.latency_ms,
                            model_count: report.model_count,
                        })
                        .await;
                });
            }
            UiCommand::FetchModels { config, api_key } => {
                let tx = ev_tx.clone();
                tokio::spawn(async move {
                    match fetch_models(&config, api_key).await {
                        Ok(models) => {
                            let _ = tx.send(HarnessEvent::ModelsLoaded { models }).await;
                        }
                        Err(e) => {
                            send_error(&tx, "fetch_models", e.to_string()).await;
                        }
                    }
                });
            }
            UiCommand::SendPrompt {
                task_id,
                content,
                api_key,
            } => {
                // Cancel any prior in-flight turn on the same task before launching a new one.
                handle_cancel_task(&state, &task_id, &ev_tx, false).await;

                let st = Arc::clone(&state);
                let tx = ev_tx.clone();
                let tid = task_id.clone();
                let handle = tokio::spawn(async move {
                    run_agent_turn(st.clone(), tid.clone(), content, api_key, tx).await;
                    if let Ok(mut s) = st.lock() {
                        s.active_tasks.remove(&tid);
                    }
                });
                if let Ok(mut s) = state.lock() {
                    s.active_tasks.insert(task_id, handle.abort_handle());
                }
            }
        }
    }
}

async fn handle_cancel_task(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    ev_tx: &Sender<HarnessEvent>,
    emit_completion: bool,
) {
    let (abort_handle, cancelled_call_ids) = {
        let mut s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let abort = s.active_tasks.remove(task_id);
        let to_remove: Vec<String> = s
            .pending_waiters
            .iter()
            .filter(|(_, w)| w.task_id == task_id)
            .map(|(k, _)| k.clone())
            .collect();
        for cid in &to_remove {
            if let Some(waiter) = s.pending_waiters.remove(cid) {
                let _ = waiter.tx.send(ApprovalResolution {
                    approved: false,
                    selected_hunks: None,
                });
            }
            let _ = s
                .storage
                .update_tool_call_status(cid, "rejected", Some("Cancelled by user."));
        }
        (abort, to_remove)
    };

    if let Some(handle) = abort_handle {
        handle.abort();
    }

    for cid in cancelled_call_ids {
        let _ = ev_tx
            .send(HarnessEvent::ToolCallResult {
                outcome: ToolCallOutcome {
                    call_id: cid,
                    task_id: task_id.to_string(),
                    tool_name: "cancelled".to_string(),
                    approved: false,
                    success: false,
                    output: "Cancelled by user.".to_string(),
                },
            })
            .await;
    }

    if emit_completion {
        let _ = ev_tx
            .send(HarnessEvent::TaskCompleted {
                task_id: task_id.to_string(),
            })
            .await;
    }
}

async fn emit_snapshot(state: &Arc<Mutex<SharedState>>, ev_tx: &Sender<HarnessEvent>) {
    let snap = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let repos = s.storage.list_repos().unwrap_or_default();
        let tasks = s.storage.list_tasks().unwrap_or_default();
        HarnessEvent::StateSnapshot {
            config: s.config.clone(),
            approval_mode: s.gate.mode(),
            repos,
            tasks,
        }
    };
    let _ = ev_tx.send(snap).await;
}

async fn handle_open_repo(
    state: &Arc<Mutex<SharedState>>,
    path: PathBuf,
    ev_tx: &Sender<HarnessEvent>,
) {
    let root = match GitWorktreeManager::ensure_git_repo(&path) {
        Ok(r) => r,
        Err(e) => {
            send_error(ev_tx, "open_repo", e.to_string()).await;
            return;
        }
    };

    let name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repository")
        .to_string();

    let repo = RepoSummary {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        root_path: root,
        backend: ExecutionBackend::Host,
    };

    let saved = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        s.storage.upsert_repo(&repo)
    };

    match saved {
        Ok(r) => {
            let has_tasks = state
                .lock()
                .ok()
                .and_then(|s| s.storage.list_tasks().ok())
                .map(|tasks| tasks.iter().any(|t| t.repo_id == r.id))
                .unwrap_or(true);

            emit_snapshot(state, ev_tx).await;
            if !has_tasks {
                handle_create_task(state, r.id, "Initial task".to_string(), None, ev_tx).await;
            }
        }
        Err(e) => send_error(ev_tx, "open_repo", e.to_string()).await,
    }
}

async fn handle_create_task(
    state: &Arc<Mutex<SharedState>>,
    repo_id: String,
    title: String,
    base_ref: Option<String>,
    ev_tx: &Sender<HarnessEvent>,
) {
    let repo_and_mgr = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        s.storage
            .get_repo(&repo_id)
            .ok()
            .flatten()
            .map(|r| (r, s.worktrees.clone()))
    };
    let Some((repo, mgr)) = repo_and_mgr else {
        send_error(ev_tx, "create_task", "Repository not found").await;
        return;
    };

    let clean_title = if title.trim().is_empty() {
        "New coding task".to_string()
    } else {
        title.trim().to_string()
    };

    let wt = match mgr.add_worktree(&repo.root_path, &repo.id, &clean_title, base_ref.as_deref()) {
        Ok(info) => info,
        Err(e) => {
            send_error(ev_tx, "worktree", e.to_string()).await;
            return;
        }
    };

    let task = TaskSummary {
        id: uuid::Uuid::new_v4().to_string(),
        repo_id: repo.id,
        title: clean_title,
        branch_name: wt.branch_name,
        worktree_path: wt.worktree_path,
        created_at: chrono::Utc::now().to_rfc3339(),
    };

    let insert_res = state
        .lock()
        .ok()
        .map(|s| s.storage.insert_task(&task))
        .unwrap_or(Ok(()));

    if let Err(e) = insert_res {
        send_error(ev_tx, "create_task", e.to_string()).await;
        return;
    }

    let _ = ev_tx
        .send(HarnessEvent::WorktreeReady { task: task.clone() })
        .await;
    emit_snapshot(state, ev_tx).await;
    handle_select_task(state, &task.id, ev_tx).await;
}

async fn handle_commit_worktree(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    message: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    let target = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        s.storage
            .get_task(task_id)
            .ok()
            .flatten()
            .map(|t| (t, s.worktrees.clone()))
    };
    let Some((task, mgr)) = target else {
        send_error(ev_tx, "commit", "Task not found").await;
        return;
    };

    match mgr.commit_all(&task.worktree_path, message) {
        Ok(sha) => {
            let _ = ev_tx
                .send(HarnessEvent::WorktreeCommitted {
                    task_id: task_id.to_string(),
                    commit_hash: sha,
                    message: message.trim().to_string(),
                })
                .await;
            emit_diff(state, task_id, ev_tx).await;
        }
        Err(e) => send_error(ev_tx, "commit", e.to_string()).await,
    }
}

async fn handle_revert_file(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    path: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    let target = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        s.storage
            .get_task(task_id)
            .ok()
            .flatten()
            .map(|t| (t, s.worktrees.clone()))
    };
    let Some((task, mgr)) = target else {
        send_error(ev_tx, "revert", "Task not found").await;
        return;
    };

    match mgr.revert_file(&task.worktree_path, path) {
        Ok(_) => {
            let _ = ev_tx
                .send(HarnessEvent::FileReverted {
                    task_id: task_id.to_string(),
                    path: path.to_string(),
                })
                .await;
            emit_diff(state, task_id, ev_tx).await;
        }
        Err(e) => send_error(ev_tx, "revert", e.to_string()).await,
    }
}

async fn handle_remove_repo(
    state: &Arc<Mutex<SharedState>>,
    repo_id: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    let task_ids: Vec<String> = state
        .lock()
        .ok()
        .and_then(|s| s.storage.list_tasks().ok())
        .map(|tasks| {
            tasks
                .into_iter()
                .filter(|t| t.repo_id == repo_id)
                .map(|t| t.id)
                .collect()
        })
        .unwrap_or_default();

    for tid in task_ids {
        handle_cancel_task(state, &tid, ev_tx, false).await;
    }

    let err = state
        .lock()
        .ok()
        .and_then(|mut s| {
            s.session_usage.clear();
            s.storage.delete_repo(repo_id).err()
        })
        .map(|e| e.to_string());
    if let Some(msg) = err {
        send_error(ev_tx, "remove_repo", msg).await;
    }
    emit_snapshot(state, ev_tx).await;
}

async fn handle_export_patch(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    let target = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let task = s.storage.get_task(task_id).ok().flatten();
        let repo = task
            .as_ref()
            .and_then(|t| s.storage.get_repo(&t.repo_id).ok().flatten());
        (task, repo, s.worktrees.clone())
    };

    let (Some(task), Some(repo), mgr) = target else {
        send_error(ev_tx, "export_patch", "Task or repository not found").await;
        return;
    };

    match mgr.export_branch_patch(&repo.root_path, &task.worktree_path) {
        Ok(patch_text) if patch_text.trim().is_empty() => {
            send_error(ev_tx, "export_patch", "No changes or commits to export").await;
        }
        Ok(patch_text) => {
            let slug = crate::worktree::sanitize_slug(&task.branch_name);
            let _ = ev_tx
                .send(HarnessEvent::PatchExported {
                    task_id: task_id.to_string(),
                    suggested_filename: format!("{slug}.patch"),
                    patch_text,
                })
                .await;
        }
        Err(e) => send_error(ev_tx, "export_patch", e.to_string()).await,
    }
}

async fn handle_merge_worktree(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    let target = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let task = s.storage.get_task(task_id).ok().flatten();
        let repo = task
            .as_ref()
            .and_then(|t| s.storage.get_repo(&t.repo_id).ok().flatten());
        (task, repo, s.worktrees.clone())
    };

    let (Some(task), Some(repo), mgr) = target else {
        send_error(ev_tx, "merge", "Task or repository not found").await;
        return;
    };

    let repo_root = repo.root_path.clone();
    let wt_path = task.worktree_path.clone();
    let branch_name = task.branch_name.clone();
    let res = tokio::task::spawn_blocking(move || {
        mgr.merge_to_base(&repo_root, &wt_path, &branch_name)
    })
    .await;

    match res {
        Ok(Ok(report)) => {
            let _ = ev_tx
                .send(HarnessEvent::WorktreeMerged {
                    task_id: task_id.to_string(),
                    target_branch: report.target_branch,
                    merged_branch: report.merged_branch,
                    commit_sha: report.commit_sha,
                    fast_forward: report.fast_forward,
                })
                .await;
            emit_diff(state, task_id, ev_tx).await;
        }
        Ok(Err(e)) => send_error(ev_tx, "merge", e.to_string()).await,
        Err(e) => send_error(ev_tx, "merge", e.to_string()).await,
    }
}

async fn handle_create_pr(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    title: &str,
    body: &str,
    draft: bool,
    ev_tx: &Sender<HarnessEvent>,
) {
    let target = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        s.storage
            .get_task(task_id)
            .ok()
            .flatten()
            .map(|t| (t, s.worktrees.clone()))
    };

    let Some((task, mgr)) = target else {
        send_error(ev_tx, "pull_request", "Task not found").await;
        return;
    };

    let wt_path = task.worktree_path.clone();
    let branch_name = task.branch_name.clone();
    let title_owned = title.to_string();
    let body_owned = body.to_string();
    let res = tokio::task::spawn_blocking(move || {
        mgr.create_github_pr(&wt_path, &branch_name, &title_owned, &body_owned, draft)
    })
    .await;

    match res {
        Ok(Ok(report)) => {
            let _ = ev_tx
                .send(HarnessEvent::PullRequestCreated {
                    task_id: task_id.to_string(),
                    url: report.url,
                    branch: report.branch,
                    title: report.title,
                })
                .await;
        }
        Ok(Err(e)) => send_error(ev_tx, "pull_request", e.to_string()).await,
        Err(e) => send_error(ev_tx, "pull_request", e.to_string()).await,
    }
}

async fn handle_export_markdown(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    let payload = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(task) = s.storage.get_task(task_id).ok().flatten() else {
            return send_error_detached(ev_tx, "export_markdown", "Task not found");
        };
        let repo = s.storage.get_repo(&task.repo_id).ok().flatten();
        let messages = s.storage.list_messages(task_id).unwrap_or_default();
        let tool_calls = s.storage.list_tool_calls(task_id).unwrap_or_default();
        let markdown = format_thread_markdown(&task, repo.as_ref(), &messages, &tool_calls);
        let slug = crate::worktree::sanitize_slug(&task.title);
        (format!("{slug}.md"), markdown)
    };

    let _ = ev_tx
        .send(HarnessEvent::ThreadMarkdownExported {
            task_id: task_id.to_string(),
            suggested_filename: payload.0,
            markdown: payload.1,
        })
        .await;
}

async fn handle_search_messages(
    state: &Arc<Mutex<SharedState>>,
    query: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    let res = state
        .lock()
        .ok()
        .map(|s| s.storage.search_messages(query, 50));

    match res {
        Some(Ok(hits)) => {
            let _ = ev_tx
                .send(HarnessEvent::SearchResults {
                    query: query.to_string(),
                    hits,
                })
                .await;
        }
        Some(Err(e)) => send_error(ev_tx, "search", e.to_string()).await,
        None => {}
    }
}

async fn handle_rename_task(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    title: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    let clean = title.trim();
    if clean.is_empty() {
        return;
    }
    let err = state
        .lock()
        .ok()
        .and_then(|s| s.storage.rename_task(task_id, clean).err())
        .map(|e| e.to_string());
    if let Some(msg) = err {
        send_error(ev_tx, "rename_task", msg).await;
        return;
    }
    emit_snapshot(state, ev_tx).await;
    handle_select_task(state, task_id, ev_tx).await;
}

async fn handle_clear_thread(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    handle_cancel_task(state, task_id, ev_tx, false).await;
    let err = state
        .lock()
        .ok()
        .and_then(|mut s| {
            s.session_usage.remove(task_id);
            s.storage.clear_thread(task_id).err()
        })
        .map(|e| e.to_string());
    if let Some(msg) = err {
        send_error(ev_tx, "clear_thread", msg).await;
        return;
    }
    handle_select_task(state, task_id, ev_tx).await;
}

async fn handle_select_task(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    let loaded = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(task) = s.storage.get_task(task_id).ok().flatten() else {
            return;
        };
        let repo = s.storage.get_repo(&task.repo_id).ok().flatten();
        let backend = repo.as_ref().map(|r| r.backend.clone()).unwrap_or_default();
        let messages = s.storage.list_messages(task_id).unwrap_or_default();
        let tool_calls = s.storage.list_tool_calls(task_id).unwrap_or_default();
        let diff = if task.worktree_path.exists() {
            match &repo {
                Some(r) => s
                    .worktrees
                    .diff_summary_for_repo(&r.root_path, &task.worktree_path)
                    .unwrap_or_default(),
                None => s
                    .worktrees
                    .diff_summary(&task.worktree_path)
                    .unwrap_or_default(),
            }
        } else {
            DiffSummary::default()
        };
        let repo_instructions_file =
            load_repo_instructions(&task.worktree_path).map(|(name, _)| name);
        let session_usage = s.session_usage.get(task_id).cloned().unwrap_or_default();
        Some(HarnessEvent::ThreadLoaded {
            task,
            backend,
            messages,
            tool_calls,
            diff,
            repo_instructions_file,
            session_usage,
        })
    };

    if let Some(ev) = loaded {
        let _ = ev_tx.send(ev).await;
    }
}

async fn handle_remove_task(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    let info = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let task = s.storage.get_task(task_id).ok().flatten();
        let repo = task
            .as_ref()
            .and_then(|t| s.storage.get_repo(&t.repo_id).ok().flatten());
        (task, repo, s.worktrees.clone())
    };

    if let (Some(task), Some(repo), mgr) = info {
        if task.worktree_path.exists() {
            if let Err(e) = mgr.remove_worktree(&repo.root_path, &task.worktree_path, true) {
                send_error(ev_tx, "remove_worktree", e.to_string()).await;
            }
        }
        if let Ok(mut s) = state.lock() {
            s.session_usage.remove(&task.id);
            let _ = s.storage.delete_task(&task.id);
        }
    }
    emit_snapshot(state, ev_tx).await;
}

async fn handle_resolve_tool_call(
    state: &Arc<Mutex<SharedState>>,
    call_id: &str,
    approved: bool,
    selected_hunks: Option<Vec<usize>>,
    ev_tx: &Sender<HarnessEvent>,
) {
    let (result, waiter) = {
        let mut s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let res = s.gate.resolve(call_id, approved);
        let waiter = s.pending_waiters.remove(call_id);
        (res, waiter)
    };

    match result {
        Ok(_) => {
            if let Some(w) = waiter {
                let _ = w.tx.send(ApprovalResolution {
                    approved,
                    selected_hunks,
                });
            }
        }
        Err(e) => {
            send_error(ev_tx, "approval", e.to_string()).await;
        }
    }
}

async fn emit_diff(state: &Arc<Mutex<SharedState>>, task_id: &str, ev_tx: &Sender<HarnessEvent>) {
    let diff = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(task) = s.storage.get_task(task_id).ok().flatten() else {
            return;
        };
        if !task.worktree_path.exists() {
            return;
        }
        match s.storage.get_repo(&task.repo_id).ok().flatten() {
            Some(r) => s
                .worktrees
                .diff_summary_for_repo(&r.root_path, &task.worktree_path)
                .unwrap_or_default(),
            None => s
                .worktrees
                .diff_summary(&task.worktree_path)
                .unwrap_or_default(),
        }
    };

    let _ = ev_tx
        .send(HarnessEvent::DiffUpdated {
            task_id: task_id.to_string(),
            diff,
        })
        .await;
}

async fn run_agent_turn(
    state: Arc<Mutex<SharedState>>,
    task_id: String,
    user_content: String,
    api_key: Option<String>,
    ev_tx: Sender<HarnessEvent>,
) {
    if let Some(slash) = match user_content.trim() {
        "/clear" | "/diff" | "/status" | "/help" | "/export" => Some(user_content.trim().to_string()),
        _ => None,
    } {
        handle_slash_command(&state, &task_id, &slash, &ev_tx).await;
        return;
    }

    let setup = {
        let s = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(task) = s.storage.get_task(&task_id).ok().flatten() else {
            return send_error_detached(&ev_tx, "agent", "Select a task before sending a prompt");
        };
        let backend = s
            .storage
            .get_repo(&task.repo_id)
            .ok()
            .flatten()
            .map(|r| r.backend)
            .unwrap_or_default();

        let user_msg = ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: task_id.clone(),
            role: MessageRole::User,
            content: user_content.clone(),
            reasoning_content: None,
            created_at: chrono::Utc::now().to_rfc3339(),
        };
        let _ = s.storage.upsert_message(&user_msg);
        let history = s.storage.list_messages(&task_id).unwrap_or_default();
        (s.config.clone(), task, backend, history)
    };
    let (config, task, backend, history) = setup;

    let provider = match provider_from_config(&config, api_key) {
        Ok(p) => p,
        Err(e) => {
            send_error(&ev_tx, "provider", e.to_string()).await;
            let _ = ev_tx
                .send(HarnessEvent::TaskCompleted { task_id })
                .await;
            return;
        }
    };

    let (sys_prompt, _) = system_prompt_with_instructions(&task.worktree_path);
    let mut llm_messages = vec![LlmMessage::simple("system", sys_prompt)];
    for msg in history {
        let role = match msg.role {
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::System => "system",
            MessageRole::Tool => continue,
        };
        llm_messages.push(LlmMessage {
            role: role.to_string(),
            content: Some(msg.content),
            reasoning_content: msg.reasoning_content,
            tool_call_id: None,
            tool_calls: None,
        });
    }

    let max_rounds = config.max_tool_rounds.clamp(1, 16);
    for _round in 0..max_rounds {
        let (stream_tx, mut stream_rx) = mpsc::unbounded_channel();
        let req = LlmRequest {
            model: config.model.clone(),
            messages: llm_messages.clone(),
            tools: tool_definitions(),
            worktree_path: task.worktree_path.clone(),
        };

        let assistant_msg_id = uuid::Uuid::new_v4().to_string();
        let mut assistant_text = String::new();
        let mut reasoning_text = String::new();
        let mut requested_tools = Vec::new();

        let prov_ref = provider.as_ref();
        let stream_fut = prov_ref.stream_chat(req, stream_tx);
        tokio::pin!(stream_fut);

        let mut stream_done = false;
        let mut stream_err: Option<String> = None;

        loop {
            tokio::select! {
                res = &mut stream_fut, if !stream_done => {
                    stream_done = true;
                    if let Err(e) = res {
                        stream_err = Some(e.to_string());
                    }
                }
                maybe_ev = stream_rx.recv() => {
                    match maybe_ev {
                        Some(LlmStreamEvent::ReasoningDelta(delta)) => {
                            reasoning_text.push_str(&delta);
                            let _ = ev_tx.send(HarnessEvent::ReasoningDelta {
                                task_id: task_id.clone(),
                                message_id: assistant_msg_id.clone(),
                                delta,
                            }).await;
                        }
                        Some(LlmStreamEvent::TextDelta(delta)) => {
                            assistant_text.push_str(&delta);
                            let _ = ev_tx.send(HarnessEvent::TextDelta {
                                task_id: task_id.clone(),
                                message_id: assistant_msg_id.clone(),
                                delta,
                            }).await;
                        }
                        Some(LlmStreamEvent::ToolCall(tc)) => {
                            requested_tools.push(tc);
                        }
                        Some(LlmStreamEvent::Usage(delta_usage)) => {
                            let updated = state.lock().ok().map(|mut s| {
                                let entry = s.session_usage.entry(task_id.clone()).or_default();
                                entry.add(&delta_usage);
                                entry.clone()
                            });
                            if let Some(usage) = updated {
                                let _ = ev_tx.send(HarnessEvent::UsageUpdated {
                                    task_id: task_id.clone(),
                                    usage,
                                }).await;
                            }
                        }
                        Some(LlmStreamEvent::Done) | None => {
                            if stream_done {
                                break;
                            }
                        }
                    }
                }
            }
            if stream_done && stream_rx.is_empty() {
                break;
            }
        }

        if let Some(err) = stream_err {
            send_error(&ev_tx, "llm_stream", err).await;
            break;
        }

        let stored_reasoning = if reasoning_text.is_empty() {
            None
        } else {
            Some(reasoning_text)
        };

        if !assistant_text.is_empty() || stored_reasoning.is_some() {
            if let Ok(s) = state.lock() {
                let _ = s.storage.upsert_message(&ChatMessage {
                    id: assistant_msg_id,
                    task_id: task_id.clone(),
                    role: MessageRole::Assistant,
                    content: assistant_text.clone(),
                    reasoning_content: stored_reasoning.clone(),
                    created_at: chrono::Utc::now().to_rfc3339(),
                });
            }
        }

        if requested_tools.is_empty() {
            break;
        }

        // Preserve reasoning_content alongside tool_calls for DeepSeek V4.1 Flash multi-turn loops.
        llm_messages.push(LlmMessage {
            role: "assistant".to_string(),
            content: if assistant_text.is_empty() {
                None
            } else {
                Some(assistant_text)
            },
            reasoning_content: stored_reasoning,
            tool_call_id: None,
            tool_calls: Some(requested_tools.clone()),
        });

        for tc in requested_tools {
            let parsed_args: Value = serde_json::from_str(&tc.function.arguments)
                .unwrap_or_else(|_| Value::Object(Default::default()));
            let preview_diff =
                ToolExecutor::preview_diff(&task.worktree_path, &tc.function.name, &parsed_args);
            let summary = summarize_tool_call(&tc.function.name, &parsed_args);

            let tool_req = ToolCallRequest {
                call_id: tc.id.clone(),
                task_id: task_id.clone(),
                tool_name: tc.function.name.clone(),
                arguments: parsed_args.clone(),
                summary: summary.clone(),
                preview_diff: preview_diff.clone(),
            };

            let (decision, waiter_rx) = {
                let mut s = match state.lock() {
                    Ok(g) => g,
                    Err(_) => return,
                };
                let decision = s.gate.evaluate(tool_req.clone());
                let status = match decision {
                    GateDecision::Approved => "approved",
                    GateDecision::NeedsApproval => "pending",
                    GateDecision::Denied(_) => "denied",
                };
                let _ = s.storage.insert_tool_call(&ToolCallRecord {
                    call_id: tc.id.clone(),
                    task_id: task_id.clone(),
                    tool_name: tc.function.name.clone(),
                    arguments_json: serde_json::to_string(&parsed_args).unwrap_or_default(),
                    summary,
                    status: status.to_string(),
                    output: None,
                    preview_diff: preview_diff.clone(),
                    created_at: chrono::Utc::now().to_rfc3339(),
                });

                let waiter = if matches!(decision, GateDecision::NeedsApproval) {
                    let (wtx, wrx) = oneshot::channel();
                    s.pending_waiters.insert(
                        tc.id.clone(),
                        PendingWaiter {
                            task_id: task_id.clone(),
                            tx: wtx,
                        },
                    );
                    Some(wrx)
                } else {
                    None
                };
                (decision, waiter)
            };

            let preview_diff_for_filter = preview_diff.clone();
            let resolution = match decision {
                GateDecision::Approved => ApprovalResolution {
                    approved: true,
                    selected_hunks: None,
                },
                GateDecision::Denied(reason) => {
                    let outcome = ToolCallOutcome {
                        call_id: tc.id.clone(),
                        task_id: task_id.clone(),
                        tool_name: tc.function.name.clone(),
                        approved: false,
                        success: false,
                        output: reason.clone(),
                    };
                    if let Ok(s) = state.lock() {
                        let _ = s
                            .storage
                            .update_tool_call_status(&tc.id, "denied", Some(&reason));
                    }
                    let _ = ev_tx
                        .send(HarnessEvent::ToolCallRequested { request: tool_req })
                        .await;
                    let _ = ev_tx
                        .send(HarnessEvent::ToolCallResult { outcome })
                        .await;
                    llm_messages.push(LlmMessage {
                        role: "tool".to_string(),
                        content: Some(reason),
                        reasoning_content: None,
                        tool_call_id: Some(tc.id),
                        tool_calls: None,
                    });
                    continue;
                }
                GateDecision::NeedsApproval => {
                    let _ = ev_tx
                        .send(HarnessEvent::ToolCallRequested { request: tool_req })
                        .await;
                    if let Some(diff_preview) = preview_diff {
                        let _ = ev_tx
                            .send(HarnessEvent::DiffUpdated {
                                task_id: task_id.clone(),
                                diff: diff_summary_from_preview(&diff_preview),
                            })
                            .await;
                    }
                    match waiter_rx {
                        Some(rx) => rx.await.unwrap_or(ApprovalResolution {
                            approved: false,
                            selected_hunks: None,
                        }),
                        None => ApprovalResolution {
                            approved: false,
                            selected_hunks: None,
                        },
                    }
                }
            };

            if !resolution.approved {
                let msg = "User rejected this tool call.".to_string();
                if let Ok(s) = state.lock() {
                    let _ = s
                        .storage
                        .update_tool_call_status(&tc.id, "rejected", Some(&msg));
                }
                let _ = ev_tx
                    .send(HarnessEvent::ToolCallResult {
                        outcome: ToolCallOutcome {
                            call_id: tc.id.clone(),
                            task_id: task_id.clone(),
                            tool_name: tc.function.name.clone(),
                            approved: false,
                            success: false,
                            output: msg.clone(),
                        },
                    })
                    .await;
                emit_diff(&state, &task_id, &ev_tx).await;
                llm_messages.push(LlmMessage {
                    role: "tool".to_string(),
                    content: Some(msg),
                    reasoning_content: None,
                    tool_call_id: Some(tc.id),
                    tool_calls: None,
                });
                continue;
            }

            let mut exec_args = parsed_args.clone();
            let mut hunk_note: Option<String> = None;
            let mut hunk_filter_err: Option<String> = None;
            if tc.function.name == "apply_patch" {
                if let Some(ref indices) = resolution.selected_hunks {
                    if let Some(ref diff_text) = preview_diff_for_filter {
                        let all_hunks = parse_unified_diff_hunks(diff_text);
                        if !all_hunks.is_empty() && indices.len() < all_hunks.len() {
                            match filter_unified_diff_hunks(diff_text, indices) {
                                Ok(filtered) => {
                                    exec_args = serde_json::json!({ "patch": filtered });
                                    hunk_note = Some(format!(
                                        " (applied {}/{} hunks)",
                                        indices.len(),
                                        all_hunks.len()
                                    ));
                                }
                                Err(e) => {
                                    hunk_filter_err = Some(e.to_string());
                                }
                            }
                        }
                    }
                }
            }

            let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
            let fwd_ev_tx = ev_tx.clone();
            let fwd_tid = task_id.clone();
            let fwd_cid = tc.id.clone();
            let forwarder = tokio::spawn(async move {
                while let Some(chunk) = out_rx.recv().await {
                    let _ = fwd_ev_tx
                        .send(HarnessEvent::ToolOutputDelta {
                            task_id: fwd_tid.clone(),
                            call_id: fwd_cid.clone(),
                            chunk,
                        })
                        .await;
                }
            });

            let exec_res = if let Some(err) = hunk_filter_err {
                drop(out_tx);
                Err(err)
            } else {
                ToolExecutor::execute(
                    &task.worktree_path,
                    &backend,
                    &tc.function.name,
                    &exec_args,
                    config.command_timeout_secs,
                    if tc.function.name == "run_command" {
                        Some(out_tx)
                    } else {
                        drop(out_tx);
                        None
                    },
                )
                .await
            };
            let _ = forwarder.await;

            let (success, output) = match exec_res {
                Ok(mut out) => {
                    if let Some(note) = hunk_note {
                        out.push_str(&note);
                    }
                    (true, out)
                }
                Err(err) => (false, err),
            };
            let status_label = if success { "completed" } else { "failed" };
            if let Ok(s) = state.lock() {
                let _ = s
                    .storage
                    .update_tool_call_status(&tc.id, status_label, Some(&output));
            }

            let _ = ev_tx
                .send(HarnessEvent::ToolCallResult {
                    outcome: ToolCallOutcome {
                        call_id: tc.id.clone(),
                        task_id: task_id.clone(),
                        tool_name: tc.function.name.clone(),
                        approved: true,
                        success,
                        output: output.clone(),
                    },
                })
                .await;

            if tc.function.name == "apply_patch" || tc.function.name == "run_command" {
                emit_diff(&state, &task_id, &ev_tx).await;
            }

            llm_messages.push(LlmMessage {
                role: "tool".to_string(),
                content: Some(output),
                reasoning_content: None,
                tool_call_id: Some(tc.id),
                tool_calls: None,
            });
        }
    }

    let _ = ev_tx.send(HarnessEvent::TaskCompleted { task_id }).await;
}

async fn handle_slash_command(
    state: &Arc<Mutex<SharedState>>,
    task_id: &str,
    slash: &str,
    ev_tx: &Sender<HarnessEvent>,
) {
    if slash == "/clear" {
        handle_clear_thread(state, task_id, ev_tx).await;
        let _ = ev_tx
            .send(HarnessEvent::TaskCompleted {
                task_id: task_id.to_string(),
            })
            .await;
        return;
    }

    if slash == "/export" {
        handle_export_markdown(state, task_id, ev_tx).await;
        let _ = ev_tx
            .send(HarnessEvent::TaskCompleted {
                task_id: task_id.to_string(),
            })
            .await;
        return;
    }

    let reply = match slash {
        "/help" => [
            "**Local Slash Commands**",
            "- `/help` — Show this command and shortcut reference",
            "- `/status` — Show active worktree, branch, backend, model, instructions & token usage",
            "- `/diff` — Refresh the diff pane and summarize changed files",
            "- `/export` — Export the active conversation thread as Markdown",
            "- `/clear` — Clear conversation & tool history (keeps Git worktree intact)",
            "",
            "**Keyboard Shortcuts**",
            "- `Enter` send · `Shift+Enter` newline · `Alt+Up/Down` prompt history",
            "- `Ctrl+O` open repo · `Ctrl+N` new task · `Ctrl+F` find in thread · `Ctrl+Shift+F` search all",
            "- `Ctrl+Shift+E` export Markdown · `Ctrl+D` diff pane · `Ctrl+J`/`F12` terminal · `Ctrl+,` prefs · `Esc` stop",
        ]
        .join("\n"),
        "/diff" => {
            emit_diff(state, task_id, ev_tx).await;
            let info = state.lock().ok().and_then(|s| {
                let task = s.storage.get_task(task_id).ok().flatten()?;
                let repo = s.storage.get_repo(&task.repo_id).ok().flatten();
                let diff = match &repo {
                    Some(r) => s
                        .worktrees
                        .diff_summary_for_repo(&r.root_path, &task.worktree_path)
                        .unwrap_or_default(),
                    None => s
                        .worktrees
                        .diff_summary(&task.worktree_path)
                        .unwrap_or_default(),
                };
                Some(diff)
            });
            match info {
                Some(d) if d.files.is_empty() && d.branch_status.ahead_commits == 0 => {
                    "Working tree is clean with 0 commits ahead.".to_string()
                }
                Some(d) => {
                    let mut lines = vec![format!(
                        "**Diff Summary:** {} file(s) changed (+{} -{}), {} commit(s) ahead",
                        d.files.len(),
                        d.total_additions,
                        d.total_deletions,
                        d.branch_status.ahead_commits
                    )];
                    for f in d.files {
                        let tag = if f.is_untracked { " (new)" } else { "" };
                        lines.push(format!("- `{}`{tag} (+{} -{})", f.path, f.additions, f.deletions));
                    }
                    lines.join("\n")
                }
                None => "No active task found.".to_string(),
            }
        }
        "/status" => {
            let info = state.lock().ok().and_then(|s| {
                let task = s.storage.get_task(task_id).ok().flatten()?;
                let repo = s.storage.get_repo(&task.repo_id).ok().flatten()?;
                let usage = s.session_usage.get(task_id).cloned().unwrap_or_default();
                let ctx = load_repo_instructions(&task.worktree_path)
                    .map(|(n, _)| n)
                    .unwrap_or_else(|| "none".to_string());
                let branch = s
                    .worktrees
                    .branch_status(&repo.root_path, &task.worktree_path);
                Some(format!(
                    "**Session Status**\n\
                     - **Repo:** `{}` (`{}`)\n\
                     - **Task:** {}\n\
                     - **Branch:** `{}` ({} commit(s) ahead)\n\
                     - **Worktree:** `{}`\n\
                     - **Backend:** {}\n\
                     - **Policy:** {}\n\
                     - **Provider / Model:** {} · `{}`\n\
                     - **Instructions:** `{ctx}`\n\
                     - **Session Usage:** {} tokens (prompt {}, completion {})",
                    repo.name,
                    repo.root_path.display(),
                    task.title,
                    task.branch_name,
                    branch.ahead_commits,
                    task.worktree_path.display(),
                    repo.backend.short_label(),
                    s.gate.mode().display_name(),
                    s.config.provider_preset.display_name(),
                    s.config.model,
                    usage.total_tokens,
                    usage.prompt_tokens,
                    usage.completion_tokens
                ))
            });
            info.unwrap_or_else(|| "No active task found.".to_string())
        }
        _ => return,
    };

    let msg_id = uuid::Uuid::new_v4().to_string();
    if let Ok(s) = state.lock() {
        let _ = s.storage.upsert_message(&ChatMessage {
            id: msg_id.clone(),
            task_id: task_id.to_string(),
            role: MessageRole::Assistant,
            content: reply.clone(),
            reasoning_content: None,
            created_at: chrono::Utc::now().to_rfc3339(),
        });
    }
    let _ = ev_tx
        .send(HarnessEvent::TextDelta {
            task_id: task_id.to_string(),
            message_id: msg_id,
            delta: reply,
        })
        .await;
    let _ = ev_tx
        .send(HarnessEvent::TaskCompleted {
            task_id: task_id.to_string(),
        })
        .await;
}

async fn send_error(ev_tx: &Sender<HarnessEvent>, context: &str, message: impl Into<String>) {
    let _ = ev_tx
        .send(HarnessEvent::Error {
            context: context.to_string(),
            message: message.into(),
        })
        .await;
}

fn send_error_detached(ev_tx: &Sender<HarnessEvent>, context: &str, message: impl Into<String>) {
    let _ = ev_tx.try_send(HarnessEvent::Error {
        context: context.to_string(),
        message: message.into(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProviderPreset;
    use crate::events::ApprovalMode;
    use std::fs;
    use std::process::Command;

    fn init_repo(path: &std::path::Path) {
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["init", "-b", "main"])
            .output()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["config", "user.email", "ci@fedoraproject.org"])
            .output()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["config", "user.name", "CI"])
            .output()
            .unwrap();
        fs::write(path.join("README.md"), "# Demo\n").unwrap();
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["add", "."])
            .output()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["commit", "-m", "init"])
            .output()
            .unwrap();
    }

    async fn run_mock_flow(approve: bool) {
        let repo_tmp = tempfile::tempdir().unwrap();
        let wt_tmp = tempfile::tempdir().unwrap();
        init_repo(repo_tmp.path());

        let cfg = AppConfig {
            provider_preset: ProviderPreset::Mock,
            default_approval_mode: ApprovalMode::RequireApproval,
            ..AppConfig::default()
        };

        let store = Storage::open_in_memory().unwrap();
        let mgr = GitWorktreeManager::new(wt_tmp.path().to_path_buf());
        let (cmd_tx, ev_rx) = HarnessRuntime::spawn_with(cfg, store, mgr, false);

        cmd_tx
            .send(UiCommand::OpenRepo {
                path: repo_tmp.path().to_path_buf(),
            })
            .await
            .unwrap();

        let task = loop {
            match ev_rx.recv().await.unwrap() {
                HarnessEvent::WorktreeReady { task } => break task,
                HarnessEvent::Error { context, message } => {
                    panic!("unexpected error in {context}: {message}")
                }
                _ => {}
            }
        };

        cmd_tx
            .send(UiCommand::SendPrompt {
                task_id: task.id.clone(),
                content: "Add task notes".into(),
                api_key: None,
            })
            .await
            .unwrap();

        let mut saw_reasoning = false;
        let mut saw_delta = false;
        let mut saw_result = false;
        let mut saw_diff = false;

        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(10), ev_rx.recv())
                .await
                .expect("timeout waiting for event")
                .unwrap()
            {
                HarnessEvent::ReasoningDelta { .. } => saw_reasoning = true,
                HarnessEvent::TextDelta { .. } => saw_delta = true,
                HarnessEvent::ToolCallRequested { request } => {
                    assert!(request.preview_diff.is_some());
                    cmd_tx
                        .send(UiCommand::ResolveToolCall {
                            call_id: request.call_id,
                            approved: approve,
                            selected_hunks: None,
                        })
                        .await
                        .unwrap();
                }
                HarnessEvent::ToolCallResult { outcome } => {
                    saw_result = true;
                    assert_eq!(outcome.approved, approve);
                    assert_eq!(outcome.success, approve);
                }
                HarnessEvent::DiffUpdated { diff, .. } => {
                    if approve && diff.unified_diff.contains("HARNESS_NOTES.md") {
                        saw_diff = true;
                        assert!(!diff.files.is_empty());
                    }
                }
                HarnessEvent::TaskCompleted { .. } => break,
                HarnessEvent::Error { context, message } => {
                    panic!("unexpected error in {context}: {message}")
                }
                _ => {}
            }
        }

        assert!(saw_reasoning);
        assert!(saw_delta);
        assert!(saw_result);
        assert_eq!(task.worktree_path.join("HARNESS_NOTES.md").exists(), approve);
        // Main checkout must never be modified.
        assert!(!repo_tmp.path().join("HARNESS_NOTES.md").exists());
        if approve {
            assert!(saw_diff);
            // Verify CommitWorktree works inside the isolated worktree.
            cmd_tx
                .send(UiCommand::CommitWorktree {
                    task_id: task.id.clone(),
                    message: "docs: add harness notes".into(),
                })
                .await
                .unwrap();
            let committed = loop {
                match tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
                    .await
                    .unwrap()
                    .unwrap()
                {
                    HarnessEvent::WorktreeCommitted { commit_hash, .. } => break commit_hash,
                    HarnessEvent::Error { context, message } => {
                        panic!("commit error in {context}: {message}")
                    }
                    _ => {}
                }
            };
            assert!(!committed.is_empty());
        }
    }

    #[tokio::test]
    async fn runtime_mock_flow_accept_commit_and_reject() {
        run_mock_flow(true).await;
        run_mock_flow(false).await;
    }

    #[tokio::test]
    async fn cancel_task_releases_pending_approval_waiter() {
        let repo_tmp = tempfile::tempdir().unwrap();
        let wt_tmp = tempfile::tempdir().unwrap();
        init_repo(repo_tmp.path());

        let cfg = AppConfig {
            provider_preset: ProviderPreset::Mock,
            default_approval_mode: ApprovalMode::RequireApproval,
            ..AppConfig::default()
        };
        let (cmd_tx, ev_rx) = HarnessRuntime::spawn_with(
            cfg,
            Storage::open_in_memory().unwrap(),
            GitWorktreeManager::new(wt_tmp.path().to_path_buf()),
            false,
        );

        cmd_tx
            .send(UiCommand::OpenRepo {
                path: repo_tmp.path().to_path_buf(),
            })
            .await
            .unwrap();
        let task = loop {
            if let HarnessEvent::WorktreeReady { task } = ev_rx.recv().await.unwrap() {
                break task;
            }
        };

        cmd_tx
            .send(UiCommand::SendPrompt {
                task_id: task.id.clone(),
                content: "Wait for cancel".into(),
                api_key: None,
            })
            .await
            .unwrap();

        loop {
            if let HarnessEvent::ToolCallRequested { .. } = ev_rx.recv().await.unwrap() {
                break;
            }
        }

        cmd_tx
            .send(UiCommand::CancelTask {
                task_id: task.id.clone(),
            })
            .await
            .unwrap();

        let mut saw_cancelled_result = false;
        let mut saw_completed = false;
        while !saw_completed {
            match tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                HarnessEvent::ToolCallResult { outcome } => {
                    if !outcome.approved && outcome.output.contains("Cancelled") {
                        saw_cancelled_result = true;
                    }
                }
                HarnessEvent::TaskCompleted { .. } => saw_completed = true,
                _ => {}
            }
        }
        assert!(saw_cancelled_result);
        assert!(!task.worktree_path.join("HARNESS_NOTES.md").exists());
    }

    #[tokio::test]
    async fn test_connection_mock_succeeds_instantly() {
        let cfg = AppConfig {
            provider_preset: ProviderPreset::Mock,
            ..AppConfig::default()
        };
        let (cmd_tx, ev_rx) = HarnessRuntime::spawn_with(
            cfg.clone(),
            Storage::open_in_memory().unwrap(),
            GitWorktreeManager::new(tempfile::tempdir().unwrap().path().to_path_buf()),
            false,
        );
        cmd_tx
            .send(UiCommand::TestConnection {
                config: cfg,
                api_key: None,
            })
            .await
            .unwrap();
        match tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            HarnessEvent::ConnectionTestResult {
                ok, model_count, ..
            } => {
                assert!(ok);
                assert_eq!(model_count, Some(1));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    async fn read_http_request(sock: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let mut header_end: Option<usize> = None;
        let mut content_length: usize = 0;

        loop {
            let n = sock.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if header_end.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let hdr = String::from_utf8_lossy(&buf[..pos]);
                    for line in hdr.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                content_length = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    header_end = Some(pos + 4);
                }
            }
            if let Some(hend) = header_end {
                if buf.len() >= hend + content_length {
                    break;
                }
            }
        }
        let hend = header_end.unwrap_or(0);
        String::from_utf8_lossy(&buf[hend..]).to_string()
    }

    #[tokio::test]
    async fn runtime_live_http_multi_turn_deepseek_reasoning_loop() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;

        let repo_tmp = tempfile::tempdir().unwrap();
        let wt_tmp = tempfile::tempdir().unwrap();
        init_repo(repo_tmp.path());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            // Turn 1: emit DeepSeek reasoning_content + read_file tool call
            let (mut sock1, _) = listener.accept().await.unwrap();
            let body1 = read_http_request(&mut sock1).await;
            let req1: Value = serde_json::from_str(&body1).expect("valid turn 1 json");
            assert!(req1["tools"].as_array().unwrap().iter().any(|t| {
                t["function"]["name"] == "list_dir"
            }));

            let sse1 = concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Need to inspect README.md first.\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"Reading README.md...\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_r1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"README.md\\\"}\"}}]}}]}\n\n",
                "data: [DONE]\n\n"
            );
            sock1.write_all(sse1.as_bytes()).await.unwrap();
            let _ = sock1.shutdown().await;
            drop(sock1);

            // Turn 2: verify reasoning_content + tool_calls + tool result are preserved
            let (mut sock2, _) = listener.accept().await.unwrap();
            let body2 = read_http_request(&mut sock2).await;
            let req2: Value = serde_json::from_str(&body2).expect("valid turn 2 json");
            let msgs = req2["messages"].as_array().expect("messages array");

            let has_preserved_reasoning = msgs.iter().any(|m| {
                m["role"] == "assistant"
                    && m["reasoning_content"]
                        .as_str()
                        .map(|s| s.contains("Need to inspect README.md first."))
                        .unwrap_or(false)
                    && m["tool_calls"].is_array()
            });
            assert!(
                has_preserved_reasoning,
                "assistant reasoning_content + tool_calls must be preserved on turn 2: {req2}"
            );

            let has_tool_result = msgs.iter().any(|m| {
                m["role"] == "tool"
                    && m["tool_call_id"] == "call_r1"
                    && m["content"].as_str().unwrap_or("").contains("# Demo")
            });
            assert!(
                has_tool_result,
                "tool output for README.md must be sent on turn 2: {req2}"
            );

            let sse2 = concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"README.md contains # Demo.\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            sock2.write_all(sse2.as_bytes()).await.unwrap();
            let _ = sock2.shutdown().await;
        });

        let cfg = AppConfig {
            provider_preset: ProviderPreset::Custom,
            base_url: format!("http://{addr}/v1"),
            model: "accounts/fireworks/routers/deepseek-v4p1-flash-1214-flex".into(),
            default_approval_mode: ApprovalMode::ReadOnly,
            ..AppConfig::default()
        };
        let (cmd_tx, ev_rx) = HarnessRuntime::spawn_with(
            cfg,
            Storage::open_in_memory().unwrap(),
            GitWorktreeManager::new(wt_tmp.path().to_path_buf()),
            false,
        );

        cmd_tx
            .send(UiCommand::OpenRepo {
                path: repo_tmp.path().to_path_buf(),
            })
            .await
            .unwrap();
        let task = loop {
            if let HarnessEvent::WorktreeReady { task } = ev_rx.recv().await.unwrap() {
                break task;
            }
        };

        cmd_tx
            .send(UiCommand::SendPrompt {
                task_id: task.id.clone(),
                content: "Summarize README.md".into(),
                api_key: None,
            })
            .await
            .unwrap();

        let mut full_text = String::new();
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(10), ev_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                HarnessEvent::TextDelta { delta, .. } => full_text.push_str(&delta),
                HarnessEvent::TaskCompleted { .. } => break,
                HarnessEvent::Error { context, message } => {
                    panic!("unexpected runtime error in {context}: {message}")
                }
                _ => {}
            }
        }

        assert!(full_text.contains("README.md contains # Demo."));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn runtime_phase4_agents_md_usage_and_export_patch() {
        let repo_tmp = tempfile::tempdir().unwrap();
        let wt_tmp = tempfile::tempdir().unwrap();
        init_repo(repo_tmp.path());
        fs::write(repo_tmp.path().join("AGENTS.md"), "# Repo Rules\nUse cargo test.\n").unwrap();
        Command::new("git")
            .arg("-C")
            .arg(repo_tmp.path())
            .args(["add", "AGENTS.md"])
            .output()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(repo_tmp.path())
            .args(["commit", "-m", "add AGENTS.md"])
            .output()
            .unwrap();

        let cfg = AppConfig {
            provider_preset: ProviderPreset::Mock,
            default_approval_mode: ApprovalMode::AutoApprove,
            ..AppConfig::default()
        };
        let (cmd_tx, ev_rx) = HarnessRuntime::spawn_with(
            cfg,
            Storage::open_in_memory().unwrap(),
            GitWorktreeManager::new(wt_tmp.path().to_path_buf()),
            false,
        );

        cmd_tx
            .send(UiCommand::OpenRepo {
                path: repo_tmp.path().to_path_buf(),
            })
            .await
            .unwrap();

        let task_id = loop {
            if let HarnessEvent::ThreadLoaded {
                task,
                repo_instructions_file,
                ..
            } = tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                assert_eq!(repo_instructions_file.as_deref(), Some("AGENTS.md"));
                break task.id;
            }
        };

        cmd_tx
            .send(UiCommand::SendPrompt {
                task_id: task_id.clone(),
                content: "Check instructions".into(),
                api_key: None,
            })
            .await
            .unwrap();

        let mut saw_usage = false;
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(10), ev_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                HarnessEvent::UsageUpdated { usage, .. } => {
                    if usage.total_tokens >= 244 {
                        saw_usage = true;
                    }
                }
                HarnessEvent::TaskCompleted { .. } => break,
                HarnessEvent::Error { context, message } => {
                    panic!("unexpected error in {context}: {message}")
                }
                _ => {}
            }
        }
        assert!(saw_usage);

        cmd_tx
            .send(UiCommand::ExportPatch {
                task_id: task_id.clone(),
            })
            .await
            .unwrap();
        let (filename, patch_text) = loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                HarnessEvent::PatchExported {
                    suggested_filename,
                    patch_text,
                    ..
                } => break (suggested_filename, patch_text),
                HarnessEvent::Error { context, message } => {
                    panic!("export error in {context}: {message}")
                }
                _ => {}
            }
        };
        assert!(filename.ends_with(".patch"));
        assert!(patch_text.contains("HARNESS_NOTES.md"));
    }

    #[tokio::test]
    async fn runtime_phase5_slash_commands_rename_clear_and_models() {
        let repo_tmp = tempfile::tempdir().unwrap();
        let wt_tmp = tempfile::tempdir().unwrap();
        init_repo(repo_tmp.path());

        let cfg = AppConfig {
            provider_preset: ProviderPreset::Mock,
            ..AppConfig::default()
        };
        let (cmd_tx, ev_rx) = HarnessRuntime::spawn_with(
            cfg.clone(),
            Storage::open_in_memory().unwrap(),
            GitWorktreeManager::new(wt_tmp.path().to_path_buf()),
            false,
        );

        cmd_tx
            .send(UiCommand::OpenRepo {
                path: repo_tmp.path().to_path_buf(),
            })
            .await
            .unwrap();
        let task_id = loop {
            if let HarnessEvent::WorktreeReady { task } = ev_rx.recv().await.unwrap() {
                break task.id;
            }
        };

        // RenameTask
        cmd_tx
            .send(UiCommand::RenameTask {
                task_id: task_id.clone(),
                title: "Phase 5 Polish".into(),
            })
            .await
            .unwrap();
        loop {
            if let HarnessEvent::ThreadLoaded { task, .. } =
                tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
                    .await
                    .unwrap()
                    .unwrap()
            {
                if task.title == "Phase 5 Polish" {
                    break;
                }
            }
        }

        // /status slash command runs locally with zero LLM calls
        cmd_tx
            .send(UiCommand::SendPrompt {
                task_id: task_id.clone(),
                content: "/status".into(),
                api_key: None,
            })
            .await
            .unwrap();
        let mut status_out = String::new();
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                HarnessEvent::TextDelta { delta, .. } => status_out.push_str(&delta),
                HarnessEvent::TaskCompleted { .. } => break,
                _ => {}
            }
        }
        assert!(status_out.contains("Phase 5 Polish"));
        assert!(status_out.contains("Session Status"));

        // /clear empties thread messages while keeping the task alive
        cmd_tx
            .send(UiCommand::SendPrompt {
                task_id: task_id.clone(),
                content: "/clear".into(),
                api_key: None,
            })
            .await
            .unwrap();
        let mut cleared_empty = false;
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                HarnessEvent::ThreadLoaded { messages, .. } => {
                    cleared_empty = messages.is_empty();
                }
                HarnessEvent::TaskCompleted { .. } => break,
                _ => {}
            }
        }
        assert!(cleared_empty);

        // FetchModels on Mock returns the active model
        cmd_tx
            .send(UiCommand::FetchModels {
                config: cfg.clone(),
                api_key: None,
            })
            .await
            .unwrap();
        loop {
            if let HarnessEvent::ModelsLoaded { models } =
                tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
                    .await
                    .unwrap()
                    .unwrap()
            {
                assert_eq!(models, vec![cfg.model.clone()]);
                break;
            }
        }
    }

    #[tokio::test]
    async fn runtime_phase6_partial_hunk_search_and_export() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;

        let repo_tmp = tempfile::tempdir().unwrap();
        let wt_tmp = tempfile::tempdir().unwrap();
        init_repo(repo_tmp.path());

        let old_lines: Vec<String> = (1..=20).map(|i| format!("row {i}")).collect();
        let old = format!("{}\n", old_lines.join("\n"));
        let mut new_lines = old_lines.clone();
        new_lines[1] = "row 2 HUNK0".into();
        new_lines[18] = "row 19 HUNK1".into();
        let new = format!("{}\n", new_lines.join("\n"));

        fs::write(repo_tmp.path().join("items.txt"), &old).unwrap();
        Command::new("git")
            .arg("-C")
            .arg(repo_tmp.path())
            .args(["add", "items.txt"])
            .output()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(repo_tmp.path())
            .args(["commit", "-m", "add items"])
            .output()
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let new_json = serde_json::to_string(&new).unwrap();
        let server = tokio::spawn(async move {
            let (mut sock1, _) = listener.accept().await.unwrap();
            let _ = read_http_request(&mut sock1).await;
            let tool_args = format!("{{\"path\":\"items.txt\",\"content\":{new_json}}}");
            let tool_args_escaped = serde_json::to_string(&tool_args).unwrap();
            let sse1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
                 data: {{\"choices\":[{{\"delta\":{{\"content\":\"Applying two-hunk update to items.txt\"}}}}]}}\n\n\
                 data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"call_hunk\",\"function\":{{\"name\":\"apply_patch\",\"arguments\":{tool_args_escaped}}}}}]}}}}]}}\n\n\
                 data: [DONE]\n\n"
            );
            sock1.write_all(sse1.as_bytes()).await.unwrap();
            let _ = sock1.shutdown().await;
            drop(sock1);

            let (mut sock2, _) = listener.accept().await.unwrap();
            let body2 = read_http_request(&mut sock2).await;
            assert!(body2.contains("applied 1/2 hunks"));
            let sse2 = concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"Applied only the second hunk.\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            sock2.write_all(sse2.as_bytes()).await.unwrap();
            let _ = sock2.shutdown().await;
        });

        let cfg = AppConfig {
            provider_preset: ProviderPreset::Custom,
            base_url: format!("http://{addr}/v1"),
            model: "accounts/fireworks/routers/deepseek-v4p1-flash-1214-flex".into(),
            default_approval_mode: ApprovalMode::RequireApproval,
            ..AppConfig::default()
        };
        let (cmd_tx, ev_rx) = HarnessRuntime::spawn_with(
            cfg,
            Storage::open_in_memory().unwrap(),
            GitWorktreeManager::new(wt_tmp.path().to_path_buf()),
            false,
        );

        cmd_tx
            .send(UiCommand::OpenRepo {
                path: repo_tmp.path().to_path_buf(),
            })
            .await
            .unwrap();
        let task = loop {
            if let HarnessEvent::WorktreeReady { task } = ev_rx.recv().await.unwrap() {
                break task;
            }
        };

        cmd_tx
            .send(UiCommand::SendPrompt {
                task_id: task.id.clone(),
                content: "Update items.txt".into(),
                api_key: None,
            })
            .await
            .unwrap();

        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(10), ev_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                HarnessEvent::ToolCallRequested { request } => {
                    let preview = request.preview_diff.as_deref().expect("preview diff");
                    let hunks = parse_unified_diff_hunks(preview);
                    assert_eq!(hunks.len(), 2);
                    cmd_tx
                        .send(UiCommand::ResolveToolCall {
                            call_id: request.call_id,
                            approved: true,
                            selected_hunks: Some(vec![1]),
                        })
                        .await
                        .unwrap();
                }
                HarnessEvent::TaskCompleted { .. } => break,
                HarnessEvent::Error { context, message } => {
                    panic!("unexpected error in {context}: {message}")
                }
                _ => {}
            }
        }
        server.await.unwrap();

        let items_after = fs::read_to_string(task.worktree_path.join("items.txt")).unwrap();
        assert!(items_after.contains("row 2\n"));
        assert!(!items_after.contains("row 2 HUNK0"));
        assert!(items_after.contains("row 19 HUNK1\n"));

        // Global search hits persisted message.
        cmd_tx
            .send(UiCommand::SearchMessages {
                query: "second hunk".into(),
            })
            .await
            .unwrap();
        let hits = loop {
            if let HarnessEvent::SearchResults { hits, .. } =
                tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
                    .await
                    .unwrap()
                    .unwrap()
            {
                break hits;
            }
        };
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].task_id, task.id);

        // ExportThreadMarkdown includes conversation and tool call summary.
        cmd_tx
            .send(UiCommand::ExportThreadMarkdown {
                task_id: task.id.clone(),
            })
            .await
            .unwrap();
        let (filename, markdown) = loop {
            if let HarnessEvent::ThreadMarkdownExported {
                suggested_filename,
                markdown,
                ..
            } = tokio::time::timeout(std::time::Duration::from_secs(5), ev_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                break (suggested_filename, markdown);
            }
        };
        assert!(filename.ends_with(".md"));
        assert!(markdown.contains("Applied only the second hunk."));
        assert!(markdown.contains("applied 1/2 hunks"));
    }
}
