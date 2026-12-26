use std::cell::RefCell;
use std::rc::Rc;

use gtk4::gio;
use gtk4::prelude::*;
use gtk4::{self as gtk, Orientation};
use harness_core::{
    AppConfig, ExecutionBackend, HarnessEvent, HarnessEventReceiver, MessageRole, RepoSummary,
    SearchHit, TaskSummary, UiCommand, UiCommandSender,
};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::secrets;
use crate::widgets::chat_view::ChatView;
use crate::widgets::diff_pane::DiffPane;
use crate::widgets::preferences::{
    populate_models_target, present_preferences_dialog, ConnStatusTarget, ModelsListTarget,
};
use crate::widgets::sidebar::{prompt_new_task, prompt_open_repo, Sidebar};
use crate::widgets::terminal_drawer::TerminalDrawer;

type SearchResultsTarget = Rc<RefCell<Option<(gtk::ListBox, adw::Dialog)>>>;

struct UiState {
    config: AppConfig,
    repos: Vec<RepoSummary>,
    tasks: Vec<TaskSummary>,
    active_task_id: Option<String>,
    active_task_title: String,
    active_branch: String,
    active_backend: ExecutionBackend,
    initial_restored: bool,
}

pub struct HarnessWindow;

impl HarnessWindow {
    pub fn build(
        app: &adw::Application,
        cmd_tx: UiCommandSender,
        ev_rx: HarnessEventReceiver,
    ) -> adw::ApplicationWindow {
        install_css();

        let state = Rc::new(RefCell::new(UiState {
            config: AppConfig::default(),
            repos: Vec::new(),
            tasks: Vec::new(),
            active_task_id: None,
            active_task_title: String::new(),
            active_branch: String::new(),
            active_backend: ExecutionBackend::Host,
            initial_restored: false,
        }));
        let conn_status_target: ConnStatusTarget = Rc::new(RefCell::new(None));
        let models_target: ModelsListTarget = Rc::new(RefCell::new(None));
        let search_target: SearchResultsTarget = Rc::new(RefCell::new(None));

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Fedora Harness")
            .default_width(1360)
            .default_height(860)
            .build();

        let toast_overlay = adw::ToastOverlay::new();

        // Left sidebar inside AdwNavigationSplitView
        let sidebar = Sidebar::new(&window, cmd_tx.clone());

        // Center content pane
        let window_title = adw::WindowTitle::new("Fedora Harness", "No task selected");
        let header = adw::HeaderBar::new();
        header.set_title_widget(Some(&window_title));

        let menu = gio::Menu::new();
        menu.append(Some("Search All Threads…"), Some("win.search-all"));
        menu.append(
            Some("Export Conversation (.md)"),
            Some("win.export-markdown"),
        );
        menu.append(Some("Preferences"), Some("win.preferences"));
        menu.append(Some("Keyboard Shortcuts"), Some("win.shortcuts"));
        menu.append(Some("About Fedora Harness"), Some("win.about"));
        let menu_btn = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Main menu")
            .menu_model(&menu)
            .build();

        let term_toggle = gtk::ToggleButton::builder()
            .icon_name("utilities-terminal-symbolic")
            .tooltip_text("Toggle VTE4 terminal drawer (Ctrl+J / F12)")
            .active(false)
            .build();
        let diff_toggle = gtk::ToggleButton::builder()
            .icon_name("view-dual-symbolic")
            .tooltip_text("Toggle unified diff pane (Ctrl+D)")
            .active(true)
            .build();

        header.pack_end(&menu_btn);
        header.pack_end(&diff_toggle);
        header.pack_end(&term_toggle);

        // Chat view + collapsible bottom VTE4 terminal drawer
        let chat_view_ref: Rc<RefCell<Option<ChatView>>> = Rc::new(RefCell::new(None));
        let cancel_active = {
            let tx = cmd_tx.clone();
            let st = Rc::clone(&state);
            move || {
                if let Some(tid) = st.borrow().active_task_id.clone() {
                    let _ = tx.try_send(UiCommand::CancelTask { task_id: tid });
                }
            }
        };
        let chat_view = {
            let tx = cmd_tx.clone();
            let st = Rc::clone(&state);
            let toasts = toast_overlay.clone();
            let cv_ref = Rc::clone(&chat_view_ref);
            let cancel_cb = cancel_active.clone();
            ChatView::new(
                cmd_tx.clone(),
                move |prompt| {
                    let (task_id_opt, preset) = {
                        let s = st.borrow();
                        (s.active_task_id.clone(), s.config.provider_preset)
                    };
                    let Some(task_id) = task_id_opt else {
                        toasts.add_toast(adw::Toast::new(
                            "Open a repository and select a task first.",
                        ));
                        return;
                    };
                    if let Some(cv) = cv_ref.borrow().clone() {
                        cv.append_user_message(&prompt);
                        cv.set_busy(true);
                    }
                    let tx_send = tx.clone();
                    gtk::glib::MainContext::default().spawn_local(async move {
                        let api_key = if preset.defaults().requires_api_key {
                            secrets::lookup_api_key(preset.id()).await.ok().flatten()
                        } else {
                            None
                        };
                        let _ = tx_send.try_send(UiCommand::SendPrompt {
                            task_id,
                            content: prompt,
                            api_key,
                        });
                    });
                },
                cancel_cb,
            )
        };
        *chat_view_ref.borrow_mut() = Some(chat_view.clone());
        chat_view.update_config_badge(
            &AppConfig::default(),
            AppConfig::default().default_approval_mode,
        );

        let terminal_drawer = TerminalDrawer::new();
        {
            let td = terminal_drawer.clone();
            term_toggle.connect_toggled(move |btn| {
                td.set_revealed(btn.is_active());
            });
        }

        let center_box = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();
        center_box.append(&chat_view.root);
        center_box.append(&terminal_drawer.revealer);

        // Right collapsible GtkSourceView 5 diff pane
        let diff_pane = {
            let tx_ref = cmd_tx.clone();
            let tx_com = cmd_tx.clone();
            let tx_rev = cmd_tx.clone();
            let tx_exp = cmd_tx.clone();
            let tx_mrg = cmd_tx.clone();
            let tx_pr = cmd_tx.clone();
            let st_ref = Rc::clone(&state);
            let st_com = Rc::clone(&state);
            let st_rev = Rc::clone(&state);
            let st_exp = Rc::clone(&state);
            let st_mrg = Rc::clone(&state);
            let st_pr = Rc::clone(&state);
            DiffPane::new(
                &window,
                move || {
                    if let Some(tid) = st_ref.borrow().active_task_id.clone() {
                        let _ = tx_ref.try_send(UiCommand::RefreshDiff { task_id: tid });
                    }
                },
                move |message| {
                    if let Some(tid) = st_com.borrow().active_task_id.clone() {
                        let _ = tx_com.try_send(UiCommand::CommitWorktree {
                            task_id: tid,
                            message,
                        });
                    }
                },
                move |path| {
                    if let Some(tid) = st_rev.borrow().active_task_id.clone() {
                        let _ = tx_rev.try_send(UiCommand::RevertFile { task_id: tid, path });
                    }
                },
                move || {
                    if let Some(tid) = st_exp.borrow().active_task_id.clone() {
                        let _ = tx_exp.try_send(UiCommand::ExportPatch { task_id: tid });
                    }
                },
                move || {
                    if let Some(tid) = st_mrg.borrow().active_task_id.clone() {
                        let _ = tx_mrg.try_send(UiCommand::MergeWorktree { task_id: tid });
                    }
                },
                move |title, body, draft| {
                    if let Some(tid) = st_pr.borrow().active_task_id.clone() {
                        let _ = tx_pr.try_send(UiCommand::CreatePullRequest {
                            task_id: tid,
                            title,
                            body,
                            draft,
                        });
                    }
                },
            )
        };

        // 3-pane composition: AdwNavigationSplitView (left sidebar) + AdwOverlaySplitView (center + right diff)
        let inner_split = adw::OverlaySplitView::builder()
            .sidebar_position(gtk::PackType::End)
            .show_sidebar(true)
            .sidebar_width_fraction(0.32)
            .min_sidebar_width(280.0)
            .max_sidebar_width(520.0)
            .content(&center_box)
            .sidebar(&diff_pane.root)
            .build();

        diff_toggle
            .bind_property("active", &inner_split, "show-sidebar")
            .bidirectional()
            .sync_create()
            .build();

        let content_toolbar = adw::ToolbarView::new();
        content_toolbar.add_top_bar(&header);
        content_toolbar.set_content(Some(&inner_split));

        let content_page = adw::NavigationPage::builder()
            .title("Session")
            .child(&content_toolbar)
            .build();

        let split_view = adw::NavigationSplitView::builder()
            .min_sidebar_width(240.0)
            .max_sidebar_width(340.0)
            .sidebar(&sidebar.page)
            .content(&content_page)
            .build();

        toast_overlay.set_child(Some(&split_view));
        window.set_content(Some(&toast_overlay));

        // Persist window geometry, diff pane visibility, and last active task on close.
        {
            let st = Rc::clone(&state);
            let dt = diff_toggle.clone();
            let tx = cmd_tx.clone();
            window.connect_close_request(move |win| {
                let (w, h) = win.default_size();
                let last_task_id = st.borrow().active_task_id.clone();
                let _ = tx.try_send(UiCommand::SaveUiLayout {
                    width: w,
                    height: h,
                    show_diff_pane: dt.is_active(),
                    last_task_id,
                });
                gtk::glib::Propagation::Proceed
            });
        }

        let open_prefs = {
            let win = window.clone();
            let st = Rc::clone(&state);
            let tx = cmd_tx.clone();
            let target = Rc::clone(&conn_status_target);
            let m_target = Rc::clone(&models_target);
            move || {
                let (cfg, active_repo) = {
                    let s = st.borrow();
                    let repo = s
                        .active_task_id
                        .as_deref()
                        .and_then(|tid| s.tasks.iter().find(|t| t.id == tid))
                        .and_then(|task| s.repos.iter().find(|r| r.id == task.repo_id))
                        .cloned()
                        .or_else(|| s.repos.first().cloned());
                    (s.config.clone(), repo)
                };
                present_preferences_dialog(
                    &win,
                    cfg,
                    active_repo,
                    tx.clone(),
                    Rc::clone(&target),
                    Rc::clone(&m_target),
                );
            }
        };

        // Register native GNOME actions & keyboard shortcuts
        register_actions(
            app,
            &window,
            &state,
            &cmd_tx,
            &chat_view,
            &diff_toggle,
            &term_toggle,
            &toast_overlay,
            &search_target,
            open_prefs,
            cancel_active,
        );

        // Pump HarnessEvent stream from background Tokio runtime onto the GTK main thread.
        {
            let win = window.clone();
            let tx = cmd_tx.clone();
            let st = Rc::clone(&state);
            let sb = sidebar.clone();
            let cv = chat_view.clone();
            let dp = diff_pane.clone();
            let td = terminal_drawer.clone();
            let wt = window_title.clone();
            let dt = diff_toggle.clone();
            let toasts = toast_overlay.clone();
            let conn_target = Rc::clone(&conn_status_target);
            let m_target = Rc::clone(&models_target);
            let s_target = Rc::clone(&search_target);

            gtk::glib::MainContext::default().spawn_local(async move {
                while let Ok(event) = ev_rx.recv().await {
                    handle_event(
                        event,
                        &win,
                        &tx,
                        &st,
                        &sb,
                        &cv,
                        &dp,
                        &td,
                        &wt,
                        &dt,
                        &toasts,
                        &conn_target,
                        &m_target,
                        &s_target,
                    );
                }
            });
        }

        // Request initial persisted state from harness-core.
        let _ = cmd_tx.try_send(UiCommand::LoadInitialState);

        window
    }
}

