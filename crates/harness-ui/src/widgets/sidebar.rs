use std::cell::RefCell;
use std::rc::Rc;

use gtk4::gio;
use gtk4::prelude::*;
use gtk4::{self as gtk, Align, Orientation};
use harness_core::{RepoSummary, TaskSummary, UiCommand, UiCommandSender};
use libadwaita as adw;
use libadwaita::prelude::*;

#[derive(Clone)]
pub struct Sidebar {
    pub page: adw::NavigationPage,
    window: adw::ApplicationWindow,
    list_box: gtk::ListBox,
    active_task_id: Rc<RefCell<Option<String>>>,
    cmd_tx: UiCommandSender,
}

impl Sidebar {
    pub fn new(window: &adw::ApplicationWindow, cmd_tx: UiCommandSender) -> Self {
        let toolbar = adw::ToolbarView::new();

        let header = adw::HeaderBar::new();
        header.set_title_widget(Some(&adw::WindowTitle::new("Repositories", "")));

        let open_btn = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text("Open Git repository (Ctrl+O)")
            .build();
        {
            let win = window.clone();
            let tx = cmd_tx.clone();
            open_btn.connect_clicked(move |_| {
                prompt_open_repo(&win, tx.clone());
            });
        }
        header.pack_start(&open_btn);
        toolbar.add_top_bar(&header);

        let list_box = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();

        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&list_box)
            .build();
        toolbar.set_content(Some(&scroller));

        let page = adw::NavigationPage::builder()
            .title("Workspaces")
            .child(&toolbar)
            .build();

        Self {
            page,
            window: window.clone(),
            list_box,
            active_task_id: Rc::new(RefCell::new(None)),
            cmd_tx,
        }
    }

    pub fn set_active_task(&self, task_id: Option<&str>) {
        *self.active_task_id.borrow_mut() = task_id.map(str::to_string);
    }

    pub fn populate(&self, repos: &[RepoSummary], tasks: &[TaskSummary]) {
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        if repos.is_empty() {
            let empty = gtk::Label::builder()
                .label("Open a local Git repository\n(Ctrl+O) to start an isolated task.")
                .justify(gtk::Justification::Center)
                .wrap(true)
                .css_classes(["dim-label"])
                .margin_top(36)
                .margin_bottom(36)
                .margin_start(16)
                .margin_end(16)
                .build();
            self.list_box.append(&empty);
            return;
        }

        let active_id = self.active_task_id.borrow().clone();

        for repo in repos {
            let repo_header = gtk::Box::builder()
                .orientation(Orientation::Horizontal)
                .spacing(6)
                .margin_start(12)
                .margin_end(8)
                .margin_top(12)
                .margin_bottom(4)
                .build();

            let name_label = gtk::Label::builder()
                .label(&repo.name)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["heading"])
                .build();
            repo_header.append(&name_label);

            let backend_pill = gtk::Label::builder()
                .label(repo.backend.short_label())
                .valign(Align::Center)
                .css_classes([
                    "caption",
                    "status-pill",
                    if repo.backend.is_podman() {
                        "status-podman"
                    } else {
                        "status-host"
                    },
                ])
                .build();
            repo_header.append(&backend_pill);

            let new_task_btn = gtk::Button::builder()
                .icon_name("list-add-symbolic")
                .tooltip_text("New isolated worktree task (Ctrl+N)")
                .css_classes(["flat", "circular"])
                .build();
            {
                let win = self.window.clone();
                let tx = self.cmd_tx.clone();
                let repo_id = repo.id.clone();
                let default_name = format!(
                    "Task {}",
                    tasks.iter().filter(|t| t.repo_id == repo.id).count() + 1
                );
                new_task_btn.connect_clicked(move |_| {
                    prompt_new_task(&win, repo_id.clone(), &default_name, tx.clone());
                });
            }
            repo_header.append(&new_task_btn);
            self.list_box.append(&repo_header);

            let repo_tasks: Vec<&TaskSummary> =
                tasks.iter().filter(|t| t.repo_id == repo.id).collect();
            for task in repo_tasks {
                let is_active = active_id.as_deref() == Some(task.id.as_str());
                let row_box = gtk::Box::builder()
                    .orientation(Orientation::Horizontal)
                    .spacing(6)
                    .margin_start(12)
                    .margin_end(8)
                    .margin_top(2)
                    .margin_bottom(2)
                    .build();

                let text_col = gtk::Box::builder()
                    .orientation(Orientation::Vertical)
                    .hexpand(true)
                    .build();
                text_col.append(
                    &gtk::Label::builder()
                        .label(&task.title)
                        .xalign(0.0)
                        .ellipsize(gtk::pango::EllipsizeMode::End)
                        .css_classes(if is_active {
                            &["heading"][..]
                        } else {
                            &[][..]
                        })
                        .build(),
                );
                text_col.append(
                    &gtk::Label::builder()
                        .label(&task.branch_name)
                        .xalign(0.0)
                        .ellipsize(gtk::pango::EllipsizeMode::Middle)
                        .css_classes(["caption", "dim-label", "monospace"])
                        .build(),
                );

                let select_btn = gtk::Button::builder()
                    .hexpand(true)
                    .css_classes(if is_active {
                        &["flat", "task-row-active"][..]
                    } else {
                        &["flat"][..]
                    })
                    .child(&text_col)
                    .build();
                {
                    let tx = self.cmd_tx.clone();
                    let tid = task.id.clone();
                    select_btn.connect_clicked(move |_| {
                        let _ = tx.try_send(UiCommand::SelectTask {
                            task_id: tid.clone(),
                        });
                    });
                }
                row_box.append(&select_btn);

                let rm_btn = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text("Remove worktree & task")
                    .valign(Align::Center)
                    .css_classes(["flat", "circular"])
                    .build();
                {
                    let tx = self.cmd_tx.clone();
                    let tid = task.id.clone();
                    rm_btn.connect_clicked(move |_| {
                        let _ = tx.try_send(UiCommand::RemoveTaskWorktree {
                            task_id: tid.clone(),
                        });
                    });
                }
                row_box.append(&rm_btn);

                self.list_box.append(&row_box);
            }
        }
    }
}

