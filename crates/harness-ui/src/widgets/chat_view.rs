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
use libadwaita as adw;
use sourceview5::prelude::*;
use sourceview5::{Buffer as SourceBuffer, LanguageManager, StyleSchemeManager, View as SourceView};

use crate::widgets::markdown::{is_valid_gtk_label_markup, markdown_to_pango};
use crate::widgets::tool_card::ToolCard;

#[derive(Clone)]
struct AssistantMsgWidgets {
    content_box: gtk::Box,
    body_text: Rc<RefCell<String>>,
    live_label: gtk::Label,
    reasoning_expander: gtk::Expander,
    reasoning_label: gtk::Label,
}

type SearchableItem = (gtk::Box, Rc<RefCell<String>>);

#[derive(Clone)]
pub struct ChatView {
    pub root: gtk::Box,
    scroller: gtk::ScrolledWindow,
    messages_box: gtk::Box,
    search_bar: gtk::SearchBar,
    search_entry: gtk::SearchEntry,
    search_count_label: gtk::Label,
    searchable_items: Rc<RefCell<Vec<SearchableItem>>>,
    search_matches: Rc<RefCell<Vec<usize>>>,
    search_current: Rc<RefCell<Option<usize>>>,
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

        // In-thread collapsible search bar (Ctrl+F)
        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text("Find in thread…")
            .hexpand(true)
            .build();
        let search_count_label = gtk::Label::builder()
            .label("0 / 0")
            .css_classes(["caption", "dim-label", "monospace"])
            .margin_start(6)
            .margin_end(4)
            .build();
        let prev_btn = gtk::Button::builder()
            .icon_name("go-up-symbolic")
            .tooltip_text("Previous match")
            .css_classes(["flat", "circular"])
            .build();
        let next_btn = gtk::Button::builder()
            .icon_name("go-down-symbolic")
            .tooltip_text("Next match")
            .css_classes(["flat", "circular"])
            .build();
        let close_search_btn = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Close search (Esc)")
            .css_classes(["flat", "circular"])
            .build();

        let search_row = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(4)
            .hexpand(true)
            .build();
        search_row.append(&search_entry);
        search_row.append(&search_count_label);
        search_row.append(&prev_btn);
        search_row.append(&next_btn);
        search_row.append(&close_search_btn);

        let search_bar = gtk::SearchBar::builder()
            .child(&search_row)
            .search_mode_enabled(false)
            .show_close_button(false)
            .build();
        search_bar.connect_entry(&search_entry);
        root.append(&search_bar);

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

