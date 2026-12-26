use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{self as gtk, Align, Orientation};
use harness_core::{
    AppConfig, ApprovalMode, ChatMessage, MessageRole, ToolCallOutcome, ToolCallRecord,
    ToolCallRequest, UiCommand, UiCommandSender,
};

use crate::widgets::tool_card::ToolCard;

#[derive(Clone)]
pub struct ChatView {
    pub root: gtk::Box,
    scroller: gtk::ScrolledWindow,
    messages_box: gtk::Box,
    entry: gtk::Entry,
    send_btn: gtk::Button,
    approval_dropdown: gtk::DropDown,
    provider_pill: gtk::Label,
    streaming_labels: Rc<RefCell<HashMap<String, gtk::Label>>>,
    tool_cards: Rc<RefCell<HashMap<String, ToolCard>>>,
    suppress_mode_signal: Rc<RefCell<bool>>,
    cmd_tx: UiCommandSender,
}

impl ChatView {
    pub fn new(cmd_tx: UiCommandSender, on_send: impl Fn(String) + 'static) -> Self {
        let on_send = Rc::new(on_send);
        let root = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();

        let messages_box = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(12)
            .margin_start(20)
            .margin_end(20)
            .margin_top(16)
            .margin_bottom(16)
            .build();

        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&messages_box)
            .build();
        root.append(&scroller);

        root.append(&gtk::Separator::new(Orientation::Horizontal));

        let composer_outer = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(8)
            .margin_start(16)
            .margin_end(16)
            .margin_top(10)
            .margin_bottom(12)
            .build();

        let input_row = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(8)
            .build();

        let entry = gtk::Entry::builder()
            .placeholder_text("Ask Fedora Harness to inspect, patch, or run tests…")
            .hexpand(true)
            .build();

        let send_btn = gtk::Button::builder()
            .label("Send")
            .css_classes(["suggested-action"])
            .build();

        {
            let e = entry.clone();
            let cb = Rc::clone(&on_send);
            send_btn.connect_clicked(move |_| {
                let text = e.text().to_string();
                if !text.trim().is_empty() {
                    e.set_text("");
                    cb(text);
                }
            });
        }
        {
            let cb = Rc::clone(&on_send);
            entry.connect_activate(move |e| {
                let text = e.text().to_string();
                if !text.trim().is_empty() {
                    e.set_text("");
                    cb(text);
                }
            });
        }

        input_row.append(&entry);
        input_row.append(&send_btn);
        composer_outer.append(&input_row);

        let meta_row = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(10)
            .build();

        let mode_labels = gtk::StringList::new(&[
            ApprovalMode::ReadOnly.display_name(),
            ApprovalMode::RequireApproval.display_name(),
            ApprovalMode::AutoApprove.display_name(),
        ]);
        let approval_dropdown = gtk::DropDown::builder()
            .model(&mode_labels)
            .selected(ApprovalMode::RequireApproval.index())
            .tooltip_text("Tool execution approval policy")
            .build();

        let suppress_mode_signal = Rc::new(RefCell::new(false));
        {
            let tx = cmd_tx.clone();
            let suppress = Rc::clone(&suppress_mode_signal);
            approval_dropdown.connect_selected_notify(move |dd| {
                if *suppress.borrow() {
                    return;
                }
                let mode = ApprovalMode::from_index(dd.selected());
                let _ = tx.try_send(UiCommand::SetApprovalMode { mode });
            });
        }

        meta_row.append(
            &gtk::Label::builder()
                .label("Policy:")
                .css_classes(["caption", "dim-label"])
                .build(),
        );
        meta_row.append(&approval_dropdown);

        let spacer = gtk::Box::builder().hexpand(true).build();
        meta_row.append(&spacer);

        let provider_pill = gtk::Label::builder()
            .label("Fireworks AI · deepseek-v4p1-flash-1214-flex")
            .valign(Align::Center)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .css_classes(["caption", "dim-label", "monospace"])
            .build();
        meta_row.append(&provider_pill);

        composer_outer.append(&meta_row);
        root.append(&composer_outer);