#[allow(clippy::too_many_arguments)]
fn register_actions(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    state: &Rc<RefCell<UiState>>,
    cmd_tx: &UiCommandSender,
    chat_view: &ChatView,
    diff_toggle: &gtk::ToggleButton,
    term_toggle: &gtk::ToggleButton,
    toasts: &adw::ToastOverlay,
    search_target: &SearchResultsTarget,
    open_prefs: impl Fn() + 'static,
    cancel_active: impl Fn() + 'static,
) {
    let act_open = gio::SimpleAction::new("open-repo", None);
    {
        let win = window.clone();
        let tx = cmd_tx.clone();
        act_open.connect_activate(move |_, _| {
            prompt_open_repo(&win, tx.clone());
        });
    }
    window.add_action(&act_open);
    app.set_accels_for_action("win.open-repo", &["<Control>o"]);

    let act_new = gio::SimpleAction::new("new-task", None);
    {
        let win = window.clone();
        let st = Rc::clone(state);
        let tx = cmd_tx.clone();
        act_new.connect_activate(move |_, _| {
            let repo_and_default = {
                let s = st.borrow();
                let active_repo = s
                    .active_task_id
                    .as_deref()
                    .and_then(|tid| s.tasks.iter().find(|t| t.id == tid))
                    .map(|t| t.repo_id.clone())
                    .or_else(|| s.repos.first().map(|r| r.id.clone()));
                active_repo.map(|rid| {
                    let count = s.tasks.iter().filter(|t| t.repo_id == rid).count() + 1;
                    (rid, format!("Task {count}"))
                })
            };
            if let Some((rid, default_title)) = repo_and_default {
                prompt_new_task(&win, rid, &default_title, tx.clone());
            }
        });
    }
    window.add_action(&act_new);
    app.set_accels_for_action("win.new-task", &["<Control>n"]);

    let act_find = gio::SimpleAction::new("find-in-thread", None);
    {
        let cv = chat_view.clone();
        act_find.connect_activate(move |_, _| {
            cv.open_search();
        });
    }
    window.add_action(&act_find);
    app.set_accels_for_action("win.find-in-thread", &["<Control>f"]);

    let act_search_all = gio::SimpleAction::new("search-all", None);
    {
        let win = window.clone();
        let tx = cmd_tx.clone();
        let st_target = Rc::clone(search_target);
        act_search_all.connect_activate(move |_, _| {
            present_global_search_dialog(&win, tx.clone(), Rc::clone(&st_target));
        });
    }
    window.add_action(&act_search_all);
    app.set_accels_for_action("win.search-all", &["<Control><Shift>f"]);

    let act_export_md = gio::SimpleAction::new("export-markdown", None);
    {
        let st = Rc::clone(state);
        let tx = cmd_tx.clone();
        let toasts_c = toasts.clone();
        act_export_md.connect_activate(move |_, _| {
            if let Some(tid) = st.borrow().active_task_id.clone() {
                let _ = tx.try_send(UiCommand::ExportThreadMarkdown { task_id: tid });
            } else {
                toasts_c.add_toast(adw::Toast::new("Select a task thread to export."));
            }
        });
    }
    window.add_action(&act_export_md);
    app.set_accels_for_action("win.export-markdown", &["<Control><Shift>e"]);

    let act_diff = gio::SimpleAction::new("toggle-diff", None);
    {
        let dt = diff_toggle.clone();
        act_diff.connect_activate(move |_, _| {
            dt.set_active(!dt.is_active());
        });
    }
    window.add_action(&act_diff);
    app.set_accels_for_action("win.toggle-diff", &["<Control>d"]);

    let act_term = gio::SimpleAction::new("toggle-terminal", None);
    {
        let tt = term_toggle.clone();
        act_term.connect_activate(move |_, _| {
            tt.set_active(!tt.is_active());
        });
    }
    window.add_action(&act_term);
    app.set_accels_for_action("win.toggle-terminal", &["<Control>j", "F12"]);

    let act_prefs = gio::SimpleAction::new("preferences", None);
    act_prefs.connect_activate(move |_, _| open_prefs());
    window.add_action(&act_prefs);
    app.set_accels_for_action("win.preferences", &["<Control>comma"]);

    let act_cancel = gio::SimpleAction::new("cancel-stream", None);
    {
        let cv = chat_view.clone();
        act_cancel.connect_activate(move |_, _| {
            if cv.is_search_open() {
                cv.close_search();
            } else {
                cancel_active();
            }
        });
    }
    window.add_action(&act_cancel);
    app.set_accels_for_action("win.cancel-stream", &["Escape"]);

    let act_shortcuts = gio::SimpleAction::new("shortcuts", None);
    {
        let win = window.clone();
        act_shortcuts.connect_activate(move |_, _| {
            let body = "Ctrl+O         Open Git repository\n\
                        Ctrl+N         New isolated worktree task\n\
                        Ctrl+F         Find in active thread\n\
                        Ctrl+Shift+F   Search across all threads\n\
                        Ctrl+Shift+E   Export conversation as Markdown\n\
                        Ctrl+D         Toggle unified diff pane\n\
                        Ctrl+J / F12   Toggle VTE4 terminal drawer\n\
                        Ctrl+,         Open Preferences\n\
                        Esc            Close search or cancel active stream";
            let label = gtk::Label::builder()
                .label(body)
                .xalign(0.0)
                .css_classes(["monospace"])
                .build();
            let dialog = adw::AlertDialog::builder()
                .heading("Keyboard Shortcuts")
                .extra_child(&label)
                .default_response("close")
                .close_response("close")
                .build();
            dialog.add_response("close", "Close");
            dialog.present(Some(&win));
        });
    }
    window.add_action(&act_shortcuts);

    let act_about = gio::SimpleAction::new("about", None);
    {
        let win = window.clone();
        act_about.connect_activate(move |_, _| {
            let about = adw::AboutDialog::builder()
                .application_name("Fedora Harness")
                .application_icon("io.github.fedora_harness.FedoraHarness")
                .version(env!("CARGO_PKG_VERSION"))
                .developer_name("Fedora Harness Contributors")
                .license_type(gtk::License::MitX11)
                .website("https://github.com/mh83tech/fedora-harness")
                .issue_url("https://github.com/mh83tech/fedora-harness/issues")
                .comments(
                    "Native GTK4/libadwaita coding agent for Fedora Linux.\n\
                     Default model: Fireworks AI DeepSeek V4.1 Flash 1214 Flex.",
                )
                .build();
            about.present(Some(&win));
        });
    }
    window.add_action(&act_about);
}

