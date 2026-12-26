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
    export_btn: gtk::Button,
    revert_btn: gtk::Button,
    copy_btn: gtk::Button,
    summary_state: Rc<RefCell<DiffSummary>>,
    selected_file: Rc<RefCell<Option<String>>>,
}

impl DiffPane {
    pub fn new(
        window: &adw::ApplicationWindow,
        on_refresh: impl Fn() + 'static,
        on_commit: impl Fn(String) + 'static,
        on_revert_file: impl Fn(String) + 'static,
        on_export_patch: impl Fn() + 'static,
    ) -> Self {
        let root = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .width_request(360)
            .build();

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

        let export_btn = gtk::Button::builder()
            .icon_name("document-send-symbolic")
            .tooltip_text("Export branch patch (.patch)")
            .sensitive(false)
            .css_classes(["flat"])
            .build();
        export_btn.connect_clicked(move |_| on_export_patch());
        header.append(&export_btn);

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
            export_btn,
            revert_btn,
            copy_btn,
            summary_state,
            selected_file,
        };
        pane.set_diff(&DiffSummary::default());
        pane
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
