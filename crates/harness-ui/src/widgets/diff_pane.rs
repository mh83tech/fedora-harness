use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{self as gtk, Orientation};
use harness_core::{extract_file_diff, DiffSummary};
use libadwaita as adw;
use libadwaita::prelude::*;
use sourceview5::prelude::*;
use sourceview5::{Buffer, LanguageManager, StyleSchemeManager, View};

#[derive(Clone)]
pub struct DiffPane {
    pub root: gtk::Box,
    buffer: Buffer,
    subtitle: gtk::Label,
    files_box: gtk::FlowBox,
    commit_btn: gtk::MenuButton,
    merge_btn: gtk::Button,
    pr_btn: gtk::Button,
    export_btn: gtk::Button,
    revert_btn: gtk::Button,
    copy_btn: gtk::Button,
    summary_state: Rc<RefCell<DiffSummary>>,
    selected_file: Rc<RefCell<Option<String>>>,
    task_title: Rc<RefCell<String>>,
    task_branch: Rc<RefCell<String>>,
}

impl DiffPane {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        window: &adw::ApplicationWindow,
        on_refresh: impl Fn() + 'static,
        on_commit: impl Fn(String) + 'static,
        on_revert_file: impl Fn(String) + 'static,
        on_export_patch: impl Fn() + 'static,
        on_merge: impl Fn() + 'static,
        on_create_pr: impl Fn(String, String, bool) + 'static,
    ) -> Self {
        let root = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .width_request(360)
            .build();

        let task_title = Rc::new(RefCell::new(String::new()));
        let task_branch = Rc::new(RefCell::new(String::new()));

        let header = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(4)
            .margin_start(12)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
            .build();

        let titles = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .hexpand(true)
            .build();
        titles.append(
            &gtk::Label::builder()
                .label("Unified Diff")
                .xalign(0.0)
                .css_classes(["heading"])
                .build(),
        );
        let subtitle = gtk::Label::builder()
            .label("Clean worktree")
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        titles.append(&subtitle);
        header.append(&titles);

        let copy_btn = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text("Copy displayed diff")
            .sensitive(false)
            .css_classes(["flat"])
            .build();
        header.append(&copy_btn);

        let revert_btn = gtk::Button::builder()
            .icon_name("edit-undo-symbolic")
            .tooltip_text("Revert selected file (select a file pill first)")
            .sensitive(false)
            .css_classes(["flat"])
            .build();
        header.append(&revert_btn);

        // Commit Worktree popover
        let pop_box = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(8)
            .margin_start(10)
            .margin_end(10)
            .margin_top(10)
            .margin_bottom(10)
            .width_request(280)
            .build();
        pop_box.append(
            &gtk::Label::builder()
                .label("Commit worktree changes")
                .xalign(0.0)
                .css_classes(["heading"])
                .build(),
        );
        let commit_entry = gtk::Entry::builder()
            .placeholder_text("feat: summarize changes")
            .build();
        let confirm_btn = gtk::Button::builder()
            .label("Commit Branch")
            .css_classes(["suggested-action"])
            .build();
        pop_box.append(&commit_entry);
        pop_box.append(&confirm_btn);

        let popover = gtk::Popover::builder().child(&pop_box).build();
        let commit_btn = gtk::MenuButton::builder()
            .icon_name("document-save-symbolic")
            .tooltip_text("Commit isolated worktree branch")
            .popover(&popover)
            .sensitive(false)
            .css_classes(["flat"])
            .build();

        {
            let entry = commit_entry.clone();
            let pop = popover.clone();
            let cb = Rc::new(on_commit);
            let cb2 = Rc::clone(&cb);
            confirm_btn.connect_clicked(move |_| {
                let msg = entry.text().to_string();
                entry.set_text("");
                pop.popdown();
                cb(msg);
            });
            commit_entry.connect_activate(move |e| {
                let msg = e.text().to_string();
                e.set_text("");
                popover.popdown();
                cb2(msg);
            });
        }
        header.append(&commit_btn);

        // Branch Actions popover: Merge to Base, Create GitHub PR, Export Patch
        let branch_menu_box = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(4)
            .margin_start(6)
            .margin_end(6)
            .margin_top(6)
            .margin_bottom(6)
            .width_request(220)
            .build();

        let merge_btn = gtk::Button::builder()
            .label("Merge to Base Branch…")
            .halign(gtk::Align::Fill)
            .sensitive(false)
            .css_classes(["flat"])
            .build();
        let pr_btn = gtk::Button::builder()
            .label("Create GitHub PR…")
            .halign(gtk::Align::Fill)
            .sensitive(false)
            .css_classes(["flat"])
            .build();
        let export_btn = gtk::Button::builder()
            .label("Export Patch (.patch)")
            .halign(gtk::Align::Fill)
            .sensitive(false)
            .css_classes(["flat"])
            .build();

        for b in [&merge_btn, &pr_btn, &export_btn] {
            if let Some(child) = b.child().and_then(|c| c.downcast::<gtk::Label>().ok()) {
                child.set_xalign(0.0);
            }
            branch_menu_box.append(b);
        }

        let branch_popover = gtk::Popover::builder().child(&branch_menu_box).build();
        let branch_actions_btn = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("Branch actions: Merge, Create PR, Export Patch")
            .popover(&branch_popover)
            .css_classes(["flat"])
            .build();
        header.append(&branch_actions_btn);

        {
            let pop = branch_popover.clone();
            export_btn.connect_clicked(move |_| {
                pop.popdown();
                on_export_patch();
            });
        }
        {
            let pop = branch_popover.clone();
            let win = window.clone();
            let branch_rc = Rc::clone(&task_branch);
            let on_merge = Rc::new(on_merge);
            merge_btn.connect_clicked(move |_| {
                pop.popdown();
                let branch = branch_rc.borrow().clone();
                let dialog = adw::AlertDialog::builder()
                    .heading("Merge to Base Branch?")
                    .body(format!(
                        "Merge committed branch '{branch}' into the main repository checkout's active branch?\n\nRequires a clean main checkout; merge conflicts are aborted cleanly."
                    ))
                    .default_response("cancel")
                    .close_response("cancel")
                    .build();
                dialog.add_response("cancel", "Cancel");
                dialog.add_response("merge", "Merge Branch");
                dialog.set_response_appearance("merge", adw::ResponseAppearance::Suggested);
                let cb = Rc::clone(&on_merge);
                dialog.connect_response(None, move |_, resp| {
                    if resp == "merge" {
                        cb();
                    }
                });
                dialog.present(Some(&win));
            });
        }
        {
            let pop = branch_popover.clone();
            let win = window.clone();
            let title_rc = Rc::clone(&task_title);
            let branch_rc = Rc::clone(&task_branch);
            let on_pr = Rc::new(on_create_pr);
            pr_btn.connect_clicked(move |_| {
                pop.popdown();
                let cur_title = title_rc.borrow().clone();
                let cur_branch = branch_rc.borrow().clone();

                let form = gtk::Box::builder()
                    .orientation(Orientation::Vertical)
                    .spacing(8)
                    .width_request(360)
                    .build();
                let title_entry = gtk::Entry::builder()
                    .text(&cur_title)
                    .placeholder_text("Pull request title")
                    .build();
                let body_view = gtk::TextView::builder()
                    .wrap_mode(gtk::WrapMode::WordChar)
                    .left_margin(6)
                    .right_margin(6)
                    .top_margin(6)
                    .bottom_margin(6)
                    .build();
                let body_buf = body_view.buffer();
                body_buf.set_text(&format!("Changes from Fedora Harness branch `{cur_branch}`."));
                let body_scroller = gtk::ScrolledWindow::builder()
                    .min_content_height(96)
                    .max_content_height(180)
                    .css_classes(["composer-frame"])
                    .child(&body_view)
                    .build();
                let draft_check = gtk::CheckButton::builder()
                    .label("Create as draft PR")
                    .active(false)
                    .build();

                form.append(
                    &gtk::Label::builder()
                        .label("Title")
                        .xalign(0.0)
                        .css_classes(["caption", "dim-label"])
                        .build(),
                );
                form.append(&title_entry);
                form.append(
                    &gtk::Label::builder()
                        .label("Description")
                        .xalign(0.0)
                        .css_classes(["caption", "dim-label"])
                        .build(),
                );
                form.append(&body_scroller);
                form.append(&draft_check);

                let dialog = adw::AlertDialog::builder()
                    .heading("Create GitHub Pull Request")
                    .body(format!(
                        "Push '{cur_branch}' to origin and open a PR using the GitHub CLI (gh)."
                    ))
                    .extra_child(&form)
                    .default_response("create")
                    .close_response("cancel")
                    .build();
                dialog.add_response("cancel", "Cancel");
                dialog.add_response("create", "Create PR");
                dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);

                let cb = Rc::clone(&on_pr);
                let te = title_entry.clone();
                let bb = body_buf.clone();
                let dc = draft_check.clone();
                dialog.connect_response(None, move |_, resp| {
                    if resp == "create" {
                        let start = bb.start_iter();
                        let end = bb.end_iter();
                        let body = bb.text(&start, &end, false).to_string();
                        cb(te.text().to_string(), body, dc.is_active());
                    }
                });
                dialog.present(Some(&win));
                title_entry.grab_focus();
            });
        }

        let refresh_btn = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Refresh diff")
            .css_classes(["flat"])
            .build();
        refresh_btn.connect_clicked(move |_| on_refresh());
        header.append(&refresh_btn);

        root.append(&header);

        let files_box = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .row_spacing(4)
            .column_spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_bottom(8)
            .visible(false)
            .build();
        root.append(&files_box);
        root.append(&gtk::Separator::new(Orientation::Horizontal));

        let lang_mgr = LanguageManager::default();
        let buffer = match lang_mgr.language("diff") {
            Some(lang) => Buffer::with_language(&lang),
            None => Buffer::new(None),
        };
        buffer.set_highlight_syntax(true);

        let style_mgr = adw::StyleManager::default();
        apply_scheme(&buffer, style_mgr.is_dark());
        {
            let buf = buffer.clone();
            style_mgr.connect_dark_notify(move |sm| {
                apply_scheme(&buf, sm.is_dark());
            });
        }

        let view = View::with_buffer(&buffer);
        view.set_editable(false);
        view.set_cursor_visible(false);
        view.set_monospace(true);
        view.set_show_line_numbers(true);
        view.set_left_margin(8);
        view.set_right_margin(8);
        view.set_top_margin(8);
        view.set_bottom_margin(8);

        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&view)
            .build();
        root.append(&scroller);

        let summary_state = Rc::new(RefCell::new(DiffSummary::default()));
        let selected_file: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

        {
            let buf = buffer.clone();
            copy_btn.connect_clicked(move |_| {
                let start = buf.start_iter();
                let end = buf.end_iter();
                let text = buf.text(&start, &end, false);
                if let Some(display) = gtk::gdk::Display::default() {
                    display.clipboard().set_text(&text);
                }
            });
        }

        {
            let win = window.clone();
            let sel = Rc::clone(&selected_file);
            let on_rev = Rc::new(on_revert_file);
            revert_btn.connect_clicked(move |_| {
                let Some(path) = sel.borrow().clone() else {
                    return;
                };
                let dialog = adw::AlertDialog::builder()
                    .heading("Revert File Changes?")
                    .body(format!(
                        "Discard all uncommitted changes to '{path}' in this worktree?"
                    ))
                    .default_response("cancel")
                    .close_response("cancel")
                    .build();
                dialog.add_response("cancel", "Cancel");
                dialog.add_response("revert", "Revert File");
                dialog.set_response_appearance("revert", adw::ResponseAppearance::Destructive);

                let cb = Rc::clone(&on_rev);
                dialog.connect_response(None, move |_, resp| {
                    if resp == "revert" {
                        cb(path.clone());
                    }
                });
                dialog.present(Some(&win));
            });
        }

        let pane = Self {
            root,
            buffer,
            subtitle,
            files_box,
            commit_btn,
            merge_btn,
            pr_btn,
            export_btn,
            revert_btn,
            copy_btn,
            summary_state,
            selected_file,
            task_title,
            task_branch,
        };
        pane.set_diff(&DiffSummary::default());
        pane
    }

    pub fn set_task_context(&self, title: &str, branch: &str) {
        *self.task_title.borrow_mut() = title.to_string();
        *self.task_branch.borrow_mut() = branch.to_string();
    }

    pub fn set_diff(&self, summary: &DiffSummary) {
        *self.summary_state.borrow_mut() = summary.clone();
        // Clear selection if the previously selected file is no longer in the diff.
        if let Some(sel) = self.selected_file.borrow().clone() {
            if !summary.files.iter().any(|f| f.path == sel) {
                *self.selected_file.borrow_mut() = None;
            }
        }
        self.render();
    }

    fn render(&self) {
        while let Some(child) = self.files_box.first_child() {
            self.files_box.remove(&child);
        }

        let summary = self.summary_state.borrow().clone();
        let active_file = self.selected_file.borrow().clone();
        let ahead = summary.branch_status.ahead_commits;
        let has_dirty = !summary.unified_diff.trim().is_empty();
        let ahead_prefix = if ahead > 0 {
            format!(
                "{ahead} commit{} ahead · ",
                if ahead == 1 { "" } else { "s" }
            )
        } else {
            String::new()
        };

        self.merge_btn.set_sensitive(ahead > 0);
        self.pr_btn.set_sensitive(ahead > 0);
        self.export_btn.set_sensitive(has_dirty || ahead > 0);

        if !has_dirty {
            self.buffer.set_text("# Working tree clean — no diff yet.\n");
            self.subtitle
                .set_label(&format!("{ahead_prefix}Clean worktree"));
            self.files_box.set_visible(false);
            self.commit_btn.set_sensitive(false);
            self.revert_btn.set_sensitive(false);
            self.copy_btn.set_sensitive(false);
            return;
        }

        let file_count = summary.files.len();
        self.subtitle.set_label(&format!(
            "{ahead_prefix}{file_count} file{} · +{} -{}",
            if file_count == 1 { "" } else { "s" },
            summary.total_additions,
            summary.total_deletions
        ));
        self.commit_btn.set_sensitive(true);
        self.copy_btn.set_sensitive(true);
        self.revert_btn.set_sensitive(active_file.is_some());

        let shown_diff = match &active_file {
            Some(path) => {
                let slice = extract_file_diff(&summary.unified_diff, path);
                if slice.trim().is_empty() {
                    summary.unified_diff.clone()
                } else {
                    slice
                }
            }
            None => summary.unified_diff.clone(),
        };
        self.buffer.set_text(&shown_diff);

        if !summary.files.is_empty() {
            let all_btn = gtk::Button::builder()
                .label("All files")
                .css_classes(if active_file.is_none() {
                    &["flat", "caption", "status-pill", "file-pill-active"][..]
                } else {
                    &["flat", "caption", "status-pill", "status-host"][..]
                })
                .build();
            {
                let pane = self.clone();
                all_btn.connect_clicked(move |_| {
                    *pane.selected_file.borrow_mut() = None;
                    pane.render();
                });
            }
            self.files_box.insert(&all_btn, -1);

            for f in &summary.files {
                let is_sel = active_file.as_deref() == Some(f.path.as_str());
                let tag = if f.is_untracked { " (new)" } else { "" };
                let btn = gtk::Button::builder()
                    .label(format!("{}{tag}  +{} -{}", f.path, f.additions, f.deletions))
                    .tooltip_text("Click to filter diff to this file")
                    .css_classes(if is_sel {
                        &["flat", "caption", "status-pill", "file-pill-active", "monospace"][..]
                    } else {
                        &["flat", "caption", "status-pill", "status-host", "monospace"][..]
                    })
                    .build();
                let pane = self.clone();
                let path = f.path.clone();
                btn.connect_clicked(move |_| {
                    *pane.selected_file.borrow_mut() = Some(path.clone());
                    pane.render();
                });
                self.files_box.insert(&btn, -1);
            }
            self.files_box.set_visible(true);
        } else {
            self.files_box.set_visible(false);
        }
    }
}

fn apply_scheme(buffer: &Buffer, dark: bool) {
    let scheme_mgr = StyleSchemeManager::default();
    let preferred = if dark { "Adwaita-dark" } else { "Adwaita" };
    if let Some(scheme) = scheme_mgr.scheme(preferred) {
        buffer.set_style_scheme(Some(&scheme));
    }
}
