use std::fs;
use std::path::PathBuf;

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::events::ApprovalMode;

pub const DEFAULT_PODMAN_IMAGE: &str = "registry.fedoraproject.org/fedora:41";
pub const DEFAULT_FIREWORKS_BASE_URL: &str = "https://api.fireworks.ai/inference/v1";
pub const DEFAULT_FIREWORKS_MODEL: &str =
    "accounts/fireworks/routers/deepseek-v4p1-flash-1214-flex";

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("unable to resolve XDG project directories")]
    MissingXdgDirs,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse config TOML: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("failed to serialize config TOML: {0}")]
    TomlSer(#[from] toml::ser::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderPreset {
    #[default]
    FireworksAi,
    OpenAi,
    OpenRouter,
    Ollama,
    LlamaCpp,
    Custom,
    Mock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDefaults {
    pub id: &'static str,
    pub display_name: &'static str,
    pub base_url: &'static str,
    pub default_model: &'static str,
    pub requires_api_key: bool,
}

impl ProviderPreset {
    pub const ALL: [ProviderPreset; 7] = [
        ProviderPreset::FireworksAi,
        ProviderPreset::OpenAi,
        ProviderPreset::OpenRouter,
        ProviderPreset::Ollama,
        ProviderPreset::LlamaCpp,
        ProviderPreset::Custom,
        ProviderPreset::Mock,
    ];

    pub fn defaults(self) -> ProviderDefaults {
        match self {
            ProviderPreset::FireworksAi => ProviderDefaults {
                id: "fireworks_ai",
                display_name: "Fireworks AI",
                base_url: DEFAULT_FIREWORKS_BASE_URL,
                default_model: DEFAULT_FIREWORKS_MODEL,
                requires_api_key: true,
            },
            ProviderPreset::OpenAi => ProviderDefaults {
                id: "openai",
                display_name: "OpenAI",
                base_url: "https://api.openai.com/v1",
                default_model: "gpt-4.1",
                requires_api_key: true,
            },
            ProviderPreset::OpenRouter => ProviderDefaults {
                id: "openrouter",
                display_name: "OpenRouter",
                base_url: "https://openrouter.ai/api/v1",
                default_model: "deepseek/deepseek-v4.1-flash-1214",
                requires_api_key: true,
            },
            ProviderPreset::Ollama => ProviderDefaults {
                id: "ollama",
                display_name: "Local Ollama",
                base_url: "http://localhost:11434/v1",
                default_model: "qwen2.5-coder:14b",
                requires_api_key: false,
            },
            ProviderPreset::LlamaCpp => ProviderDefaults {
                id: "llama_cpp",
                display_name: "Local llama.cpp",
                base_url: "http://localhost:8080/v1",
                default_model: "local-model",
                requires_api_key: false,
            },
            ProviderPreset::Custom => ProviderDefaults {
                id: "custom",
                display_name: "Custom OpenAI-Compatible",
                base_url: "",
                default_model: "",
                requires_api_key: false,
            },
            ProviderPreset::Mock => ProviderDefaults {
                id: "mock",
                display_name: "Offline Mock (Demo)",
                base_url: "mock://local",
                default_model: "mock-deepseek-1214-flex",
                requires_api_key: false,
            },
        }
    }

    pub fn id(self) -> &'static str {
        self.defaults().id
    }

    pub fn display_name(self) -> &'static str {
        self.defaults().display_name
    }

    pub fn index(self) -> u32 {
        Self::ALL
            .iter()
            .position(|&p| p == self)
            .unwrap_or(0) as u32
    }

    pub fn from_index(idx: u32) -> Self {
        Self::ALL.get(idx as usize).copied().unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecutionBackend {
    #[default]
    Host,
    Podman {
        image: String,
    },
}

impl ExecutionBackend {
    pub fn podman_default() -> Self {
        ExecutionBackend::Podman {
            image: DEFAULT_PODMAN_IMAGE.to_string(),
        }
    }

    pub fn short_label(&self) -> &str {
        match self {
            ExecutionBackend::Host => "Host",
            ExecutionBackend::Podman { .. } => "Podman",
        }
    }

    pub fn is_podman(&self) -> bool {
        matches!(self, ExecutionBackend::Podman { .. })
    }
}

fn default_max_tool_rounds() -> usize {
    8
}

fn default_command_timeout_secs() -> u64 {
    120
}

fn default_window_width() -> i32 {
    1360
}

fn default_window_height() -> i32 {
    860
}

fn default_show_diff_pane() -> bool {
    true
}

/// Application configuration persisted under XDG config dir.
///
/// SECURITY: Never add API keys, bearer tokens, or credentials to this struct.
/// Secrets are stored exclusively in GNOME Keyring via `libsecret`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    pub provider_preset: ProviderPreset,
    pub base_url: String,
    pub model: String,
    pub default_approval_mode: ApprovalMode,
    pub default_podman_image: String,
    #[serde(default = "default_max_tool_rounds")]
    pub max_tool_rounds: usize,
    #[serde(default = "default_command_timeout_secs")]
    pub command_timeout_secs: u64,
    #[serde(default = "default_window_width")]
    pub window_width: i32,
    #[serde(default = "default_window_height")]
    pub window_height: i32,
    #[serde(default = "default_show_diff_pane")]
    pub show_diff_pane: bool,
    #[serde(default)]
    pub last_task_id: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let d = ProviderPreset::FireworksAi.defaults();
        Self {
            provider_preset: ProviderPreset::FireworksAi,
            base_url: d.base_url.to_string(),
            model: d.default_model.to_string(),
            default_approval_mode: ApprovalMode::RequireApproval,
            default_podman_image: DEFAULT_PODMAN_IMAGE.to_string(),
            max_tool_rounds: default_max_tool_rounds(),
            command_timeout_secs: default_command_timeout_secs(),
            window_width: default_window_width(),
            window_height: default_window_height(),
            show_diff_pane: default_show_diff_pane(),
            last_task_id: None,
        }
    }
}

