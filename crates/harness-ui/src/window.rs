use std::cell::RefCell;
use std::rc::Rc;

use gtk4::gio;
use gtk4::prelude::*;
use gtk4::{self as gtk, Orientation};
use harness_core::{
    AppConfig, HarnessEvent, HarnessEventReceiver, RepoSummary, TaskSummary, UiCommand,
    UiCommandSender,
};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::secrets;
use crate::widgets::chat_view::ChatView;
use crate::widgets::diff_pane::DiffPane;
use crate::widgets::preferences::{present_preferences_dialog, ConnStatusTarget};
use crate::widgets::sidebar::{prompt_new_task, prompt_open_repo, Sidebar};
use crate::widgets::terminal_drawer::TerminalDrawer;

struct UiState {
    config: AppConfig,
    repos: Vec<RepoSummary>,
    tasks: Vec<TaskSummary>,
    active_task_id: Option<String>,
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
        }));
        let conn_status_target: ConnStatusTarget = Rc::new(RefCell::new(None));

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
        let prefs_btn = gtk::Button::builder()
            .icon_name("preferences-system-symbolic")
            .tooltip_text("Preferences (Ctrl+,)")
            .build();

        header.pack_end(&prefs_btn);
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
            let st_ref = Rc::clone(&state);
            let st_com = Rc::clone(&state);
            DiffPane::new(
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

        let open_prefs = {
            let win = window.clone();
            let st = Rc::clone(&state);
            let tx = cmd_tx.clone();
            let target = Rc::clone(&conn_status_target);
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
                present_preferences_dialog(&win, cfg, active_repo, tx.clone(), Rc::clone(&target));
            }
        };

        {
            let cb = open_prefs.clone();
            prefs_btn.connect_clicked(move |_| cb());
        }

        // Register native GNOME keyboard shortcuts
        register_shortcuts(
            app,
            &window,
            &state,
            &cmd_tx,
            &diff_toggle,
            &term_toggle,
            open_prefs,
            cancel_active,
        );

        // Pump HarnessEvent stream from background Tokio runtime onto the GTK main thread.
        {
            let st = Rc::clone(&state);
            let sb = sidebar.clone();
            let cv = chat_view.clone();
            let dp = diff_pane.clone();
            let td = terminal_drawer.clone();
            let wt = window_title.clone();
            let toasts = toast_overlay.clone();
            let conn_target = Rc::clone(&conn_status_target);

            gtk::glib::MainContext::default().spawn_local(async move {
                while let Ok(event) = ev_rx.recv().await {
                    handle_event(
                        event,
                        &st,
                        &sb,
                        &cv,
                        &dp,
                        &td,
                        &wt,
                        &toasts,
                        &conn_target,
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
fn register_shortcuts(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    state: &Rc<RefCell<UiState>>,
    cmd_tx: &UiCommandSender,
    diff_toggle: &gtk::ToggleButton,
    term_toggle: &gtk::ToggleButton,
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
    act_cancel.connect_activate(move |_, _| cancel_active());
    window.add_action(&act_cancel);
    app.set_accels_for_action("win.cancel-stream", &["Escape"]);
}

#[allow(clippy::too_many_arguments)]
fn handle_event(
    event: HarnessEvent,
    state: &Rc<RefCell<UiState>>,
    sidebar: &Sidebar,
    chat_view: &ChatView,
    diff_pane: &DiffPane,
    terminal_drawer: &TerminalDrawer,
    window_title: &adw::WindowTitle,
    toasts: &adw::ToastOverlay,
    conn_status_target: &ConnStatusTarget,
) {
    match event {
        HarnessEvent::StateSnapshot {
            config,
            approval_mode,
            repos,
            tasks,
        } => {
            {
                let mut s = state.borrow_mut();
                s.config = config.clone();
                s.repos = repos.clone();
                s.tasks = tasks.clone();
            }
            chat_view.update_config_badge(&config, approval_mode);
            sidebar.populate(&repos, &tasks);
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
        HarnessEvent::ThreadLoaded {
            task,
            backend,
            messages,
            tool_calls,
            diff,
        } => {
            let (repos, tasks) = {
                let mut s = state.borrow_mut();
                s.active_task_id = Some(task.id.clone());
                (s.repos.clone(), s.tasks.clone())
            };
            sidebar.set_active_task(Some(&task.id));
            sidebar.populate(&repos, &tasks);
            window_title.set_title(&task.title);
            window_title.set_subtitle(&format!("{} · {}", task.branch_name, backend.short_label()));
            chat_view.load_thread(&messages, &tool_calls);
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
        HarnessEvent::DiffUpdated { task_id, diff } => {
            if state.borrow().active_task_id.as_deref() == Some(task_id.as_str()) {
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
        .tool-card {
            padding: 12px 14px;
            border-radius: 12px;
        }
        .status-pill {
            padding: 2px 8px;
            border-radius: 999px;
            font-weight: 600;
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