        let searchable_items: Rc<RefCell<Vec<SearchableItem>>> =
            Rc::new(RefCell::new(Vec::new()));
        let search_matches: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
        let search_current: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));

        let view = Self {
            root,
            scroller,
            messages_box,
            search_bar,
            search_entry: search_entry.clone(),
            search_count_label,
            searchable_items,
            search_matches,
            search_current,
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

        {
            let v = view.clone();
            search_entry.connect_search_changed(move |_| v.run_search());
        }
        {
            let v = view.clone();
            search_entry.connect_activate(move |_| v.step_search(true));
        }
        {
            let v = view.clone();
            prev_btn.connect_clicked(move |_| v.step_search(false));
        }
        {
            let v = view.clone();
            next_btn.connect_clicked(move |_| v.step_search(true));
        }
        {
            let v = view.clone();
            close_search_btn.connect_clicked(move |_| v.close_search());
        }

        view.show_welcome();
        view
    }

    pub fn open_search(&self) {
        self.search_bar.set_search_mode(true);
        self.search_entry.grab_focus();
        self.search_entry.select_region(0, -1);
        self.run_search();
    }

    pub fn close_search(&self) {
        self.search_bar.set_search_mode(false);
        self.search_entry.set_text("");
        self.clear_search_highlights();
        self.search_count_label.set_label("0 / 0");
        self.focus_composer();
    }

    pub fn is_search_open(&self) -> bool {
        self.search_bar.is_search_mode()
    }

    fn clear_search_highlights(&self) {
        for (bubble, _) in self.searchable_items.borrow().iter() {
            bubble.remove_css_class("message-search-match");
            bubble.remove_css_class("message-search-current");
        }
        self.search_matches.borrow_mut().clear();
        *self.search_current.borrow_mut() = None;
    }

    fn run_search(&self) {
        self.clear_search_highlights();
        let query = self.search_entry.text().to_string().to_lowercase();
        let query = query.trim();
        if query.is_empty() {
            self.search_count_label.set_label("0 / 0");
            return;
        }

        let items = self.searchable_items.borrow();
        let mut matches = Vec::new();
        for (idx, (bubble, text_rc)) in items.iter().enumerate() {
            if text_rc.borrow().to_lowercase().contains(query) {
                bubble.add_css_class("message-search-match");
                matches.push(idx);
            }
        }
        drop(items);

        let total = matches.len();
        if total == 0 {
            self.search_count_label.set_label("0 / 0");
            return;
        }

        *self.search_matches.borrow_mut() = matches;
        *self.search_current.borrow_mut() = Some(0);
        self.focus_current_search_match();
    }

    fn step_search(&self, forward: bool) {
        let total = self.search_matches.borrow().len();
        if total == 0 {
            return;
        }
        let next = match *self.search_current.borrow() {
            None => 0,
            Some(i) if forward => (i + 1) % total,
            Some(0) => total - 1,
            Some(i) => i - 1,
        };
        *self.search_current.borrow_mut() = Some(next);
        self.focus_current_search_match();
    }

    fn focus_current_search_match(&self) {
        let matches = self.search_matches.borrow();
        let Some(cur_pos) = *self.search_current.borrow() else {
            return;
        };
        let Some(&item_idx) = matches.get(cur_pos) else {
            return;
        };
        let total = matches.len();
        drop(matches);

        let items = self.searchable_items.borrow();
        for (idx, (bubble, _)) in items.iter().enumerate() {
            if idx == item_idx {
                bubble.add_css_class("message-search-current");
                if let Some(bounds) = bubble.compute_bounds(&self.messages_box) {
                    let y = bounds.y() as f64;
                    let adj = self.scroller.vadjustment();
                    let target = (y - 32.0).clamp(0.0, (adj.upper() - adj.page_size()).max(0.0));
                    adj.set_value(target);
                }
            } else {
                bubble.remove_css_class("message-search-current");
            }
        }
        self.search_count_label
            .set_label(&format!("{} / {total}", cur_pos + 1));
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
                     Shortcuts: Ctrl+N new task · Ctrl+F find · Ctrl+Shift+F search all · Ctrl+Shift+E export .md\n\
                     Ctrl+D diff pane · Ctrl+J / F12 terminal · Ctrl+, preferences · Esc stop · /help commands",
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
        self.searchable_items.borrow_mut().clear();
        self.search_matches.borrow_mut().clear();
        *self.search_current.borrow_mut() = None;
        self.search_count_label.set_label("0 / 0");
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
        self.searchable_items
            .borrow_mut()
            .push((bubble.clone(), Rc::new(RefCell::new(content.to_string()))));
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

    /// Re-renders streamed assistant messages with full Pango Markdown and syntax-highlighted code cards.
    pub fn finalize_active_messages(&self) {
        for w in self.assistant_msgs.borrow().values() {
            let text = w.body_text.borrow().clone();
            if !text.is_empty() {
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

        let body_text = Rc::new(RefCell::new(String::new()));
        self.searchable_items
            .borrow_mut()
            .push((bubble.clone(), Rc::clone(&body_text)));
        self.messages_box.append(&bubble);

        let w = AssistantMsgWidgets {
            content_box,
            body_text,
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
/// into Pango-formatted selectable labels and native GtkSourceView 5 code cards (no WebKit / HTML).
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
    let label = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .build();
    let markup = markdown_to_pango(text);
    if is_valid_gtk_label_markup(&markup) {
        label.set_use_markup(true);
        label.set_markup(&markup);
    } else {
        label.set_text(text);
    }
    container.append(&label);
}

fn resolve_source_language(lang: &str) -> Option<sourceview5::Language> {
    let trimmed = lang.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "text" || trimmed == "txt" || trimmed == "plain" {
        return None;
    }
    let normalized = match trimmed.as_str() {
        "rs" => "rust",
        "py" => "python3",
        "js" => "javascript",
        "ts" => "typescript",
        "sh" | "bash" | "zsh" | "shell" => "sh",
        "yml" => "yaml",
        "md" => "markdown",
        "patch" => "diff",
        "c++" => "cpp",
        "rb" => "ruby",
        "cs" => "c-sharp",
        other => other,
    };
    let mgr = LanguageManager::default();
    mgr.language(normalized)
        .or_else(|| mgr.guess_language(Some(&format!("file.{trimmed}")), None))
}

fn apply_code_scheme(buffer: &SourceBuffer, dark: bool) {
    let scheme_mgr = StyleSchemeManager::default();
    let preferred = if dark { "Adwaita-dark" } else { "Adwaita" };
    if let Some(scheme) = scheme_mgr.scheme(preferred) {
        buffer.set_style_scheme(Some(&scheme));
    }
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

    let buffer = match resolve_source_language(lang) {
        Some(language) => SourceBuffer::with_language(&language),
        None => SourceBuffer::new(None),
    };
    buffer.set_highlight_syntax(true);
    buffer.set_text(code);

    let style_mgr = adw::StyleManager::default();
    apply_code_scheme(&buffer, style_mgr.is_dark());
    let weak_buf = buffer.downgrade();
    style_mgr.connect_dark_notify(move |sm| {
        if let Some(buf) = weak_buf.upgrade() {
            apply_code_scheme(&buf, sm.is_dark());
        }
    });

    let code_view = SourceView::with_buffer(&buffer);
    code_view.set_editable(false);
    code_view.set_cursor_visible(false);
    code_view.set_monospace(true);
    code_view.set_show_line_numbers(false);
    code_view.set_left_margin(6);
    code_view.set_right_margin(6);
    code_view.set_top_margin(6);
    code_view.set_bottom_margin(6);

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .max_content_height(420)
        .propagate_natural_height(true)
        .child(&code_view)
        .build();
    card.append(&scroller);
    container.append(&card);
}
