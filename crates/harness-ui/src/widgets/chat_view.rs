use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::gdk::{Key, ModifierType};
use gtk4::prelude::*;
use gtk4::{self as gtk, Align, Orientation};
use harness_core::{
    AppConfig, ApprovalMode, ChatMessage, MessageRole, TokenUsage, ToolCallOutcome, ToolCallRecord,
    ToolCallRequest, UiCommand, UiCommandSender,
};

use crate::widgets::tool_card::ToolCard;

#[derive(Clone)]
struct AssistantMsgWidgets {
    content_box: gtk::Box,
    body_text: Rc<RefCell<String>>,
    live_label: gtk::Label,
    reasoning_expander: gtk::Expander,
    reasoning_label: gtk::Label,
}

#[derive(Clone)]
pub struct ChatView {
    pub root: gtk::Box,
    scroller: gtk::ScrolledWindow,
    messages_box: gtk::Box,
    text_view: gtk::TextView,
    text_buffer: gtk::TextBuffer,
    send_btn: gtk::Button,
    stop_btn: gtk::Button,
    approval_dropdown: gtk::DropDown,
    context_pill: gtk::Label,
    usage_pill: gtk::Label,
    provider_pill: gtk::Label,
    assistant_msgs: Rc<RefCell<HashMap<String, AssistantMsgWidgets>>>,
    tool_cards: Rc<RefCell<HashMap<String, ToolCard>>>,
    suppress_mode_signal: Rc<RefCell<bool>>,
    cmd_tx: UiCommandSender,
}