#[allow(clippy::too_many_arguments)]
fn handle_event(
    event: HarnessEvent,
    window: &adw::ApplicationWindow,
    cmd_tx: &UiCommandSender,
    state: &Rc<RefCell<UiState>>,
    sidebar: &Sidebar,
    chat_view: &ChatView,
    diff_pane: &DiffPane,
    terminal_drawer: &TerminalDrawer,
    window_title: &adw::WindowTitle,
    diff_toggle: &gtk::ToggleButton,
    toasts: &adw::ToastOverlay,
    conn_status_target: &ConnStatusTarget,
    models_target: &ModelsListTarget,
    search_target: &SearchResultsTarget,
) {
    match event {
        HarnessEvent::StateSnapshot {
            config,
            approval_mode,
            repos,
            tasks,
        } => {
            let restore_task = {
                let mut s = state.borrow_mut();
                let should_restore = !s.initial_restored;
                s.initial_restored = true;
                s.config = config.clone();
                s.repos = repos.clone();
                s.tasks = tasks.clone();
                if should_restore {
                    window.set_default_size(
                        config.window_width.max(720),
                        config.window_height.max(480),
                    );
                    diff_toggle.set_active(config.show_diff_pane);
                    config
                        .last_task_id
                        .clone()
                        .filter(|tid| tasks.iter().any(|t| t.id == *tid))
                } else {
                    None
                }
            };

            // If active task belonged to a removed repo/task, reset to welcome view.
            let active_still_exists = state
                .borrow()
                .active_task_id
                .as_ref()
                .map(|tid| tasks.iter().any(|t| t.id == *tid))
                .unwrap_or(true);
            if !active_still_exists {
                state.borrow_mut().active_task_id = None;
                sidebar.set_active_task(None);
                window_title.set_title("Fedora Harness");
                window_title.set_subtitle("No task selected");
                chat_view.show_welcome();
                chat_view.set_context_file(None);
                chat_view.set_usage(&Default::default());
                diff_pane.set_diff(&Default::default());
            }

            chat_view.update_config_badge(&config, approval_mode);
            sidebar.populate(&repos, &tasks);

            if let Some(tid) = restore_task {
                let _ = cmd_tx.try_send(UiCommand::SelectTask { task_id: tid });
            }
        }
        HarnessEvent::WorktreeReady { task } => {
            toasts.add_toast(adw::Toast::new(&format!(
                "Worktree ready: {}",
                task.branch_name
            )));
        }
        HarnessEvent::WorktreeCommitted {
            commit_hash,
            message,
            ..
        } => {
            let short_msg = if message.is_empty() {
                "changes committed"
            } else {
                &message
            };
            toasts.add_toast(adw::Toast::new(&format!(
                "Committed {commit_hash}: {short_msg}"
            )));
        }
        HarnessEvent::WorktreeMerged {
            target_branch,
            merged_branch,
            commit_sha,
            fast_forward,
            ..
        } => {
            let kind = if fast_forward { " (fast-forward)" } else { "" };
            toasts.add_toast(adw::Toast::new(&format!(
                "Merged {merged_branch} into {target_branch} ({commit_sha}){kind}"
            )));
        }
        HarnessEvent::PullRequestCreated { url, .. } => {
            let toast = adw::Toast::builder()
                .title(format!("PR created: {url}"))
                .button_label("Copy URL")
                .timeout(10)
                .build();
            let url_owned = url.clone();
            toast.connect_button_clicked(move |_| {
                if let Some(display) = gtk::gdk::Display::default() {
                    display.clipboard().set_text(&url_owned);
                }
            });
            toasts.add_toast(toast);
        }
        HarnessEvent::FileReverted { path, .. } => {
            toasts.add_toast(adw::Toast::new(&format!("Reverted {path}")));
        }
        HarnessEvent::ThreadLoaded {
            task,
            backend,
            messages,
            tool_calls,
            diff,
            repo_instructions_file,
            session_usage,
        } => {
            let (repos, tasks) = {
                let mut s = state.borrow_mut();
                s.active_task_id = Some(task.id.clone());
                s.active_task_title = task.title.clone();
                s.active_branch = task.branch_name.clone();
                s.active_backend = backend.clone();
                (s.repos.clone(), s.tasks.clone())
            };
            sidebar.set_active_task(Some(&task.id));
            sidebar.populate(&repos, &tasks);
            window_title.set_title(&task.title);
            update_window_subtitle(
                window_title,
                &task.branch_name,
                &backend,
                diff.branch_status.ahead_commits,
            );
            chat_view.load_thread(&messages, &tool_calls);
            chat_view.set_context_file(repo_instructions_file.as_deref());
            chat_view.set_usage(&session_usage);
            diff_pane.set_task_context(&task.title, &task.branch_name);
            diff_pane.set_diff(&diff);
            terminal_drawer.set_working_directory(&task.worktree_path);
            chat_view.focus_composer();
        }
        HarnessEvent::ReasoningDelta {
            task_id,
            message_id,
            delta,
        } => {
            if state.borrow().active_task_id.as_deref() == Some(task_id.as_str()) {
                chat_view.append_reasoning_delta(&message_id, &delta);
            }
        }
        HarnessEvent::TextDelta {
            task_id,
            message_id,
            delta,
        } => {
            if state.borrow().active_task_id.as_deref() == Some(task_id.as_str()) {
                chat_view.append_text_delta(&message_id, &delta);
            }
        }
        HarnessEvent::UsageUpdated { task_id, usage } => {
            if state.borrow().active_task_id.as_deref() == Some(task_id.as_str()) {
                chat_view.set_usage(&usage);
            }
        }
        HarnessEvent::PatchExported {
            suggested_filename,
            patch_text,
            ..
        } => {
            save_text_file_dialog(
                window,
                toasts,
                "Export Unified Patch",
                suggested_filename,
                patch_text,
            );
        }
        HarnessEvent::ThreadMarkdownExported {
            suggested_filename,
            markdown,
            ..
        } => {
            save_text_file_dialog(
                window,
                toasts,
                "Export Conversation Markdown",
                suggested_filename,
                markdown,
            );
        }
        HarnessEvent::SearchResults { hits, .. } => {
            populate_search_results(search_target, cmd_tx, &hits);
        }
        HarnessEvent::ToolCallRequested { request } => {
            if state.borrow().active_task_id.as_deref() == Some(request.task_id.as_str()) {
                chat_view.append_tool_request(&request);
            }
        }
        HarnessEvent::ToolCallResult { outcome } => {
            if state.borrow().active_task_id.as_deref() == Some(outcome.task_id.as_str()) {
                chat_view.apply_tool_outcome(&outcome);
            }
        }
        HarnessEvent::ToolOutputDelta {
            task_id,
            call_id,
            chunk,
        } => {
            if state.borrow().active_task_id.as_deref() == Some(task_id.as_str()) {
                chat_view.append_tool_output(&call_id, &chunk);
            }
        }
        HarnessEvent::ModelsLoaded { models } => {
            if !populate_models_target(models_target, &models) {
                toasts.add_toast(adw::Toast::new(&format!(
                    "Loaded {} models from endpoint",
                    models.len()
                )));
            }
        }
        HarnessEvent::DiffUpdated { task_id, diff } => {
            let (is_active, branch, backend) = {
                let s = state.borrow();
                (
                    s.active_task_id.as_deref() == Some(task_id.as_str()),
                    s.active_branch.clone(),
                    s.active_backend.clone(),
                )
            };
            if is_active {
                update_window_subtitle(
                    window_title,
                    &branch,
                    &backend,
                    diff.branch_status.ahead_commits,
                );
                diff_pane.set_diff(&diff);
            }
        }
        HarnessEvent::ConnectionTestResult {
            ok,
            message,
            latency_ms,
            ..
        } => {
            let label = if ok {
                format!("{message} · {latency_ms} ms")
            } else {
                format!("Failed: {message}")
            };
            if let Some(row) = conn_status_target.borrow().as_ref() {
                row.set_subtitle(&label);
            } else {
                toasts.add_toast(adw::Toast::new(&label));
            }
        }
        HarnessEvent::TaskCompleted { task_id } => {
            if state.borrow().active_task_id.as_deref() == Some(task_id.as_str()) {
                chat_view.finalize_active_messages();
                chat_view.set_busy(false);
            }
        }
        HarnessEvent::Error { context, message } => {
            toasts.add_toast(adw::Toast::new(&format!("{context}: {message}")));
            chat_view.append_error_notice(&context, &message);
            chat_view.set_busy(false);
        }
    }
}

