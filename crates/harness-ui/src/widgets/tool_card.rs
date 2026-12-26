use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{self as gtk, Align, Orientation};
use harness_core::{
    parse_unified_diff_hunks, ToolCallOutcome, ToolCallRecord, ToolCallRequest, UiCommand,
    UiCommandSender,
};

#[derive(Clone)]
pub struct ToolCard {
    pub root: gtk::Box,
    status_badge: gtk::Label,
    accept_btn: gtk::Button,
    reject_btn: gtk::Button,
    actions_row: gtk::Box,
    hunk_checks: Rc<RefCell<Vec<(usize, gtk::CheckButton)>>>,
    output_label: gtk::Label,
    output_expander: gtk::Expander,
}

impl ToolCard {
    pub fn from_request(req: &ToolCallRequest, cmd_tx: UiCommandSender) -> Self {
        let args_pretty =
            serde_json::to_string_pretty(&req.arguments).unwrap_or_else(|_| "{}".to_string());
        Self::build(
            &req.call_id,
            &req.tool_name,
            &req.summary,
            &args_pretty,
            req.preview_diff.as_deref(),
            "Pending",
            None,
            true,
            cmd_tx,
        )
    }

    pub fn from_record(rec: &ToolCallRecord, cmd_tx: UiCommandSender) -> Self {
        let is_pending = rec.status == "pending";
        let args_pretty = serde_json::from_str::<serde_json::Value>(&rec.arguments_json)
            .and_then(|v| serde_json::to_string_pretty(&v))
            .unwrap_or_else(|_| rec.arguments_json.clone());
        let label = match rec.status.as_str() {
            "completed" => "Completed",
            "approved" => "Approved",
            "rejected" => "Rejected",
            "denied" => "Denied",
            "failed" => "Failed",
            _ => "Pending",
        };
        Self::build(
            &rec.call_id,
            &rec.tool_name,
            &rec.summary,
            &args_pretty,
            rec.preview_diff.as_deref(),
            label,
            rec.output.as_deref(),
            is_pending,
            cmd_tx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        call_id: &str,
        tool_name: &str,
        summary: &str,
        args_pretty: &str,
        preview_diff: Option<&str>,
        status_text: &str,
        output_text: Option<&str>,
        show_actions: bool,
        cmd_tx: UiCommandSender,
    ) -> Self {
        let root = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(8)
            .css_classes(["card", "tool-card"])
            .margin_top(4)
            .margin_bottom(4)
            .build();

        let header = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(8)
            .build();

        let icon_name = match tool_name {
            "apply_patch" => "document-edit-symbolic",
            "run_command" => "utilities-terminal-symbolic",
            "search_files" => "system-search-symbolic",
            _ => "text-x-generic-symbolic",
        };
        let icon = gtk::Image::from_icon_name(icon_name);
        header.append(&icon);

        let title = gtk::Label::builder()
            .label(summary)
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .css_classes(["heading"])
            .build();
        header.append(&title);

        let status_badge = gtk::Label::builder()
            .label(status_text)
            .valign(Align::Center)
            .css_classes(["caption", "status-pill", status_css_class(status_text)])
            .build();
        header.append(&status_badge);

        root.append(&header);

        let tool_meta = gtk::Label::builder()
            .label(format!("Tool: {tool_name}"))
            .xalign(0.0)
            .css_classes(["dim-label", "caption", "monospace"])
            .build();
        root.append(&tool_meta);

        let args_label = gtk::Label::builder()
            .label(args_pretty)
            .xalign(0.0)
            .selectable(true)
            .wrap(true)
            .css_classes(["monospace", "caption"])
            .margin_top(4)
            .build();
        let args_expander = gtk::Expander::builder()
            .label("Arguments")
            .expanded(false)
            .child(&args_label)
            .build();
        root.append(&args_expander);

        let hunk_checks: Rc<RefCell<Vec<(usize, gtk::CheckButton)>>> =
            Rc::new(RefCell::new(Vec::new()));

        let reject_btn = gtk::Button::builder()
            .label("Reject")
            .css_classes(["destructive-action"])
            .build();
        let accept_btn = gtk::Button::builder()
            .label("Accept")
            .css_classes(["suggested-action"])
            .build();

        if show_actions && tool_name == "apply_patch" {
            if let Some(diff_text) = preview_diff {
                let hunks = parse_unified_diff_hunks(diff_text);
                if !hunks.is_empty() {
                    let total_hunks = hunks.len();
                    let hunks_box = gtk::Box::builder()
                        .orientation(Orientation::Vertical)
                        .spacing(6)
                        .margin_top(4)
                        .build();

                    for h in &hunks {
                        let item = gtk::Box::builder()
                            .orientation(Orientation::Vertical)
                            .spacing(2)
                            .css_classes(["hunk-preview"])
                            .build();
                        let check_label = format!(
                            "{}  {}  (+{} -{})",
                            h.file_path, h.header, h.additions, h.deletions
                        );
                        let check = gtk::CheckButton::builder()
                            .label(check_label)
                            .active(true)
                            .css_classes(["caption", "monospace"])
                            .build();
                        let preview_lines: Vec<&str> = h.body.lines().take(10).collect();
                        let mut preview_str = preview_lines.join("\n");
                        if h.body.lines().count() > 10 {
                            preview_str.push_str("\n…");
                        }
                        let preview_lbl = gtk::Label::builder()
                            .label(preview_str)
                            .xalign(0.0)
                            .selectable(true)
                            .wrap(true)
                            .css_classes(["monospace", "caption", "dim-label"])
                            .margin_start(22)
                            .build();
                        item.append(&check);
                        item.append(&preview_lbl);
                        hunks_box.append(&item);
                        hunk_checks.borrow_mut().push((h.index, check));
                    }

                    // Update Accept button label and sensitivity whenever any hunk checkbox toggles.
                    let checks_ref = Rc::clone(&hunk_checks);
                    let accept_ref = accept_btn.clone();
                    let update_accept_label = Rc::new(move || {
                        let list = checks_ref.borrow();
                        let checked = list.iter().filter(|(_, cb)| cb.is_active()).count();
                        if checked == total_hunks {
                            accept_ref.set_label(if total_hunks > 1 {
                                "Accept All"
                            } else {
                                "Accept"
                            });
                            accept_ref.set_sensitive(true);
                        } else if checked == 0 {
                            accept_ref.set_label(&format!("Accept (0/{total_hunks})"));
                            accept_ref.set_sensitive(false);
                        } else {
                            accept_ref.set_label(&format!("Accept ({checked}/{total_hunks})"));
                            accept_ref.set_sensitive(true);
                        }
                    });
                    if total_hunks > 1 {
                        accept_btn.set_label("Accept All");
                    }
                    for (_, cb) in hunk_checks.borrow().iter() {
                        let updater = Rc::clone(&update_accept_label);
                        cb.connect_toggled(move |_| updater());
                    }

                    let expander = gtk::Expander::builder()
                        .label(format!("Patch Hunks ({total_hunks})"))
                        .expanded(total_hunks > 1)
                        .child(&hunks_box)
                        .build();
                    root.append(&expander);
                }
            }
        }

        let output_label = gtk::Label::builder()
            .label(output_text.unwrap_or(""))
            .xalign(0.0)
            .selectable(true)
            .wrap(true)
            .css_classes(["monospace", "caption"])
            .margin_top(4)
            .build();
        let output_expander = gtk::Expander::builder()
            .label("Output")
            .expanded(false)
            .visible(output_text.is_some())
            .child(&output_label)
            .build();
        root.append(&output_expander);

        let actions_row = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(8)
            .halign(Align::End)
            .visible(show_actions)
            .build();

        {
            let tx = cmd_tx.clone();
            let id = call_id.to_string();
            let accept_c = accept_btn.clone();
            let reject_c = reject_btn.clone();
            let badge = status_badge.clone();
            let checks = Rc::clone(&hunk_checks);
            accept_btn.connect_clicked(move |_| {
                accept_c.set_sensitive(false);
                reject_c.set_sensitive(false);
                let list = checks.borrow();
                let selected_hunks = if !list.is_empty() {
                    let chosen: Vec<usize> = list
                        .iter()
                        .filter(|(_, cb)| cb.is_active())
                        .map(|(idx, _)| *idx)
                        .collect();
                    for (_, cb) in list.iter() {
                        cb.set_sensitive(false);
                    }
                    if chosen.len() == list.len() {
                        None
                    } else {
                        Some(chosen)
                    }
                } else {
                    None
                };
                drop(list);

                badge.set_label("Approved");
                badge.set_css_classes(&["caption", "status-pill", "status-approved"]);
                let _ = tx.try_send(UiCommand::ResolveToolCall {
                    call_id: id.clone(),
                    approved: true,
                    selected_hunks,
                });
            });
        }
        {
            let tx = cmd_tx;
            let id = call_id.to_string();
            let accept_c = accept_btn.clone();
            let reject_c = reject_btn.clone();
            let badge = status_badge.clone();
            let checks = Rc::clone(&hunk_checks);
            reject_btn.connect_clicked(move |_| {
                accept_c.set_sensitive(false);
                reject_c.set_sensitive(false);
                for (_, cb) in checks.borrow().iter() {
                    cb.set_sensitive(false);
                }
                badge.set_label("Rejected");
                badge.set_css_classes(&["caption", "status-pill", "status-rejected"]);
                let _ = tx.try_send(UiCommand::ResolveToolCall {
                    call_id: id.clone(),
                    approved: false,
                    selected_hunks: None,
                });
            });
        }

        actions_row.append(&reject_btn);
        actions_row.append(&accept_btn);
        root.append(&actions_row);

        Self {
            root,
            status_badge,
            accept_btn,
            reject_btn,
            actions_row,
            hunk_checks,
            output_label,
            output_expander,
        }
    }

    pub fn append_output_chunk(&self, chunk: &str) {
        const MAX_PREVIEW_BYTES: usize = 32 * 1024;
        self.status_badge.set_label("Running");
        self.status_badge
            .set_css_classes(&["caption", "status-pill", "status-pending"]);

        let mut text = self.output_label.text().to_string();
        if text.len() < MAX_PREVIEW_BYTES {
            let remaining = MAX_PREVIEW_BYTES - text.len();
            if chunk.len() > remaining {
                let mut end = remaining;
                while end > 0 && !chunk.is_char_boundary(end) {
                    end -= 1;
                }
                text.push_str(&chunk[..end]);
                text.push_str("\n…[live preview capped at 32 KiB]");
            } else {
                text.push_str(chunk);
            }
            self.output_label.set_label(&text);
        }
        self.output_expander.set_visible(true);
        self.output_expander.set_expanded(true);
    }

    pub fn apply_outcome(&self, outcome: &ToolCallOutcome) {
        self.accept_btn.set_sensitive(false);
        self.reject_btn.set_sensitive(false);
        for (_, cb) in self.hunk_checks.borrow().iter() {
            cb.set_sensitive(false);
        }
        self.actions_row.set_visible(false);

        let status_text = if !outcome.approved {
            "Rejected"
        } else if outcome.success {
            "Completed"
        } else {
            "Failed"
        };
        self.status_badge.set_label(status_text);
        self.status_badge.set_css_classes(&[
            "caption",
            "status-pill",
            status_css_class(status_text),
        ]);

        self.output_label.set_label(&outcome.output);
        self.output_expander.set_visible(true);
    }
}

fn status_css_class(status: &str) -> &'static str {
    match status {
        "Completed" | "Approved" => "status-approved",
        "Rejected" | "Denied" | "Failed" => "status-rejected",
        _ => "status-pending",
    }
}
