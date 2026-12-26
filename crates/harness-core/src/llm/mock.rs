use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::mpsc;

use crate::llm::{LlmError, LlmFunctionCall, LlmProvider, LlmRequest, LlmStreamEvent, LlmToolCall};

/// Deterministic offline provider for testing the full vertical slice:
/// reasoning -> streaming text -> ToolCallRequested (with diff preview) -> Accept/Reject -> DiffUpdated.
pub struct MockProvider;

#[async_trait]
impl LlmProvider for MockProvider {
    async fn stream_chat(
        &self,
        request: LlmRequest,
        tx: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        // Second turn after a tool result: summarize concisely and complete.
        if let Some(last) = request.messages.last() {
            if last.role == "tool" {
                let tool_summary = last.content.as_deref().unwrap_or("");
                let _ = tx.send(LlmStreamEvent::ReasoningDelta(
                    "Summarizing tool execution outcome for the user.".to_string(),
                ));
                let chunks = [
                    "Tool step finished. ",
                    "Summary:\n",
                    tool_summary,
                    "\n\nYour main checkout remains untouched in its original branch.",
                ];
                for chunk in chunks {
                    let _ = tx.send(LlmStreamEvent::TextDelta(chunk.to_string()));
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                let _ = tx.send(LlmStreamEvent::Done);
                return Ok(());
            }
        }

        let prompt = request
            .messages
            .iter()
            .rev()
            .find(|m| m.role == "user")
            .and_then(|m| m.content.as_deref())
            .unwrap_or("Inspect this repository");

        let wt_name = request
            .worktree_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("worktree");

        let thoughts = [
            "Inspecting isolated worktree context. ",
            "Planning a minimal non-destructive patch to HARNESS_NOTES.md ",
            "so the user can review the diff before accepting.",
        ];
        for t in thoughts {
            let _ = tx.send(LlmStreamEvent::ReasoningDelta(t.to_string()));
            tokio::time::sleep(Duration::from_millis(12)).await;
        }

        let intro = format!(
            "Analyzing isolated worktree `{wt_name}` for: \"{prompt}\"\n\n\
             I will propose a safe patch to `HARNESS_NOTES.md` so you can inspect the diff \
             and test the **Accept / Reject** approval card."
        );

        for word in intro.split_inclusive(' ') {
            let _ = tx.send(LlmStreamEvent::TextDelta(word.to_string()));
            tokio::time::sleep(Duration::from_millis(12)).await;
        }

        let notes_content = format!(
            "# Fedora Harness Task Notes\n\n\
             - Worktree: `{wt_name}`\n\
             - Prompt: {prompt}\n\
             - Default Model: `accounts/fireworks/routers/deepseek-v4p1-flash-1214-flex`\n\
             - Status: Proposed by offline mock provider (awaiting approval)\n"
        );

        let args = json!({
            "path": "HARNESS_NOTES.md",
            "content": notes_content
        });

        let _ = tx.send(LlmStreamEvent::ToolCall(LlmToolCall {
            id: format!("mock_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
            call_type: "function".to_string(),
            function: LlmFunctionCall {
                name: "apply_patch".to_string(),
                arguments: serde_json::to_string(&args).unwrap_or_else(|_| "{}".to_string()),
            },
        }));

        let _ = tx.send(LlmStreamEvent::Usage(crate::events::TokenUsage {
            prompt_tokens: 180,
            completion_tokens: 64,
            total_tokens: 244,
        }));
        let _ = tx.send(LlmStreamEvent::Done);
        Ok(())
    }
}
