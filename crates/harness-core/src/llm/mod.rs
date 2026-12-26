pub mod mock;
pub mod openai_compat;

use std::path::Path;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::mpsc;

use crate::config::{AppConfig, ProviderPreset};
use crate::llm::mock::MockProvider;
use crate::llm::openai_compat::OpenAiCompatProvider;

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("missing API key for {0}; open Preferences to store one in GNOME Keyring")]
    MissingApiKey(String),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("provider returned error status {status}: {body}")]
    ApiStatus { status: u16, body: String },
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<LlmToolCall>>,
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
    TextDelta(String),
    ToolCall(LlmToolCall),
    Done,
}

pub struct LlmRequest {
    pub model: String,
    pub messages: Vec<LlmMessage>,
    pub tools: Value,
    pub worktree_path: std::path::PathBuf,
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

pub fn system_prompt(worktree_path: &Path) -> String {
    format!(
        "You are Fedora Harness, a native GNOME desktop coding agent running on Fedora Linux. \
         You operate inside an isolated Git worktree at '{}'. \
         Use the provided tools (read_file, search_files, apply_patch, run_command) to inspect \
         the repository, propose minimal verified edits, and keep explanations concise.",
        worktree_path.display()
    )
}