fn update_window_subtitle(
    title: &adw::WindowTitle,
    branch: &str,
    backend: &ExecutionBackend,
    ahead_commits: usize,
) {
    if ahead_commits > 0 {
        title.set_subtitle(&format!(
            "{branch} · {} · +{ahead_commits}",
            backend.short_label()
        ));
    } else {
        title.set_subtitle(&format!("{branch} · {}", backend.short_label()));
    }
}

fn install_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        r#"
        .message-bubble {
            padding: 10px 14px;
            border-radius: 12px;
            background: alpha(currentColor, 0.05);
        }
        .message-user {
            background: alpha(@accent_bg_color, 0.16);
        }
        .thinking-expander {
            padding: 4px 8px;
            border-radius: 8px;
            background: alpha(currentColor, 0.04);
        }
        .thinking-body {
            font-style: italic;
        }
        .code-block {
            padding: 8px 10px;
            border-radius: 8px;
            background: alpha(currentColor, 0.07);
        }
        .composer-frame {
            border-radius: 10px;
            border: 1px solid alpha(currentColor, 0.18);
            background: alpha(currentColor, 0.03);
        }
        .composer-frame:focus-within {
            border-color: @accent_color;
        }
        .tool-card {
            padding: 12px 14px;
            border-radius: 12px;
        }
        .status-pill {
            padding: 2px 8px;
            border-radius: 999px;
            font-weight: 600;
        }
        .file-pill-active {
            background: alpha(@accent_bg_color, 0.28);
            color: @accent_color;
        }
        .status-pending {
            background: alpha(@warning_color, 0.22);
            color: @warning_color;
        }
        .status-approved {
            background: alpha(@success_color, 0.22);
            color: @success_color;
        }
        .status-rejected {
            background: alpha(@error_color, 0.22);
            color: @error_color;
        }
        .status-host {
            background: alpha(currentColor, 0.10);
        }
        .status-podman {
            background: alpha(@accent_bg_color, 0.20);
            color: @accent_color;
        }
        .task-row-active {
            background: alpha(@accent_bg_color, 0.15);
        }
        .error-banner {
            padding: 8px 12px;
            border-radius: 8px;
            background: alpha(@error_color, 0.14);
            color: @error_color;
        }
        .message-search-match {
            outline: 1px solid alpha(@accent_color, 0.5);
        }
        .message-search-current {
            outline: 2px solid @accent_color;
            background: alpha(@accent_bg_color, 0.12);
        }
        .hunk-preview {
            padding: 6px 8px;
            border-radius: 6px;
            background: alpha(currentColor, 0.04);
        }
        "#,
    );
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

