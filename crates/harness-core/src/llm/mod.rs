pub mod mock;
pub mod openai_compat;

use std::fs;
use std::path::Path;
use std::time::Instant;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::mpsc;

use crate::config::{AppConfig, ProviderPreset};
use crate::events::TokenUsage;
use crate::llm::mock::MockProvider;
use crate::llm::openai_compat::OpenAiCompatProvider;

const MAX_REPO_INSTRUCTIONS_BYTES: usize = 16 * 1024;

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("missing API key for {0}; open Preferences to store one in GNOME Keyring")]
    MissingApiKey(String),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("provider error ({status}): {message}")]
    ApiStatus { status: u16, message: String },
    #[error("invalid response JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("channel closed")]
    ChannelClosed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Preserved across multi-turn tool loops for DeepSeek reasoning models.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<LlmToolCall>>,
}

impl LlmMessage {
    pub fn simple(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: Some(content.into()),
            reasoning_content: None,
            tool_call_id: None,
            tool_calls: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LlmToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub call_type: String,
    pub function: LlmFunctionCall,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LlmFunctionCall {
    pub name: String,
    /// Raw JSON string of arguments per OpenAI chat completions spec.
    pub arguments: String,
}

#[derive(Debug, Clone)]
pub enum LlmStreamEvent {
    ReasoningDelta(String),
    TextDelta(String),
    ToolCall(LlmToolCall),
    Usage(TokenUsage),
    Done,
}

pub struct LlmRequest {
    pub model: String,
    pub messages: Vec<LlmMessage>,
    pub tools: Value,
    pub worktree_path: std::path::PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionReport {
    pub ok: bool,
    pub message: String,
    pub latency_ms: u64,
    pub model_count: Option<usize>,
}

#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn stream_chat(
        &self,
        request: LlmRequest,
        tx: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError>;
}

pub fn provider_from_config(
    config: &AppConfig,
    api_key: Option<String>,
) -> Result<Box<dyn LlmProvider>, LlmError> {
    if config.provider_preset == ProviderPreset::Mock {
        return Ok(Box::new(MockProvider));
    }

    let defaults = config.provider_preset.defaults();
    let trimmed_key = api_key
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty());

    if defaults.requires_api_key && trimmed_key.is_none() {
        return Err(LlmError::MissingApiKey(defaults.display_name.to_string()));
    }

    let base_url = if config.base_url.trim().is_empty() {
        defaults.base_url.to_string()
    } else {
        config.base_url.trim().to_string()
    };

    Ok(Box::new(OpenAiCompatProvider::new(base_url, trimmed_key)))
}

/// Checks endpoint reachability via `GET {base_url}/models` and returns latency + model count.
pub async fn test_connection(config: &AppConfig, api_key: Option<String>) -> ConnectionReport {
    if config.provider_preset == ProviderPreset::Mock {
        return ConnectionReport {
            ok: true,
            message: "Offline Mock provider ready (no network required)".to_string(),
            latency_ms: 0,
            model_count: Some(1),
        };
    }

    let defaults = config.provider_preset.defaults();
    let trimmed_key = api_key
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty());

    if defaults.requires_api_key && trimmed_key.is_none() {
        return ConnectionReport {
            ok: false,
            message: format!(
                "No API key stored in GNOME Keyring for {}",
                defaults.display_name
            ),
            latency_ms: 0,
            model_count: None,
        };
    }

    let base_url = if config.base_url.trim().is_empty() {
        defaults.base_url.to_string()
    } else {
        config.base_url.trim().to_string()
    };

    let started = Instant::now();
    let client = OpenAiCompatProvider::new(base_url, trimmed_key);
    match client.list_models().await {
        Ok(models) => ConnectionReport {
            ok: true,
            message: format!("Connected ({} models available)", models.len()),
            latency_ms: started.elapsed().as_millis() as u64,
            model_count: Some(models.len()),
        },
        Err(e) => ConnectionReport {
            ok: false,
            message: e.to_string(),
            latency_ms: started.elapsed().as_millis() as u64,
            model_count: None,
        },
    }
}

/// Fetches available model IDs from the configured OpenAI-compatible `/models` endpoint.
pub async fn fetch_models(
    config: &AppConfig,
    api_key: Option<String>,
) -> Result<Vec<String>, LlmError> {
    if config.provider_preset == ProviderPreset::Mock {
        return Ok(vec![config.model.clone()]);
    }
    let defaults = config.provider_preset.defaults();
    let trimmed_key = api_key
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty());
    if defaults.requires_api_key && trimmed_key.is_none() {
        return Err(LlmError::MissingApiKey(defaults.display_name.to_string()));
    }
    let base_url = if config.base_url.trim().is_empty() {
        defaults.base_url.to_string()
    } else {
        config.base_url.trim().to_string()
    };
    let client = OpenAiCompatProvider::new(base_url, trimmed_key);
    let mut models = client.list_models().await?;
    models.sort();
    Ok(models)
}

/// Reads repo-level agent instructions from `AGENTS.md` (preferred) or `CLAUDE.md`.
/// Content is capped at 16 KiB to avoid overflowing context windows.
pub fn load_repo_instructions(worktree_path: &Path) -> Option<(String, String)> {
    for candidate in ["AGENTS.md", "CLAUDE.md"] {
        let path = worktree_path.join(candidate);
        if path.is_file() {
            if let Ok(bytes) = fs::read(&path) {
                if bytes.is_empty() {
                    continue;
                }
                let truncated = bytes.len() > MAX_REPO_INSTRUCTIONS_BYTES;
                let slice = if truncated {
                    &bytes[..MAX_REPO_INSTRUCTIONS_BYTES]
                } else {
                    &bytes[..]
                };
                let mut text = String::from_utf8_lossy(slice).to_string();
                if truncated {
                    text.push_str("\n...[truncated at 16 KiB]");
                }
                return Some((candidate.to_string(), text));
            }
        }
    }
    None
}

pub fn system_prompt_with_instructions(worktree_path: &Path) -> (String, Option<String>) {
    let mut base = format!(
        "You are Fedora Harness, a native GNOME desktop coding agent running on Fedora Linux. \
         You operate inside an isolated Git worktree at '{}'. \
         Use the provided tools (list_dir, read_file, search_files, apply_patch, run_command) to inspect \
         the repository, propose minimal verified edits, and keep explanations concise.",
        worktree_path.display()
    );
    if let Some((filename, content)) = load_repo_instructions(worktree_path) {
        base.push_str(&format!(
            "\n\n## Repository Instructions ({filename})\n{content}"
        ));
        (base, Some(filename))
    } else {
        (base, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_repo_instructions_prefers_agents_md_and_truncates() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(load_repo_instructions(tmp.path()).is_none());

        fs::write(tmp.path().join("CLAUDE.md"), "claude rules").unwrap();
        let (name, body) = load_repo_instructions(tmp.path()).unwrap();
        assert_eq!(name, "CLAUDE.md");
        assert_eq!(body, "claude rules");

        let oversized = "x".repeat(MAX_REPO_INSTRUCTIONS_BYTES + 256);
        fs::write(tmp.path().join("AGENTS.md"), oversized).unwrap();
        let (name, body) = load_repo_instructions(tmp.path()).unwrap();
        assert_eq!(name, "AGENTS.md");
        assert!(body.ends_with("...[truncated at 16 KiB]"));
    }
}
