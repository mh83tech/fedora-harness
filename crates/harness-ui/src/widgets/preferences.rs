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

pub fn present_preferences_dialog(
    parent: &adw::ApplicationWindow,
    current_config: AppConfig,
    active_repo: Option<RepoSummary>,
    cmd_tx: UiCommandSender,
    conn_status_target: ConnStatusTarget,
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

    {
        let pr = preset_row.clone();
        let bu = base_url_row.clone();
        let mr = model_row.clone();
        let kr = api_key_row.clone();
        let cr = conn_row.clone();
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
                max_tool_rounds: base_cfg.max_tool_rounds,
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

    // Apply settings when the dialog closes.
    {
        let tx = cmd_tx;
        let pr = preset_row;
        let bu = base_url_row;
        let mr = model_row;
        let img = podman_image_row;
        let sw = podman_switch;
        let base_cfg = current_config;
        let repo_id = active_repo.map(|r| r.id);
        let target = conn_status_target;
        dialog.connect_closed(move |_| {
            *target.borrow_mut() = None;
            let preset = ProviderPreset::from_index(pr.selected());
            let new_cfg = AppConfig {
                provider_preset: preset,
                base_url: bu.text().to_string(),
                model: mr.text().to_string(),
                default_approval_mode: base_cfg.default_approval_mode,
                default_podman_image: img.text().to_string(),
                max_tool_rounds: base_cfg.max_tool_rounds,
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