fn save_text_file_dialog(
    window: &adw::ApplicationWindow,
    toasts: &adw::ToastOverlay,
    title: &str,
    suggested_filename: String,
    contents: String,
) {
    let dialog = gtk::FileDialog::builder()
        .title(title)
        .initial_name(&suggested_filename)
        .modal(true)
        .build();
    let toasts_c = toasts.clone();
    dialog.save(Some(window), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res {
            let bytes = contents.as_bytes().to_vec();
            let toast_inner = toasts_c.clone();
            let display_name = file
                .basename()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| suggested_filename.clone());
            gtk::glib::MainContext::default().spawn_local(async move {
                match file
                    .replace_contents_future(
                        bytes,
                        None,
                        false,
                        gio::FileCreateFlags::REPLACE_DESTINATION,
                    )
                    .await
                {
                    Ok(_) => toast_inner
                        .add_toast(adw::Toast::new(&format!("Exported {display_name}"))),
                    Err((_, e)) => toast_inner
                        .add_toast(adw::Toast::new(&format!("Export failed: {e}"))),
                }
            });
        }
    });
}

fn present_global_search_dialog(
    window: &adw::ApplicationWindow,
    cmd_tx: UiCommandSender,
    search_target: SearchResultsTarget,
) {
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new("Search All Threads", "")));
    toolbar.add_top_bar(&header);

    let body = gtk::Box::builder()
        .orientation(Orientation::Vertical)
        .spacing(8)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();

    let entry = gtk::SearchEntry::builder()
        .placeholder_text("Search messages across all repositories and tasks…")
        .build();
    body.append(&entry);

    let list_box = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list_box.append(
        &gtk::Label::builder()
            .label("Type to search saved conversation history.")
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .margin_top(16)
            .margin_bottom(16)
            .build(),
    );

    let scroller = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&list_box)
        .build();
    body.append(&scroller);
    toolbar.set_content(Some(&body));

    let dialog = adw::Dialog::builder()
        .title("Search All Threads")
        .content_width(520)
        .content_height(520)
        .child(&toolbar)
        .build();

    *search_target.borrow_mut() = Some((list_box.clone(), dialog.clone()));
    {
        let st = Rc::clone(&search_target);
        dialog.connect_closed(move |_| {
            *st.borrow_mut() = None;
        });
    }
    {
        let tx = cmd_tx;
        let lb = list_box;
        entry.connect_search_changed(move |e| {
            let query = e.text().to_string();
            if query.trim().is_empty() {
                while let Some(child) = lb.first_child() {
                    lb.remove(&child);
                }
                lb.append(
                    &gtk::Label::builder()
                        .label("Type to search saved conversation history.")
                        .wrap(true)
                        .css_classes(["dim-label", "caption"])
                        .margin_top(16)
                        .margin_bottom(16)
                        .build(),
                );
            } else {
                let _ = tx.try_send(UiCommand::SearchMessages { query });
            }
        });
    }

    dialog.present(Some(window));
    entry.grab_focus();
}

