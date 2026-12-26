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
    filter_query: Rc<RefCell<String>>,
    repos_cache: Rc<RefCell<Vec<RepoSummary>>>,
    tasks_cache: Rc<RefCell<Vec<TaskSummary>>>,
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

        let body = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(4)
            .build();

        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text("Filter repos, tasks, branches…")
            .margin_start(8)
            .margin_end(8)
            .margin_top(6)
            .margin_bottom(4)
            .build();
        body.append(&search_entry);

        let list_box = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();

        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&list_box)
            .build();
        body.append(&scroller);

        toolbar.set_content(Some(&body));

        let page = adw::NavigationPage::builder()
            .title("Workspaces")
            .child(&toolbar)
            .build();

        let sidebar = Self {
            page,
            window: window.clone(),
            list_box,
            active_task_id: Rc::new(RefCell::new(None)),
            filter_query: Rc::new(RefCell::new(String::new())),
            repos_cache: Rc::new(RefCell::new(Vec::new())),
            tasks_cache: Rc::new(RefCell::new(Vec::new())),
            cmd_tx,
        };

        {
            let sb = sidebar.clone();
            search_entry.connect_search_changed(move |e| {
                *sb.filter_query.borrow_mut() = e.text().to_string().to_ascii_lowercase();
                sb.render();
            });
        }

        sidebar
    }

    pub fn set_active_task(&self, task_id: Option<&str>) {
        *self.active_task_id.borrow_mut() = task_id.map(str::to_string);
    }

    pub fn populate(&self, repos: &[RepoSummary], tasks: &[TaskSummary]) {
        *self.repos_cache.borrow_mut() = repos.to_vec();
        *self.tasks_cache.borrow_mut() = tasks.to_vec();
        self.render();
    }

    fn render(&self) {
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        let repos = self.repos_cache.borrow().clone();
        let tasks = self.tasks_cache.borrow().clone();
        let query = self.filter_query.borrow().clone();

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
        let mut shown_any = false;

        for repo in &repos {
            let repo_matches = query.is_empty() || repo.name.to_ascii_lowercase().contains(&query);
            let repo_tasks: Vec<&TaskSummary> = tasks
                .iter()
                .filter(|t| t.repo_id == repo.id)
                .filter(|t| {
                    repo_matches
                        || t.title.to_ascii_lowercase().contains(&query)
                        || t.branch_name.to_ascii_lowercase().contains(&query)
                })
                .collect();

            if !repo_matches && repo_tasks.is_empty() {
                continue;
            }
            shown_any = true;

            let repo_header = gtk::Box::builder()
                .orientation(Orientation::Horizontal)
                .spacing(4)
                .margin_start(12)
                .margin_end(6)
                .margin_top(10)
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

            let remove_repo_btn = gtk::Button::builder()
                .icon_name("window-close-symbolic")
                .tooltip_text("Remove repository from sidebar (keeps files on disk)")
                .css_classes(["flat", "circular"])
                .build();
            {
                let win = self.window.clone();
                let tx = self.cmd_tx.clone();
                let repo_id = repo.id.clone();
                let repo_name = repo.name.clone();
                remove_repo_btn.connect_clicked(move |_| {
                    prompt_remove_repo(&win, repo_id.clone(), &repo_name, tx.clone());
                });
            }
            repo_header.append(&remove_repo_btn);
            self.list_box.append(&repo_header);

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

                let rename_btn = gtk::Button::builder()
                    .icon_name("document-edit-symbolic")
                    .tooltip_text("Rename task")
                    .valign(Align::Center)
                    .css_classes(["flat", "circular"])
                    .build();
                {
                    let win = self.window.clone();
                    let tx = self.cmd_tx.clone();
                    let tid = task.id.clone();
                    let cur_title = task.title.clone();
                    rename_btn.connect_clicked(move |_| {
                        prompt_rename_task(&win, tid.clone(), &cur_title, tx.clone());
                    });
                }
                row_box.append(&rename_btn);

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

        if !shown_any {
            self.list_box.append(
                &gtk::Label::builder()
                    .label("No matching repositories or tasks.")
                    .wrap(true)
                    .justify(gtk::Justification::Center)
                    .css_classes(["dim-label", "caption"])
                    .margin_top(24)
                    .margin_start(12)
                    .margin_end(12)
                    .build(),
            );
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

fn prompt_remove_repo(
    win: &adw::ApplicationWindow,
    repo_id: String,
    repo_name: &str,
    cmd_tx: UiCommandSender,
) {
    let dialog = adw::AlertDialog::builder()
        .heading("Remove from Sidebar?")
        .body(format!(
            "Untrack '{repo_name}' and its saved threads from Fedora Harness? Files and Git worktrees on disk will NOT be deleted."
        ))
        .default_response("cancel")
        .close_response("cancel")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("remove", "Remove");
    dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);

    dialog.connect_response(None, move |_, resp| {
        if resp == "remove" {
            let _ = cmd_tx.try_send(UiCommand::RemoveRepo {
                repo_id: repo_id.clone(),
            });
        }
    });
    dialog.present(Some(win));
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

fn prompt_rename_task(
    win: &adw::ApplicationWindow,
    task_id: String,
    current_title: &str,
    cmd_tx: UiCommandSender,
) {
    let entry = gtk::Entry::builder()
        .text(current_title)
        .placeholder_text("Task name")
        .build();

    let dialog = adw::AlertDialog::builder()
        .heading("Rename Task")
        .body("Update the display title for this task thread.")
        .extra_child(&entry)
        .default_response("rename")
        .close_response("cancel")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("rename", "Rename");
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);

    {
        let dlg = dialog.clone();
        let tx = cmd_tx.clone();
        let tid = task_id.clone();
        entry.connect_activate(move |e| {
            let title = e.text().to_string();
            if !title.trim().is_empty() {
                let _ = tx.try_send(UiCommand::RenameTask {
                    task_id: tid.clone(),
                    title,
                });
            }
            dlg.force_close();
        });
    }

    let entry_c = entry.clone();
    dialog.connect_response(None, move |_, resp| {
        if resp == "rename" {
            let title = entry_c.text().to_string();
            if !title.trim().is_empty() {
                let _ = cmd_tx.try_send(UiCommand::RenameTask {
                    task_id: task_id.clone(),
                    title,
                });
            }
        }
    });

    dialog.present(Some(win));
    entry.grab_focus();
    entry.select_region(0, -1);
}