impl ChatView {
    pub fn new(
        cmd_tx: UiCommandSender,
        on_send: impl Fn(String) + 'static,
        on_cancel: impl Fn() + 'static,
    ) -> Self {
        let on_send = Rc::new(on_send);
        let prompt_history: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let history_idx: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));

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
            .valign(Align::End)
            .build();

        let text_view = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .left_margin(10)
            .right_margin(10)
            .top_margin(8)
            .bottom_margin(8)
            .hexpand(true)
            .build();
        let text_buffer = text_view.buffer();

        let placeholder = gtk::Label::builder()
            .label("Ask Fedora Harness… (Enter to send, Shift+Enter for newline, /help for commands)")
            .xalign(0.0)
            .valign(Align::Start)
            .margin_start(12)
            .margin_top(9)
            .css_classes(["dim-label"])
            .can_target(false)
            .build();

        {
            let ph = placeholder.clone();
            text_buffer.connect_changed(move |buf| {
                let empty = buf.char_count() == 0;
                ph.set_visible(empty);
            });
        }

        let tv_scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .min_content_height(44)
            .max_content_height(140)
            .propagate_natural_height(true)
            .hexpand(true)
            .css_classes(["composer-frame"])
            .child(&text_view)
            .build();

        let overlay = gtk::Overlay::builder()
            .hexpand(true)
            .child(&tv_scroller)
            .build();
        overlay.add_overlay(&placeholder);

        let submit_prompt = {
            let buf = text_buffer.clone();
            let cb = Rc::clone(&on_send);
            let hist = Rc::clone(&prompt_history);
            let hidx = Rc::clone(&history_idx);
            Rc::new(move || {
                let start = buf.start_iter();
                let end = buf.end_iter();
                let text = buf.text(&start, &end, false).to_string();
                if !text.trim().is_empty() {
                    hist.borrow_mut().push(text.clone());
                    *hidx.borrow_mut() = None;
                    buf.set_text("");
                    cb(text);
                }
            })
        };

        let key_ctrl = gtk::EventControllerKey::new();
        {
            let submit = Rc::clone(&submit_prompt);
            let buf = text_buffer.clone();
            let hist = Rc::clone(&prompt_history);
            let hidx = Rc::clone(&history_idx);
            key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                if (key == Key::Return || key == Key::KP_Enter)
                    && !mods.contains(ModifierType::SHIFT_MASK)
                {
                    submit();
                    return gtk::glib::Propagation::Stop;
                }
                if mods.contains(ModifierType::ALT_MASK) && key == Key::Up {
                    let h = hist.borrow();
                    if !h.is_empty() {
                        let next_idx = match *hidx.borrow() {
                            None => h.len() - 1,
                            Some(i) => i.saturating_sub(1),
                        };
                        *hidx.borrow_mut() = Some(next_idx);
                        buf.set_text(&h[next_idx]);
                    }
                    return gtk::glib::Propagation::Stop;
                }
                if mods.contains(ModifierType::ALT_MASK) && key == Key::Down {
                    let h = hist.borrow();
                    let next = match *hidx.borrow() {
                        None => None,
                        Some(i) if i + 1 < h.len() => Some(i + 1),
                        Some(_) => None,
                    };
                    *hidx.borrow_mut() = next;
                    match next {
                        Some(i) => buf.set_text(&h[i]),
                        None => buf.set_text(""),
                    }
                    return gtk::glib::Propagation::Stop;
                }
                gtk::glib::Propagation::Proceed
            });
        }
        text_view.add_controller(key_ctrl);

        let stop_btn = gtk::Button::builder()
            .label("Stop")
            .tooltip_text("Cancel active stream (Esc)")
            .css_classes(["destructive-action"])
            .valign(Align::End)
            .visible(false)
            .build();
        stop_btn.connect_clicked(move |_| on_cancel());

        let send_btn = gtk::Button::builder()
            .label("Send")
            .css_classes(["suggested-action"])
            .valign(Align::End)
            .build();
        {
            let submit = Rc::clone(&submit_prompt);
            send_btn.connect_clicked(move |_| submit());
        }

        input_row.append(&overlay);
        input_row.append(&stop_btn);
        input_row.append(&send_btn);
        composer_outer.append(&input_row);

        let meta_row = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(8)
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

        let context_pill = gtk::Label::builder()
            .label("")
            .valign(Align::Center)
            .visible(false)
            .tooltip_text("Repository instructions injected into the system prompt")
            .css_classes(["caption", "status-pill", "status-approved", "monospace"])
            .build();
        meta_row.append(&context_pill);

        let spacer = gtk::Box::builder().hexpand(true).build();
        meta_row.append(&spacer);

        let usage_pill = gtk::Label::builder()
            .label("")
            .valign(Align::Center)
            .visible(false)
            .tooltip_text("Session token usage (prompt + completion)")
            .css_classes(["caption", "status-pill", "status-host", "monospace"])
            .build();
        meta_row.append(&usage_pill);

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
            text_view,
            text_buffer,
            send_btn,
            stop_btn,
            approval_dropdown,
            context_pill,
            usage_pill,
            provider_pill,
            assistant_msgs: Rc::new(RefCell::new(HashMap::new())),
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
                    "Open a local Git repository (Ctrl+O) to spin up an isolated worktree.\n\
                     Shortcuts: Ctrl+N new task · Ctrl+D diff pane · Ctrl+J / F12 terminal · Ctrl+, preferences · Esc stop.\n\
                     Composer: Enter to send · Shift+Enter for newline · Alt+Up/Down history · /help for slash commands.",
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
        self.assistant_msgs.borrow_mut().clear();
        self.tool_cards.borrow_mut().clear();
    }

    pub fn update_config_badge(&self, config: &AppConfig, mode: ApprovalMode) {
        let model_short = config.model.rsplit('/').next().unwrap_or(&config.model);
        let label = format!("{} · {}", config.provider_preset.display_name(), model_short);
        self.provider_pill.set_label(&label);

        *self.suppress_mode_signal.borrow_mut() = true;
        self.approval_dropdown.set_selected(mode.index());
        *self.suppress_mode_signal.borrow_mut() = false;
    }

    pub fn set_context_file(&self, file: Option<&str>) {
        match file {
            Some(name) if !name.is_empty() => {
                self.context_pill.set_label(name);
                self.context_pill.set_visible(true);
            }
            _ => {
                self.context_pill.set_visible(false);
            }
        }
    }

    pub fn set_usage(&self, usage: &TokenUsage) {
        if usage.total_tokens == 0 {
            self.usage_pill.set_visible(false);
        } else {
            self.usage_pill
                .set_label(&format!("{} tok", usage.total_tokens));
            self.usage_pill.set_tooltip_text(Some(&format!(
                "Prompt: {} · Completion: {} · Total: {}",
                usage.prompt_tokens, usage.completion_tokens, usage.total_tokens
            )));
            self.usage_pill.set_visible(true);
        }
    }

    pub fn set_busy(&self, busy: bool) {
        self.send_btn.set_sensitive(!busy);
        self.send_btn.set_visible(!busy);
        self.stop_btn.set_visible(busy);
    }

    pub fn load_thread(&self, messages: &[ChatMessage], tool_calls: &[ToolCallRecord]) {
        self.clear();
        self.set_busy(false);
        if messages.is_empty() && tool_calls.is_empty() {
            self.messages_box.append(
                &gtk::Label::builder()
                    .label("New isolated worktree ready. Send a prompt below (or /help) to begin.")
                    .halign(Align::Center)
                    .css_classes(["dim-label"])
                    .margin_top(48)
                    .build(),
            );
            return;
        }
        for msg in messages {
            if msg.role == MessageRole::User {
                self.append_user_message(&msg.content);
            } else {
                let w = self.ensure_assistant_widget(&msg.id);
                if let Some(ref reasoning) = msg.reasoning_content {
                    if !reasoning.trim().is_empty() {
                        w.reasoning_label.set_text(reasoning);
                        w.reasoning_expander.set_visible(true);
                    }
                }
                *w.body_text.borrow_mut() = msg.content.clone();
                render_rich_content(&w.content_box, &msg.content);
            }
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
        let bubble = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(4)
            .halign(Align::End)
            .css_classes(["message-bubble", "message-user"])
            .build();
        bubble.append(
            &gtk::Label::builder()
                .label("You")
                .xalign(0.0)
                .css_classes(["caption", "dim-label"])
                .build(),
        );
        bubble.append(
            &gtk::Label::builder()
                .label(content)
                .xalign(0.0)
                .wrap(true)
                .selectable(true)
                .build(),
        );
        self.messages_box.append(&bubble);
        self.scroll_to_bottom();
    }

    pub fn append_reasoning_delta(&self, message_id: &str, delta: &str) {
        let w = self.ensure_assistant_widget(message_id);
        let mut text = w.reasoning_label.text().to_string();
        text.push_str(delta);
        w.reasoning_label.set_text(&text);
        w.reasoning_expander.set_visible(true);
        self.scroll_to_bottom();
    }

    pub fn append_text_delta(&self, message_id: &str, delta: &str) {
        let w = self.ensure_assistant_widget(message_id);
        let mut buf = w.body_text.borrow_mut();
        buf.push_str(delta);
        w.live_label.set_text(&buf);
        drop(buf);
        self.scroll_to_bottom();
    }

    /// Re-renders streamed assistant messages containing fenced code blocks into native GTK4 cards.
    pub fn finalize_active_messages(&self) {
        for w in self.assistant_msgs.borrow().values() {
            let text = w.body_text.borrow().clone();
            if text.contains("```") {
                render_rich_content(&w.content_box, &text);
            }
        }
    }

    pub fn append_tool_request(&self, req: &ToolCallRequest) {
        let card = ToolCard::from_request(req, self.cmd_tx.clone());
        self.messages_box.append(&card.root);
        self.tool_cards
            .borrow_mut()
            .insert(req.call_id.clone(), card);
        self.scroll_to_bottom();
    }

    pub fn append_tool_output(&self, call_id: &str, chunk: &str) {
        if let Some(card) = self.tool_cards.borrow().get(call_id) {
            card.append_output_chunk(chunk);
        }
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
        let _ = self.text_buffer.char_count();
        self.text_view.grab_focus();
    }

    fn ensure_assistant_widget(&self, message_id: &str) -> AssistantMsgWidgets {
        if let Some(existing) = self.assistant_msgs.borrow().get(message_id) {
            return existing.clone();
        }

        let bubble = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(6)
            .halign(Align::Fill)
            .css_classes(["message-bubble", "message-assistant"])
            .build();

        bubble.append(
            &gtk::Label::builder()
                .label("Fedora Harness")
                .xalign(0.0)
                .css_classes(["caption", "dim-label"])
                .build(),
        );

        let reasoning_label = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["caption", "dim-label", "thinking-body"])
            .margin_top(4)
            .build();
        let reasoning_expander = gtk::Expander::builder()
            .label("Thinking")
            .expanded(false)
            .visible(false)
            .css_classes(["thinking-expander"])
            .child(&reasoning_label)
            .build();
        bubble.append(&reasoning_expander);

        let content_box = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(8)
            .build();
        let live_label = gtk::Label::builder()
            .label("")
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .build();
        content_box.append(&live_label);
        bubble.append(&content_box);

        self.messages_box.append(&bubble);

        let w = AssistantMsgWidgets {
            content_box,
            body_text: Rc::new(RefCell::new(String::new())),
            live_label,
            reasoning_expander,
            reasoning_label,
        };
        self.assistant_msgs
            .borrow_mut()
            .insert(message_id.to_string(), w.clone());
        w
    }

    fn scroll_to_bottom(&self) {
        let adj = self.scroller.vadjustment();
        gtk::glib::idle_add_local_once(move || {
            let max = (adj.upper() - adj.page_size()).max(0.0);
            adj.set_value(max);
        });
    }
}