        let view = Self {
            root,
            scroller,
            messages_box,
            entry,
            send_btn,
            approval_dropdown,
            provider_pill,
            streaming_labels: Rc::new(RefCell::new(HashMap::new())),
            tool_cards: Rc::new(RefCell::new(HashMap::new())),
            suppress_mode_signal,
            cmd_tx,
        };
        view.show_welcome();
        view
    }

    pub fn show_welcome(&self) {
        self.clear();
        let box_w = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(8)
            .halign(Align::Center)
            .valign(Align::Center)
            .margin_top(64)
            .build();
        box_w.append(
            &gtk::Label::builder()
                .label("Fedora Harness")
                .css_classes(["title-1"])
                .build(),
        );
        box_w.append(
            &gtk::Label::builder()
                .label(
                    "Open a local Git repository from the sidebar to spin up an isolated worktree.\n\
                     Tip: switch Provider to \"Offline Mock (Demo)\" in Preferences to test streaming \
                     and Accept/Reject diff cards without an API key.",
                )
                .justify(gtk::Justification::Center)
                .wrap(true)
                .css_classes(["dim-label"])
                .build(),
        );
        self.messages_box.append(&box_w);
    }

    pub fn clear(&self) {
        while let Some(child) = self.messages_box.first_child() {
            self.messages_box.remove(&child);
        }
        self.streaming_labels.borrow_mut().clear();
        self.tool_cards.borrow_mut().clear();
    }

    pub fn update_config_badge(&self, config: &AppConfig, mode: ApprovalMode) {
        let model_short = config
            .model
            .rsplit('/')
            .next()
            .unwrap_or(&config.model);
        let label = format!("{} · {}", config.provider_preset.display_name(), model_short);
        self.provider_pill.set_label(&label);

        *self.suppress_mode_signal.borrow_mut() = true;
        self.approval_dropdown.set_selected(mode.index());
        *self.suppress_mode_signal.borrow_mut() = false;
    }

    pub fn set_busy(&self, busy: bool) {
        self.send_btn.set_sensitive(!busy);
    }

    pub fn load_thread(&self, messages: &[ChatMessage], tool_calls: &[ToolCallRecord]) {
        self.clear();
        if messages.is_empty() && tool_calls.is_empty() {
            self.messages_box.append(
                &gtk::Label::builder()
                    .label("New isolated worktree ready. Send a prompt below to begin.")
                    .halign(Align::Center)
                    .css_classes(["dim-label"])
                    .margin_top(48)
                    .build(),
            );
            return;
        }
        for msg in messages {
            self.append_message(msg.role, &msg.content, Some(&msg.id));
        }
        for rec in tool_calls {
            let card = ToolCard::from_record(rec, self.cmd_tx.clone());
            self.messages_box.append(&card.root);
            self.tool_cards
                .borrow_mut()
                .insert(rec.call_id.clone(), card);
        }
        self.scroll_to_bottom();
    }

    pub fn append_user_message(&self, content: &str) {
        self.append_message(MessageRole::User, content, None);
        self.scroll_to_bottom();
    }

    pub fn append_text_delta(&self, message_id: &str, delta: &str) {
        let mut map = self.streaming_labels.borrow_mut();
        if let Some(label) = map.get(message_id) {
            let mut text = label.text().to_string();
            text.push_str(delta);
            label.set_text(&text);
        } else {
            let label = self.append_message_inner(MessageRole::Assistant, delta);
            map.insert(message_id.to_string(), label);
        }
        drop(map);
        self.scroll_to_bottom();
    }

    pub fn append_tool_request(&self, req: &ToolCallRequest) {
        let card = ToolCard::from_request(req, self.cmd_tx.clone());
        self.messages_box.append(&card.root);
        self.tool_cards
            .borrow_mut()
            .insert(req.call_id.clone(), card);
        self.scroll_to_bottom();
    }

    pub fn apply_tool_outcome(&self, outcome: &ToolCallOutcome) {
        if let Some(card) = self.tool_cards.borrow().get(&outcome.call_id) {
            card.apply_outcome(outcome);
        }
        self.scroll_to_bottom();
    }

    pub fn append_error_notice(&self, context: &str, message: &str) {
        let label = gtk::Label::builder()
            .label(format!("Error ({context}): {message}"))
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["error-banner"])
            .build();
        self.messages_box.append(&label);
        self.scroll_to_bottom();
    }

    pub fn focus_composer(&self) {
        self.entry.grab_focus();
    }

    fn append_message(&self, role: MessageRole, content: &str, id: Option<&str>) {
        let label = self.append_message_inner(role, content);
        if let (Some(mid), MessageRole::Assistant) = (id, role) {
            self.streaming_labels
                .borrow_mut()
                .insert(mid.to_string(), label);
        }
    }

    fn append_message_inner(&self, role: MessageRole, content: &str) -> gtk::Label {
        let is_user = role == MessageRole::User;
        let bubble = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(4)
            .halign(if is_user { Align::End } else { Align::Fill })
            .css_classes(if is_user {
                &["message-bubble", "message-user"][..]
            } else {
                &["message-bubble", "message-assistant"][..]
            })
            .build();

        let role_label = gtk::Label::builder()
            .label(if is_user { "You" } else { "Fedora Harness" })
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        bubble.append(&role_label);

        let body = gtk::Label::builder()
            .label(content)
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .build();
        bubble.append(&body);

        self.messages_box.append(&bubble);
        body
    }

    fn scroll_to_bottom(&self) {
        let adj = self.scroller.vadjustment();
        gtk::glib::idle_add_local_once(move || {
            let max = (adj.upper() - adj.page_size()).max(0.0);
            adj.set_value(max);
        });
    }
}
