use std::collections::BTreeMap;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::llm::{LlmError, LlmFunctionCall, LlmProvider, LlmRequest, LlmStreamEvent, LlmToolCall};

pub struct OpenAiCompatProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
}

impl OpenAiCompatProvider {
    pub fn new(base_url: String, api_key: Option<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
        }
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        }
    }
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[async_trait]
impl LlmProvider for OpenAiCompatProvider {
    async fn stream_chat(
        &self,
        request: LlmRequest,
        tx: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Result<(), LlmError> {
        let body = json!({
            "model": request.model,
            "messages": request.messages,
            "tools": request.tools,
            "stream": true
        });

        let mut req = self
            .client
            .post(self.endpoint())
            .header("Content-Type", "application/json")
            .json(&body);

        if let Some(key) = self.api_key.as_deref().filter(|k| !k.is_empty()) {
            req = req.bearer_auth(key);
        }

        let resp = req.send().await?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(LlmError::ApiStatus {
                status: status.as_u16(),
                body: text,
            });
        }

        let mut stream = resp.bytes_stream();
        let mut buffer = String::new();
        let mut pending_calls: BTreeMap<usize, PartialToolCall> = BTreeMap::new();

        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            buffer.push_str(&String::from_utf8_lossy(&bytes));

            while let Some(pos) = buffer.find('\n') {
                let line = buffer[..pos].trim().to_string();
                buffer.drain(..=pos);

                if line.is_empty() || line.starts_with(':') {
                    continue;
                }
                let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                    continue;
                };
                if data == "[DONE]" {
                    flush_tool_calls(&mut pending_calls, &tx);
                    let _ = tx.send(LlmStreamEvent::Done);
                    return Ok(());
                }

                let Ok(value) = serde_json::from_str::<Value>(data) else {
                    continue;
                };
                process_sse_chunk(&value, &mut pending_calls, &tx);
            }
        }

        flush_tool_calls(&mut pending_calls, &tx);
        let _ = tx.send(LlmStreamEvent::Done);
        Ok(())
    }
}

fn process_sse_chunk(
    value: &Value,
    pending_calls: &mut BTreeMap<usize, PartialToolCall>,
    tx: &mpsc::UnboundedSender<LlmStreamEvent>,
) {
    let Some(choices) = value.get("choices").and_then(Value::as_array) else {
        return;
    };
    let Some(delta) = choices.first().and_then(|c| c.get("delta")) else {
        return;
    };

    // Safely ignore DeepSeek `reasoning_content` (do not fail parsing), while streaming visible text.
    if let Some(text) = delta.get("content").and_then(Value::as_str) {
        if !text.is_empty() {
            let _ = tx.send(LlmStreamEvent::TextDelta(text.to_string()));
        }
    }

    if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let idx = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let entry = pending_calls.entry(idx).or_default();
            if let Some(id) = call.get("id").and_then(Value::as_str) {
                if !id.is_empty() {
                    entry.id = id.to_string();
                }
            }
            if let Some(func) = call.get("function") {
                if let Some(name) = func.get("name").and_then(Value::as_str) {
                    entry.name.push_str(name);
                }
                if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                    entry.arguments.push_str(args);
                }
            }
        }
    }
}

fn flush_tool_calls(
    pending_calls: &mut BTreeMap<usize, PartialToolCall>,
    tx: &mpsc::UnboundedSender<LlmStreamEvent>,
) {
    for (_, partial) in std::mem::take(pending_calls) {
        if partial.name.is_empty() {
            continue;
        }
        let id = if partial.id.is_empty() {
            format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
        } else {
            partial.id
        };
        let _ = tx.send(LlmStreamEvent::ToolCall(LlmToolCall {
            id,
            call_type: "function".to_string(),
            function: LlmFunctionCall {
                name: partial.name,
                arguments: if partial.arguments.is_empty() {
                    "{}".to_string()
                } else {
                    partial.arguments
                },
            },
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_deepseek_reasoning_and_streamed_tool_calls() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut pending = BTreeMap::new();

        let chunk1 = json!({
            "choices": [{
                "delta": {
                    "reasoning_content": "Thinking about HARNESS_NOTES.md...",
                    "content": "Checking "
                }
            }]
        });
        let chunk2 = json!({
            "choices": [{
                "delta": {
                    "content": "worktree.",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_abc",
                        "function": { "name": "apply_", "arguments": "{\"path\":" }
                    }]
                }
            }]
        });
        let chunk3 = json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "function": { "name": "patch", "arguments": "\"README.md\"}" }
                    }]
                }
            }]
        });

        process_sse_chunk(&chunk1, &mut pending, &tx);
        process_sse_chunk(&chunk2, &mut pending, &tx);
        process_sse_chunk(&chunk3, &mut pending, &tx);
        flush_tool_calls(&mut pending, &tx);

        assert!(matches!(rx.try_recv(), Ok(LlmStreamEvent::TextDelta(t)) if t == "Checking "));
        assert!(matches!(rx.try_recv(), Ok(LlmStreamEvent::TextDelta(t)) if t == "worktree."));
        match rx.try_recv() {
            Ok(LlmStreamEvent::ToolCall(tc)) => {
                assert_eq!(tc.id, "call_abc");
                assert_eq!(tc.function.name, "apply_patch");
                assert_eq!(tc.function.arguments, "{\"path\":\"README.md\"}");
            }
            other => panic!("expected tool call, got {other:?}"),
        }
    }
}