/// Pure-GTK4 markdown renderer splitting prose and triple-backtick fenced code blocks
/// into selectable labels and native copyable code cards (no WebKit / HTML).
fn render_rich_content(container: &gtk::Box, markdown: &str) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }

    let mut in_code = false;
    let mut code_lang = String::new();
    let mut buf = String::new();

    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if in_code {
                append_code_card(container, &code_lang, buf.trim_end_matches('\n'));
                buf.clear();
                code_lang.clear();
                in_code = false;
            } else {
                if !buf.trim().is_empty() {
                    append_prose(container, buf.trim());
                }
                buf.clear();
                code_lang = rest.trim().to_string();
                in_code = true;
            }
        } else {
            buf.push_str(line);
            buf.push('\n');
        }
    }

    if in_code {
        if !buf.is_empty() {
            append_code_card(container, &code_lang, buf.trim_end_matches('\n'));
        }
    } else if !buf.trim().is_empty() {
        append_prose(container, buf.trim());
    }
}

fn append_prose(container: &gtk::Box, text: &str) {
    container.append(
        &gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .build(),
    );
}

fn append_code_card(container: &gtk::Box, lang: &str, code: &str) {
    let card = gtk::Box::builder()
        .orientation(Orientation::Vertical)
        .spacing(4)
        .css_classes(["code-block"])
        .build();

    let header = gtk::Box::builder()
        .orientation(Orientation::Horizontal)
        .spacing(6)
        .build();
    header.append(
        &gtk::Label::builder()
            .label(if lang.is_empty() { "code" } else { lang })
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["caption", "dim-label", "monospace"])
            .build(),
    );

    let copy_btn = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text("Copy code block")
        .css_classes(["flat", "circular"])
        .build();
    let code_owned = code.to_string();
    copy_btn.connect_clicked(move |_| {
        if let Some(display) = gtk::gdk::Display::default() {
            display.clipboard().set_text(&code_owned);
        }
    });
    header.append(&copy_btn);
    card.append(&header);

    let code_label = gtk::Label::builder()
        .label(code)
        .xalign(0.0)
        .selectable(true)
        .css_classes(["monospace", "caption"])
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&code_label)
        .build();
    card.append(&scroller);
    container.append(&card);
}