pub fn prompt_open_repo(win: &adw::ApplicationWindow, cmd_tx: UiCommandSender) {
    let dialog = gtk::FileDialog::builder()
        .title("Open Git Repository")
        .modal(true)
        .build();
    dialog.select_folder(Some(win), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res {
            if let Some(path) = file.path() {
                let _ = cmd_tx.try_send(UiCommand::OpenRepo { path });
            }
        }
    });
}

pub fn prompt_new_task(
    win: &adw::ApplicationWindow,
    repo_id: String,
    default_title: &str,
    cmd_tx: UiCommandSender,
) {
    let entry = gtk::Entry::builder()
        .text(default_title)
        .placeholder_text("e.g. fix-login-bug")
        .build();

    let dialog = adw::AlertDialog::builder()
        .heading("New Isolated Worktree Task")
        .body("A new Git branch and worktree will be created without modifying your main checkout.")
        .extra_child(&entry)
        .default_response("create")
        .close_response("cancel")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("create", "Create Task");
    dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);

    {
        let dlg = dialog.clone();
        let tx = cmd_tx.clone();
        let rid = repo_id.clone();
        entry.connect_activate(move |e| {
            let title = e.text().to_string();
            let _ = tx.try_send(UiCommand::CreateTask {
                repo_id: rid.clone(),
                title,
                base_ref: None,
            });
            dlg.force_close();
        });
    }

    let entry_c = entry.clone();
    dialog.connect_response(None, move |_, resp| {
        if resp == "create" {
            let title = entry_c.text().to_string();
            let _ = cmd_tx.try_send(UiCommand::CreateTask {
                repo_id: repo_id.clone(),
                title,
                base_ref: None,
            });
        }
    });

    dialog.present(Some(win));
    entry.grab_focus();
    entry.select_region(0, -1);
}
