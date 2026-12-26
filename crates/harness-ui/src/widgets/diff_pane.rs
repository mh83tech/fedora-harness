use gtk4::prelude::*;
use gtk4::{self as gtk, Orientation};
use harness_core::DiffSummary;
use libadwaita as adw;
use sourceview5::prelude::*;
use sourceview5::{Buffer, LanguageManager, StyleSchemeManager, View};

#[derive(Clone)]
pub struct DiffPane {
    pub root: gtk::Box,
    buffer: Buffer,
    subtitle: gtk::Label,
    files_box: gtk::FlowBox,
    commit_btn: gtk::MenuButton,
}

impl DiffPane {
    pub fn new(
        on_refresh: impl Fn() + 'static,
        on_commit: impl Fn(String) + 'static,
    ) -> Self {
        let root = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .width_request(360)
            .build();

        let header = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(6)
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
            let cb = std::rc::Rc::new(on_commit);
            let cb2 = std::rc::Rc::clone(&cb);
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

        let pane = Self {
            root,
            buffer,
            subtitle,
            files_box,
            commit_btn,
        };
        pane.set_diff(&DiffSummary::default());
        pane
    }

    pub fn set_diff(&self, summary: &DiffSummary) {
        while let Some(child) = self.files_box.first_child() {
            self.files_box.remove(&child);
        }

        if summary.unified_diff.trim().is_empty() {
            self.buffer.set_text("# Working tree clean — no diff yet.\n");
            self.subtitle.set_label("Clean worktree");
            self.files_box.set_visible(false);
            self.commit_btn.set_sensitive(false);
        } else {
            self.buffer.set_text(&summary.unified_diff);
            let file_count = summary.files.len();
            self.subtitle.set_label(&format!(
                "{file_count} file{} · +{} -{}",
                if file_count == 1 { "" } else { "s" },
                summary.total_additions,
                summary.total_deletions
            ));
            self.commit_btn.set_sensitive(true);

            for f in &summary.files {
                let tag = if f.is_untracked { " (new)" } else { "" };
                let pill = gtk::Label::builder()
                    .label(format!("{}{tag}  +{} -{}", f.path, f.additions, f.deletions))
                    .css_classes(["caption", "status-pill", "status-host", "monospace"])
                    .build();
                self.files_box.insert(&pill, -1);
            }
            self.files_box.set_visible(!summary.files.is_empty());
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