impl AppConfig {
    pub fn project_dirs() -> Result<ProjectDirs, ConfigError> {
        ProjectDirs::from("io.github", "fedora-harness", "fedora-harness")
            .ok_or(ConfigError::MissingXdgDirs)
    }

    pub fn config_path() -> Result<PathBuf, ConfigError> {
        Ok(Self::project_dirs()?.config_dir().join("config.toml"))
    }

    pub fn data_dir() -> Result<PathBuf, ConfigError> {
        Ok(Self::project_dirs()?.data_dir().to_path_buf())
    }

    pub fn load_default() -> Self {
        Self::config_path()
            .and_then(Self::load_from_path)
            .unwrap_or_default()
    }

    pub fn load_from_path(path: PathBuf) -> Result<Self, ConfigError> {
        let raw = fs::read_to_string(path)?;
        let cfg = toml::from_str(&raw)?;
        Ok(cfg)
    }

    pub fn save_default(&self) -> Result<(), ConfigError> {
        let path = Self::config_path()?;
        self.save_to_path(&path)
    }

    pub fn save_to_path(&self, path: &std::path::Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = toml::to_string_pretty(self)?;
        fs::write(path, encoded)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_provider_is_fireworks_deepseek_1214_flex() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.provider_preset, ProviderPreset::FireworksAi);
        assert_eq!(cfg.base_url, "https://api.fireworks.ai/inference/v1");
        assert_eq!(
            cfg.model,
            "accounts/fireworks/routers/deepseek-v4p1-flash-1214-flex"
        );
        assert_eq!(cfg.default_approval_mode, ApprovalMode::RequireApproval);
        assert_eq!(
            cfg.default_podman_image,
            "registry.fedoraproject.org/fedora:41"
        );
    }

    #[test]
    fn config_round_trip_has_no_secrets() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        let cfg = AppConfig::default();
        cfg.save_to_path(&path).expect("save config");
        let raw = fs::read_to_string(&path).expect("read config");
        assert!(!raw.contains("api_key"));
        assert!(!raw.contains("secret"));
        assert!(!raw.contains("token"));
        let loaded = AppConfig::load_from_path(path).expect("load config");
        assert_eq!(loaded, cfg);
    }
}
