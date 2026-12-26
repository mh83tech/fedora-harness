use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{self as gtk, Align};
use harness_core::{
    AppConfig, ExecutionBackend, ProviderPreset, RepoSummary, UiCommand, UiCommandSender,
};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::secrets;

pub type ConnStatusTarget = Rc<RefCell<Option<adw::ActionRow>>>;
pub type ModelsListTarget = Rc<RefCell<Option<(gtk::ListBox, adw::EntryRow, gtk::Popover)>>>;

pub fn populate_models_target(target: &ModelsListTarget, models: &[String]) -> bool {
    let binding = target.borrow();
    let Some((list_box, model_row, popover)) = binding.as_ref() else {
        return false;
    };
    while let Some(child) = list_box.first_child() {
        list_box.remove(&child);
    }
    if models.is_empty() {
        list_box.append(
            &gtk::Label::builder()
                .label("No models returned by endpoint.")
                .margin_top(12)
                .margin_bottom(12)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
        return true;
    }
    for model_id in models {
        let btn = gtk::Button::builder()
            .label(model_id)
            .css_classes(["flat", "monospace"])
            .build();
        if let Some(child) = btn.child().and_then(|c| c.downcast::<gtk::Label>().ok()) {
            child.set_xalign(0.0);
            child.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        }
        let mr = model_row.clone();
        let pop = popover.clone();
        let mid = model_id.clone();
        btn.connect_clicked(move |_| {
            mr.set_text(&mid);
            pop.popdown();
        });
        list_box.append(&btn);
    }
    true
}

pub fn present_preferences_dialog(
    parent: &adw::ApplicationWindow,
    current_config: AppConfig,
    active_repo: Option<RepoSummary>,
    cmd_tx: UiCommandSender,
    conn_status_target: ConnStatusTarget,
    models_target: ModelsListTarget,
) {
    let dialog = adw::PreferencesDialog::builder()
        .title("Preferences")
        .build();

    let page = adw::PreferencesPage::builder()
        .title("Agent")
        .icon_name("preferences-system-symbolic")
        .build();

    // --- Provider Group ---
    let provider_group = adw::PreferencesGroup::builder()
        .title("LLM Provider")
        .description("OpenAI-compatible endpoints. Default: Fireworks AI DeepSeek V4.1 Flash 1214 Flex.")
        .build();

    let preset_names: Vec<&str> = ProviderPreset::ALL.iter().map(|p| p.display_name()).collect();
    let preset_model = gtk::StringList::new(&preset_names);
    let preset_row = adw::ComboRow::builder()
        .title("Provider Preset")
        .model(&preset_model)
        .selected(current_config.provider_preset.index())
        .build();

    let base_url_row = adw::EntryRow::builder()
        .title("Base URL")
        .text(&current_config.base_url)
        .build();

    let model_row = adw::EntryRow::builder()
        .title("Model ID")
        .text(&current_config.model)
        .build();

    // Live model picker popover on Model ID row
    let models_pop_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_start(8)
        .margin_end(8)
        .margin_top(8)
        .margin_bottom(8)
        .width_request(340)
        .build();
    let fetch_models_btn = gtk::Button::builder()
        .label("Fetch Models")
        .css_classes(["suggested-action"])
        .build();
    models_pop_box.append(&fetch_models_btn);

    let models_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    models_list.append(
        &gtk::Label::builder()
            .label("Click Fetch Models to query GET /models.")
            .margin_top(12)
            .margin_bottom(12)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    let models_scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .min_content_height(120)
        .max_content_height(260)
        .child(&models_list)
        .build();
    models_pop_box.append(&models_scroller);

    let models_popover = gtk::Popover::builder().child(&models_pop_box).build();
    let models_btn = gtk::MenuButton::builder()
        .label("Models")
        .tooltip_text("Fetch and pick available models from the endpoint")
        .valign(Align::Center)
        .popover(&models_popover)
        .css_classes(["flat"])
        .build();
    model_row.add_suffix(&models_btn);
    *models_target.borrow_mut() = Some((models_list.clone(), model_row.clone(), models_popover));

    let api_key_row = adw::PasswordEntryRow::builder()
        .title("API Key (stored in GNOME Keyring)")
        .build();

    let key_status_row = adw::ActionRow::builder()
        .title("Keyring Status")
        .subtitle("Checking GNOME Keyring…")
        .build();

    let key_btns = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .valign(Align::Center)
        .build();
    let save_key_btn = gtk::Button::builder()
        .label("Save Key")
        .css_classes(["suggested-action"])
        .build();
    let clear_key_btn = gtk::Button::builder()
        .label("Clear")
        .css_classes(["destructive-action"])
        .build();
    key_btns.append(&clear_key_btn);
    key_btns.append(&save_key_btn);
    key_status_row.add_suffix(&key_btns);

    let conn_row = adw::ActionRow::builder()
        .title("Connection Test")
        .subtitle("Calls GET /models using your saved keyring API key")
        .build();
    let test_btn = gtk::Button::builder()
        .label("Test Connection")
        .valign(Align::Center)
        .build();
    conn_row.add_suffix(&test_btn);
    *conn_status_target.borrow_mut() = Some(conn_row.clone());

    provider_group.add(&preset_row);
    provider_group.add(&base_url_row);
    provider_group.add(&model_row);
    provider_group.add(&api_key_row);
    provider_group.add(&key_status_row);
    provider_group.add(&conn_row);
    page.add(&provider_group);

    let refresh_key_status = {
        let status_row = key_status_row.clone();
        move |preset: ProviderPreset| {
            let sr = status_row.clone();
            if !preset.defaults().requires_api_key {
                sr.set_subtitle("No API key required for this preset");
                return;
            }
            let pid = preset.id().to_string();
            gtk::glib::MainContext::default().spawn_local(async move {
                match secrets::lookup_api_key(&pid).await {
                    Ok(Some(_)) => sr.set_subtitle("API key stored in GNOME Keyring"),
                    Ok(None) => sr.set_subtitle("No API key saved yet"),
                    Err(e) => sr.set_subtitle(&e),
                }
            });
        }
    };
    refresh_key_status(current_config.provider_preset);

    {
        let base_r = base_url_row.clone();
        let model_r = model_row.clone();
        let refresh = refresh_key_status.clone();
        preset_row.connect_selected_notify(move |row| {
            let preset = ProviderPreset::from_index(row.selected());
            let defaults = preset.defaults();
            if !defaults.base_url.is_empty() {
                base_r.set_text(defaults.base_url);
            }
            if !defaults.default_model.is_empty() {
                model_r.set_text(defaults.default_model);
            }
            refresh(preset);
        });
    }

    {
        let pr = preset_row.clone();
        let kr = api_key_row.clone();
        let sr = key_status_row.clone();
        save_key_btn.connect_clicked(move |_| {
            let preset = ProviderPreset::from_index(pr.selected());
            let secret = kr.text().to_string();
            if secret.trim().is_empty() {
                sr.set_subtitle("Enter a non-empty API key first");
                return;
            }
            let pid = preset.id().to_string();
            let sr_c = sr.clone();
            let kr_c = kr.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match secrets::store_api_key(&pid, secret.trim()).await {
                    Ok(()) => {
                        kr_c.set_text("");
                        sr_c.set_subtitle("Saved securely to GNOME Keyring");
                    }
                    Err(e) => sr_c.set_subtitle(&e),
                }
            });
        });
    }

    {
        let pr = preset_row.clone();
        let sr = key_status_row.clone();
        clear_key_btn.connect_clicked(move |_| {
            let preset = ProviderPreset::from_index(pr.selected());
            let pid = preset.id().to_string();
            let sr_c = sr.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                match secrets::clear_api_key(&pid).await {
                    Ok(()) => sr_c.set_subtitle("Removed from GNOME Keyring"),
                    Err(e) => sr_c.set_subtitle(&e),
                }
            });
        });
    }

    // --- Execution & Sandboxing Group ---
    let sandbox_group = adw::PreferencesGroup::builder()
        .title("Execution & Sandboxing")
        .description("Toggle shell command execution between host direct and rootless Podman.")
        .build();

    let (is_podman, current_image, repo_title) = match &active_repo {
        Some(repo) => match &repo.backend {
            ExecutionBackend::Host => (
                false,
                current_config.default_podman_image.clone(),
                format!("Workspace: {}", repo.name),
            ),
            ExecutionBackend::Podman { image } => {
                (true, image.clone(), format!("Workspace: {}", repo.name))
            }
        },
        None => (
            false,
            current_config.default_podman_image.clone(),
            "Default for open workspace (open a repo first to override)".to_string(),
        ),
    };

    let podman_switch = adw::SwitchRow::builder()
        .title("Run commands inside rootless Podman")
        .subtitle(&repo_title)
        .active(is_podman)
        .sensitive(active_repo.is_some())
        .build();

    let podman_image_row = adw::EntryRow::builder()
        .title("Podman Container Image")
        .text(&current_image)
        .build();

    sandbox_group.add(&podman_switch);
    sandbox_group.add(&podman_image_row);
    page.add(&sandbox_group);

    // --- Agent Limits Group ---
    let limits_group = adw::PreferencesGroup::builder()
        .title("Agent Limits")
        .description("Safety caps for multi-step tool execution and shell commands.")
        .build();

    let rounds_adj = gtk::Adjustment::new(
        current_config.max_tool_rounds.clamp(1, 16) as f64,
        1.0,
        16.0,
        1.0,
        1.0,
        0.0,
    );
    let rounds_row = adw::SpinRow::builder()
        .title("Max Tool Rounds per Turn")
        .subtitle("Maximum consecutive LLM/tool iterations per user prompt")
        .adjustment(&rounds_adj)
        .build();

    let timeout_adj = gtk::Adjustment::new(
        current_config.command_timeout_secs.clamp(10, 600) as f64,
        10.0,
        600.0,
        10.0,
        30.0,
        0.0,
    );
    let timeout_row = adw::SpinRow::builder()
        .title("Command Timeout (seconds)")
        .subtitle("Cancels hung shell commands executed via run_command")
        .adjustment(&timeout_adj)
        .build();

    limits_group.add(&rounds_row);
    limits_group.add(&timeout_row);
    page.add(&limits_group);

    {
        let pr = preset_row.clone();
        let bu = base_url_row.clone();
        let mr = model_row.clone();
        let kr = api_key_row.clone();
        let cr = conn_row.clone();
        let rr = rounds_row.clone();
        let tr = timeout_row.clone();
        let tx = cmd_tx.clone();
        let base_cfg = current_config.clone();
        test_btn.connect_clicked(move |_| {
            let preset = ProviderPreset::from_index(pr.selected());
            let test_cfg = AppConfig {
                provider_preset: preset,
                base_url: bu.text().to_string(),
                model: mr.text().to_string(),
                default_approval_mode: base_cfg.default_approval_mode,
                default_podman_image: base_cfg.default_podman_image.clone(),
                max_tool_rounds: rr.value().round() as usize,
                command_timeout_secs: tr.value().round() as u64,
                window_width: base_cfg.window_width,
                window_height: base_cfg.window_height,
                show_diff_pane: base_cfg.show_diff_pane,
                last_task_id: base_cfg.last_task_id.clone(),
            };
            let typed_key = kr.text().to_string();
            let tx_c = tx.clone();
            let cr_c = cr.clone();
            cr_c.set_subtitle("Testing connection…");
            gtk::glib::MainContext::default().spawn_local(async move {
                let api_key = if !typed_key.trim().is_empty() {
                    Some(typed_key.trim().to_string())
                } else if preset.defaults().requires_api_key {
                    secrets::lookup_api_key(preset.id()).await.ok().flatten()
                } else {
                    None
                };
                let _ = tx_c.try_send(UiCommand::TestConnection {
                    config: test_cfg,
                    api_key,
                });
            });
        });
    }

    {
        let pr = preset_row.clone();
        let bu = base_url_row.clone();
        let mr = model_row.clone();
        let kr = api_key_row.clone();
        let ml = models_list.clone();
        let rr = rounds_row.clone();
        let tr = timeout_row.clone();
        let tx = cmd_tx.clone();
        let base_cfg = current_config.clone();
        fetch_models_btn.connect_clicked(move |_| {
            let preset = ProviderPreset::from_index(pr.selected());
            let cfg = AppConfig {
                provider_preset: preset,
                base_url: bu.text().to_string(),
                model: mr.text().to_string(),
                default_approval_mode: base_cfg.default_approval_mode,
                default_podman_image: base_cfg.default_podman_image.clone(),
                max_tool_rounds: rr.value().round() as usize,
                command_timeout_secs: tr.value().round() as u64,
                window_width: base_cfg.window_width,
                window_height: base_cfg.window_height,
                show_diff_pane: base_cfg.show_diff_pane,
                last_task_id: base_cfg.last_task_id.clone(),
            };
            while let Some(child) = ml.first_child() {
                ml.remove(&child);
            }
            ml.append(
                &gtk::Label::builder()
                    .label("Fetching models…")
                    .margin_top(12)
                    .margin_bottom(12)
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
            let typed_key = kr.text().to_string();
            let tx_c = tx.clone();
            gtk::glib::MainContext::default().spawn_local(async move {
                let api_key = if !typed_key.trim().is_empty() {
                    Some(typed_key.trim().to_string())
                } else if preset.defaults().requires_api_key {
                    secrets::lookup_api_key(preset.id()).await.ok().flatten()
                } else {
                    None
                };
                let _ = tx_c.try_send(UiCommand::FetchModels {
                    config: cfg,
                    api_key,
                });
            });
        });
    }

    // Apply settings when the dialog closes.
    {
        let tx = cmd_tx;
        let pr = preset_row;
        let bu = base_url_row;
        let mr = model_row;
        let img = podman_image_row;
        let sw = podman_switch;
        let rr = rounds_row;
        let tr = timeout_row;
        let base_cfg = current_config;
        let repo_id = active_repo.map(|r| r.id);
        let target = conn_status_target;
        let m_target = models_target;
        dialog.connect_closed(move |_| {
            *target.borrow_mut() = None;
            *m_target.borrow_mut() = None;
            let preset = ProviderPreset::from_index(pr.selected());
            let new_cfg = AppConfig {
                provider_preset: preset,
                base_url: bu.text().to_string(),
                model: mr.text().to_string(),
                default_approval_mode: base_cfg.default_approval_mode,
                default_podman_image: img.text().to_string(),
                max_tool_rounds: rr.value().round() as usize,
                command_timeout_secs: tr.value().round() as u64,
                window_width: base_cfg.window_width,
                window_height: base_cfg.window_height,
                show_diff_pane: base_cfg.show_diff_pane,
                last_task_id: base_cfg.last_task_id.clone(),
            };
            let _ = tx.try_send(UiCommand::UpdateConfig { config: new_cfg });

            if let Some(rid) = &repo_id {
                let backend = if sw.is_active() {
                    ExecutionBackend::Podman {
                        image: img.text().to_string(),
                    }
                } else {
                    ExecutionBackend::Host
                };
                let _ = tx.try_send(UiCommand::SetRepoBackend {
                    repo_id: rid.clone(),
                    backend,
                });
            }
        });
    }

    dialog.add(&page);
    dialog.present(Some(parent));
}