fn populate_search_results(
    search_target: &SearchResultsTarget,
    cmd_tx: &UiCommandSender,
    hits: &[SearchHit],
) {
    let Some((list_box, dialog)) = search_target.borrow().clone() else {
        return;
    };
    while let Some(child) = list_box.first_child() {
        list_box.remove(&child);
    }

    if hits.is_empty() {
        list_box.append(
            &gtk::Label::builder()
                .label("No matching messages.")
                .css_classes(["dim-label", "caption"])
                .margin_top(16)
                .margin_bottom(16)
                .build(),
        );
        return;
    }

    for hit in hits {
        let role_label = match hit.role {
            MessageRole::User => "You",
            MessageRole::Assistant => "Assistant",
            MessageRole::System => "System",
            MessageRole::Tool => "Tool",
        };
        let row = adw::ActionRow::builder()
            .title(format!("{} · {role_label}", hit.task_title))
            .subtitle(&hit.snippet)
            .activatable(true)
            .build();
        row.add_suffix(
            &gtk::Label::builder()
                .label(&hit.branch_name)
                .css_classes(["caption", "dim-label", "monospace"])
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build(),
        );
        let tx = cmd_tx.clone();
        let tid = hit.task_id.clone();
        let dlg = dialog.clone();
        row.connect_activated(move |_| {
            let _ = tx.try_send(UiCommand::SelectTask {
                task_id: tid.clone(),
            });
            dlg.close();
        });
        list_box.append(&row);
    }
}
