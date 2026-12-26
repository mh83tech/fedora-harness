use std::cell::RefCell;
use std::rc::Rc;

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
use crate::widgets::preferences::present_preferences_dialog;
use crate::widgets::sidebar::Sidebar;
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
            .tooltip_text("Toggle VTE4 terminal drawer")
            .active(false)
            .build();
        let diff_toggle = gtk::ToggleButton::builder()
            .icon_name("view-dual-symbolic")
            .tooltip_text("Toggle unified diff pane")
            .active(true)
            .build();
        let prefs_btn = gtk::Button::builder()
            .icon_name("preferences-system-symbolic")
            .tooltip_text("Preferences")
            .build();

        header.pack_end(&prefs_btn);
        header.pack_end(&diff_toggle);
        header.pack_end(&term_toggle);

        // Chat view + collapsible bottom VTE4 terminal drawer
        let chat_view_ref: Rc<RefCell<Option<ChatView>>> = Rc::new(RefCell::new(None));
        let chat_view = {
            let tx = cmd_tx.clone();
            let st = Rc::clone(&state);
            let toasts = toast_overlay.clone();
            let cv_ref = Rc::clone(&chat_view_ref);
            ChatView::new(cmd_tx.clone(), move |prompt| {
                let (task_id_opt, preset) = {
                    let s = st.borrow();
                    (s.active_task_id.clone(), s.config.provider_preset)
                };
                let Some(task_id) = task_id_opt else {
                    toasts.add_toast(adw::Toast::new("Open a repository and select a task first."));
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
            })
        };
        *chat_view_ref.borrow_mut() = Some(chat_view.clone());
        chat_view.update_config_badge(&AppConfig::default(), AppConfig::default().default_approval_mode);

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
            let tx = cmd_tx.clone();
            let st = Rc::clone(&state);
            DiffPane::new(move || {
                if let Some(tid) = st.borrow().active_task_id.clone() {
                    let _ = tx.try_send(UiCommand::RefreshDiff { task_id: tid });
                }
            })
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

        // Preferences dialog
        {
            let win = window.clone();
            let st = Rc::clone(&state);
            let tx = cmd_tx.clone();
            prefs_btn.connect_clicked(move |_| {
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
                present_preferences_dialog(&win, cfg, active_repo, tx.clone());
            });
        }

        // Pump HarnessEvent stream from background Tokio runtime onto the GTK main thread.
        {
            let st = Rc::clone(&state);
            let sb = sidebar.clone();
            let cv = chat_view.clone();
            let dp = diff_pane.clone();
            let td = terminal_drawer.clone();
            let wt = window_title.clone();
            let toasts = toast_overlay.clone();

            gtk::glib::MainContext::default().spawn_local(async move {
                while let Ok(event) = ev_rx.recv().await {
                    handle_event(event, &st, &sb, &cv, &dp, &td, &wt, &toasts);
                }
            });
        }

        // Request initial persisted state from harness-core.
        let _ = cmd_tx.try_send(UiCommand::LoadInitialState);

        window
    }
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
            toasts.add_toast(adw::Toast::new(&format!("Worktree ready: {}", task.branch_name)));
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
        HarnessEvent::DiffUpdated {
            task_id,
            unified_diff,
        } => {
            if state.borrow().active_task_id.as_deref() == Some(task_id.as_str()) {
                diff_pane.set_diff(&unified_diff);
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
