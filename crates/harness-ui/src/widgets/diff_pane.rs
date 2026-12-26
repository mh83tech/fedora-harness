use gtk4::prelude::*;
use gtk4::{self as gtk, Orientation};
use libadwaita as adw;
use sourceview5::prelude::*;
use sourceview5::{Buffer, LanguageManager, StyleSchemeManager, View};

#[derive(Clone)]
pub struct DiffPane {
    pub root: gtk::Box,
    buffer: Buffer,
    subtitle: gtk::Label,
}

impl DiffPane {
    pub fn new(on_refresh: impl Fn() + 'static) -> Self {
        let root = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .width_request(340)
            .build();

        let header = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(8)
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
            .label("No changes")
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        titles.append(&subtitle);
        header.append(&titles);

        let refresh_btn = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Refresh diff")
            .css_classes(["flat"])
            .build();
        refresh_btn.connect_clicked(move |_| on_refresh());
        header.append(&refresh_btn);

        root.append(&header);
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
        };
        pane.set_diff("");
        pane
    }

    pub fn set_diff(&self, unified_diff: &str) {
        if unified_diff.trim().is_empty() {
            self.buffer.set_text("# Working tree clean — no diff yet.\n");
            self.subtitle.set_label("Clean worktree");
        } else {
            self.buffer.set_text(unified_diff);
            let lines = unified_diff.lines().count();
            self.subtitle.set_label(&format!("{lines} lines"));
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
